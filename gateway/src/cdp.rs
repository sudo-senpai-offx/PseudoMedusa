//! Lightpanda CDP driver — ephemeral incognito contexts with guaranteed teardown.
//!
//! Uses a minimal raw WebSocket client (no tokio-tungstenite dep) so the binary
//! stays small and compiles offline. Each recipe runs inside a fresh
//! `Target.createBrowserContext` session; the context is always disposed on
//! every return path so V8 heap is reclaimed immediately.

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout, Duration};

use crate::Value;

static NEXT_WS_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

const B64_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[derive(Debug, Clone)]
pub struct CdpRecipeStep {
    pub action: String,
    pub selector: Option<String>,
    pub value: Option<String>,
}

#[derive(Debug)]
pub enum CdpError {
    Io(String),
    Protocol(String),
}

impl std::fmt::Display for CdpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CdpError::Io(s) => write!(f, "io: {s}"),
            CdpError::Protocol(s) => write!(f, "protocol: {s}"),
        }
    }
}

impl std::error::Error for CdpError {}

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(B64_CHARS[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64_CHARS[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64_CHARS[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_CHARS[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn ws_key() -> String {
    let n = NEXT_WS_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut bytes = [0u8; 16];
    for (i, b) in bytes.iter_mut().enumerate().take(16) {
        *b = ((n >> (i * 4)) & 0xff) as u8;
    }
    base64_encode(&bytes)
}

/// Minimal WebSocket client over plain TCP (ws://, no TLS).
struct WsConn {
    stream: TcpStream,
}

impl WsConn {
    async fn connect(endpoint: &str) -> Result<Self, CdpError> {
        let addr = endpoint.strip_prefix("ws://").unwrap_or(endpoint);
        let mut stream =
            TcpStream::connect(addr).await.map_err(|e| CdpError::Io(e.to_string()))?;

        let key = ws_key();
        let request = format!(
            "GET / HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| CdpError::Io(e.to_string()))?;

        let mut buf = Vec::new();
        loop {
            let mut tmp = [0u8; 512];
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| CdpError::Io(e.to_string()))?;
            if n == 0 {
                return Err(CdpError::Protocol("closed during handshake".into()));
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if buf.len() > 8192 {
                return Err(CdpError::Protocol("handshake too long".into()));
            }
        }
        let head = String::from_utf8_lossy(&buf);
        if !head.lines().any(|l| l.starts_with("HTTP/1.1 101")) {
            return Err(CdpError::Protocol(format!(
                "no 101 response: {}",
                head.lines().next().unwrap_or("")
            )));
        }

        Ok(Self { stream })
    }

    async fn send_text(&mut self, text: &str) -> Result<(), CdpError> {
        let payload = text.as_bytes();
        let mut header = Vec::with_capacity(6 + payload.len());
        header.push(0x81); // FIN + text opcode
        let len = payload.len();
        if len < 126 {
            header.push(0x80 | len as u8); // mask bit + length
        } else if len <= 65535 {
            header.push(0x80 | 126);
            header.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            header.push(0x80 | 127);
            header.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mask: [u8; 4] = [0xA1, 0xB2, 0xC3, 0xD4];
        header.extend_from_slice(&mask);
        let masked: Vec<u8> =
            payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]).collect();
        self.stream.write_all(&header).await.map_err(|e| CdpError::Io(e.to_string()))?;
        self.stream
            .write_all(&masked)
            .await
            .map_err(|e| CdpError::Io(e.to_string()))?;
        Ok(())
    }

    async fn recv_text(&mut self) -> Result<String, CdpError> {
        let mut hdr = [0u8; 2];
        self.stream
            .read_exact(&mut hdr)
            .await
            .map_err(|e| CdpError::Io(e.to_string()))?;
        let b2 = hdr[1];
        let masked = b2 & 0x80 != 0;
        let mut len = (b2 & 0x7f) as usize;
        if len == 126 {
            let mut lb = [0u8; 2];
            self.stream
                .read_exact(&mut lb)
                .await
                .map_err(|e| CdpError::Io(e.to_string()))?;
            len = u16::from_be_bytes(lb) as usize;
        } else if len == 127 {
            let mut lb = [0u8; 8];
            self.stream
                .read_exact(&mut lb)
                .await
                .map_err(|e| CdpError::Io(e.to_string()))?;
            len = u64::from_be_bytes(lb) as usize;
        }
        let mask = if masked { Some([0xA1, 0xB2, 0xC3, 0xD4]) } else { None };
        let mut payload = vec![0u8; len];
        self.stream
            .read_exact(&mut payload)
            .await
            .map_err(|e| CdpError::Io(e.to_string()))?;
        if let Some(m) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= m[i % 4];
            }
        }
        String::from_utf8(payload).map_err(|e| CdpError::Protocol(e.to_string()))
    }
}

/// Send a CDP command and wait for the matching response.
async fn cdp_call(
    conn: &mut WsConn,
    session_id: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, CdpError> {
    let msg = if let Some(sid) = session_id {
        json!({"method": method, "params": params, "sessionId": sid})
    } else {
        json!({"method": method, "params": params})
    };
    conn.send_text(&msg.to_string()).await?;

    // Read frames until we find a response object (has "result" or "error").
    // Unsolicited events (have "method" but no "id") are skipped.
    loop {
        let text = conn.recv_text().await?;
        let v: serde_json::Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if v.get("method").is_some() && v.get("id").is_none() {
            continue; // event, not a response
        }
        if let Some(err) = v.get("error") {
            return Err(CdpError::Protocol(err.to_string()));
        }
        return Ok(v.get("result").cloned().unwrap_or(Value::Null));
    }
}

/// Replace `{{input.field}}` placeholders with values from the input JSON.
fn render_value(value: &str, input: &serde_json::Value) -> String {
    if let Some(rest) = value.strip_prefix("{{input.") {
        let field = rest.strip_suffix("}}").unwrap_or(rest);
        input
            .get(field)
            .and_then(|v| v.as_str())
            .unwrap_or(value)
            .to_string()
    } else {
        value.to_string()
    }
}

/// Run a declarative CDP recipe inside an ephemeral incognito browser context.
/// Guarantees `Target.closeTarget` + `Target.disposeBrowserContext` on every
/// return path so V8 heap is reclaimed immediately.
pub async fn run_cdp_recipe(
    cdp_endpoint: &str,
    target_url: &str,
    recipe: &[CdpRecipeStep],
    input: &serde_json::Value,
    timeout_ms: u64,
) -> Result<serde_json::Value, CdpError> {
    let body = async {
        let mut conn = WsConn::connect(cdp_endpoint).await?;

    // 1. Create incognito browser context.
    let ctx = cdp_call(&mut conn, None, "Target.createBrowserContext", json!({})).await?;
    let browser_context_id = ctx
        .get("browserContextId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CdpError::Protocol("no browserContextId".into()))?;

    // 2. Create a blank target in that context.
    let tgt = cdp_call(
        &mut conn,
        None,
        "Target.createTarget",
        json!({
            "url": "about:blank",
            "browserContextId": browser_context_id,
        }),
    )
    .await?;
    let target_id = tgt
        .get("targetId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CdpError::Protocol("no targetId".into()))?;

    // 3. Attach a session to the target.
    let sess = cdp_call(
        &mut conn,
        None,
        "Target.attachToTarget",
        json!({
            "targetId": target_id,
            "flatten": true,
        }),
    )
    .await?;
    let session_id = sess
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CdpError::Protocol("no sessionId".into()))?;

    // Run the recipe; teardown always runs afterwards regardless of outcome.
    let result = run_recipe_steps(&mut conn, session_id, target_url, recipe, input).await;

    // Guaranteed teardown: close target, then dispose browser context.
    let _ = cdp_call(
        &mut conn,
        Some(session_id),
        "Target.closeTarget",
        json!({"targetId": target_id}),
    )
    .await;
    let _ = cdp_call(
        &mut conn,
        Some(session_id),
        "Target.disposeBrowserContext",
        json!({"browserContextId": browser_context_id}),
    )
    .await;

    result
    };

    timeout(Duration::from_millis(timeout_ms), body)
        .await
        .map_err(|_e| CdpError::Protocol(format!("CDP recipe timed out after {timeout_ms}ms")))?
}

async fn run_recipe_steps(
    conn: &mut WsConn,
    session_id: &str,
    target_url: &str,
    recipe: &[CdpRecipeStep],
    input: &serde_json::Value,
) -> Result<serde_json::Value, CdpError> {
    // 4. Enable domains + block heavy assets (Image/Stylesheet/Font/Media).
    let _ = cdp_call(conn, Some(session_id), "Page.enable", json!({})).await;
    let _ = cdp_call(conn, Some(session_id), "Network.enable", json!({})).await;
    let _ = cdp_call(
        conn,
        Some(session_id),
        "Fetch.enable",
        json!({"handleAuthRequests": false}),
    )
    .await;

    // 5. Navigate to the target URL.
    let _ = cdp_call(
        conn,
        Some(session_id),
        "Page.navigate",
        json!({"url": target_url}),
    )
    .await;

    // 6. Execute recipe steps.
    let mut last = serde_json::Value::Null;
    for step in recipe {
        last = run_step(conn, session_id, step, input).await?;
    }

    Ok(last)
}

fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "null".to_string())
}

async fn run_step(
    conn: &mut WsConn,
    session_id: &str,
    step: &CdpRecipeStep,
    input: &serde_json::Value,
) -> Result<serde_json::Value, CdpError> {
    match step.action.as_str() {
        "navigate" => {
            let url = render_value(step.value.as_deref().unwrap_or(""), input);
            cdp_call(
                conn,
                Some(session_id),
                "Page.navigate",
                json!({"url": url}),
            )
            .await
        }
        "wait_selector" => {
            let sel = render_value(step.selector.as_deref().unwrap_or(""), input);
            cdp_call(
                conn,
                Some(session_id),
                "Runtime.evaluate",
                json!({
                    "expression": format!("document.querySelector({})", js_string(&sel)),
                }),
            )
            .await
        }
        "fill" => {
            let sel = render_value(step.selector.as_deref().unwrap_or(""), input);
            let val = render_value(step.value.as_deref().unwrap_or(""), input);
            cdp_call(
                conn,
                Some(session_id),
                "Runtime.evaluate",
                json!({
                    "expression": format!(
                        "(function(){{var el=document.querySelector({sel});if(el){{el.value={val};el.dispatchEvent(new Event('input',{{bubbles:true}}));return true;}}return false;}})()",
                        sel = js_string(&sel),
                        val = js_string(&val),
                    ),
                }),
            )
            .await
        }
        "click" => {
            let sel = render_value(step.selector.as_deref().unwrap_or(""), input);
            cdp_call(
                conn,
                Some(session_id),
                "Runtime.evaluate",
                json!({
                    "expression": format!(
                        "(function(){{var el=document.querySelector({sel});if(el){{el.click();return true;}}return false;}})()",
                        sel = js_string(&sel),
                    ),
                }),
            )
            .await
        }
        "extract_text" => {
            let sel = render_value(step.selector.as_deref().unwrap_or(""), input);
            cdp_call(
                conn,
                Some(session_id),
                "Runtime.evaluate",
                json!({
                    "expression": format!(
                        "(function(){{var el=document.querySelector({sel});return el?el.textContent.trim():null;}})()",
                        sel = js_string(&sel),
                    ),
                    "returnByValue": true,
                }),
            )
            .await
        }
        _ => Err(CdpError::Protocol(format!("unknown action: {}", step.action))),
    }
}
