//! PseudoMedusa micro-kernel: declarative provider registry, resilient router,
//! three execution drivers (HTTP / Lightpanda CDP / client passthrough),
//! streaming proxy, and a CDP semaphore guardrail for 3 GB RAM hosts.

use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{header, HeaderMap, Method, Request, StatusCode, Uri},
    middleware,
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs as std_fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::fs;
use tokio::sync::{Mutex, Semaphore};
use tracing::{info, warn};
use uuid::Uuid;

mod cdp;
mod cli;
mod pipeline;
pub mod hydrator;

// Embed the zero-build storefront at compile time (no filesystem access at runtime).
const INDEX_HTML: &str = include_str!("../../web/index.html");
const WEBMANIFEST: &str = include_str!("../../web/manifest.webmanifest");
const SW_JS: &str = include_str!("../../web/sw.js");
const ICON_192: &[u8] = include_bytes!("../../web/icons/icon-192.png");
const ICON_512: &[u8] = include_bytes!("../../web/icons/icon-512.png");

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Config {
    pub max_cdp_contexts: usize,
    pub max_cli_jobs: usize,
    pub default_timeout_secs: u64,
    pub cdp_endpoint: String,
    pub ban_ttl_secs: u64,
    /// Optional bearer token for LAN/Tailscale exposure. When set, all
    /// requests require `Authorization: Bearer <token>`.
    pub auth_token: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_cdp_contexts: 3, // SDM439 / 3 GB RAM guardrail
            max_cli_jobs: 8, // PC-first: higher concurrency for local CLI binaries
            default_timeout_secs: 30,
            cdp_endpoint: "ws://127.0.0.1:9222".to_string(),
            ban_ttl_secs: 600, // 10 minutes
            auth_token: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Manifest model (one TOML file per provider)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProviderManifest {
    pub id: String,
    pub capability: String,
    pub driver: String, // http | cdp | wasm | cli
    pub trust_tier: String, // incognito | burner | authenticated
    #[serde(default)]
    pub base_urls: Vec<String>,
    #[serde(default)]
    pub endpoints: HashMap<String, String>,
    /// Lightpanda CDP WebSocket endpoint (cdp driver only).
    #[serde(default)]
    pub endpoint: Option<String>,
    /// Target page URL to navigate to (cdp driver only).
    #[serde(default)]
    pub target_url: Option<String>,
    /// Declarative CDP recipe (cdp driver only).
    #[serde(default)]
    pub cdp_recipe: Option<CdpRecipe>,
    /// Executable command (cli driver only).
    #[serde(default)]
    pub command: Option<String>,
    /// Command-line args (cli driver only). Supports {{input.field}} and
    /// {{input.file}} / {{output.file}} placeholders.
    #[serde(default)]
    pub args: Vec<String>,
    /// Output file extension (cli driver only), e.g. "mp3", "pdf", "wav".
    /// Used so the CLI tool can determine the output format.
    #[serde(default)]
    pub output_extension: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub ram_mb_estimate: u32,
    #[serde(default)]
    pub client_first: bool,
    /// Built-in probe payload for CI / /probe/{id} verification.
    #[serde(default)]
    pub probe: Option<Probe>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Probe {
    pub method: String, // GET | POST
    pub payload: String,
    #[serde(default = "default_probe_status")]
    pub expect_status: u16,
    #[serde(default)]
    pub expect_contains: String,
}

fn default_probe_status() -> u16 {
    200
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CdpRecipe {
    pub steps: Vec<CdpStep>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CdpStep {
    pub action: String,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
}

fn default_timeout() -> u64 {
    30_000
}

impl ProviderManifest {
    pub fn endpoint(&self, capability: &str) -> Option<&str> {
        self.endpoints.get(capability).map(|s| s.as_str())
    }
}

// ---------------------------------------------------------------------------
// Provider health (passive circuit breaker)
// ---------------------------------------------------------------------------

#[derive(Clone, Default, Debug)]
struct ProviderHealth {
    successes: u64,
    failures: u64,
    avg_latency_ms: f64,
    banned_until: Option<Instant>,
}

impl ProviderHealth {
    fn is_banned(&self) -> bool {
        self.banned_until.is_some_and(|t| t > Instant::now())
    }

    // Lower score = better (latency weighted, failures penalise heavily)
    fn score(&self) -> f64 {
        let ban_penalty = if self.is_banned() { 1e6 } else { 0.0 };
        let failure_penalty = (self.failures as f64) * 500.0;
        self.avg_latency_ms + failure_penalty + ban_penalty
    }

    fn record_success(&mut self, latency_ms: f64) {
        self.successes += 1;
        self.failures = self.failures.saturating_sub(1);
        // exponential moving average
        self.avg_latency_ms = if self.successes == 1 {
            latency_ms
        } else {
            0.8 * self.avg_latency_ms + 0.2 * latency_ms
        };
    }

    fn record_failure(&mut self, ban_ttl: Duration) {
        self.failures += 1;
        self.banned_until = Some(Instant::now() + ban_ttl);
    }
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct InnerRegistry {
    by_capability: HashMap<String, Vec<(ProviderManifest, ProviderHealth)>>,
}

#[derive(Clone, Default)]
pub struct Registry {
    inner: Arc<Mutex<InnerRegistry>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn load_manifests(&self, dir: PathBuf) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
        let mut entries = fs::read_dir(dir).await?;
        let mut count = 0;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let text = fs::read_to_string(&path).await?;
            let manifest: ProviderManifest = toml::from_str(&text)?;
            let mut inner = self.inner.lock().await;
                inner
                .by_capability
                .entry(manifest.capability.clone())
                .or_default()
                .push((manifest, ProviderHealth::default()));
            count += 1;
        }
        info!(count, "provider manifests loaded");
        Ok(count)
    }

    pub async fn capabilities(&self) -> Vec<String> {
        let inner = self.inner.lock().await;
        inner.by_capability.keys().cloned().collect()
    }

    /// Find a provider by id across all capabilities.
    pub async fn find_provider_by_id(&self, id: &str) -> Option<(String, ProviderManifest)> {
        let inner = self.inner.lock().await;
        for (capability, vec) in &inner.by_capability {
            for (manifest, _) in vec {
                if manifest.id == id {
                    return Some((capability.clone(), manifest.clone()));
                }
            }
        }
        None
    }

    /// Merge newly-hydrated mirrors into existing providers for a capability.
    /// Only appends URLs that aren't already present.
    pub async fn merge_mirrors(&self, capability: &str, mirrors: Vec<String>) {
        let mut inner = self.inner.lock().await;
        if let Some(vec) = inner.by_capability.get_mut(capability) {
            for (manifest, _) in vec.iter_mut() {
                let existing: std::collections::HashSet<String> =
                    manifest.base_urls.iter().cloned().collect();
                for m in mirrors.iter() {
                    if !existing.contains(m) {
                        manifest.base_urls.push(m.clone());
                    }
                }
            }
        }
    }

    pub async fn pick(&self, capability: &str) -> Option<(ProviderManifest, usize)> {
        // returns (manifest, index within capability vec) for health updates
        let inner = self.inner.lock().await;
        let vec = inner.by_capability.get(capability)?;
        let mut best: Option<(usize, f64)> = None;
        for (i, (_, health)) in vec.iter().enumerate() {
            if health.is_banned() {
                continue;
            }
            let score = health.score();
            match best {
                None => best = Some((i, score)),
                Some((_, bs)) if score < bs => best = Some((i, score)),
                _ => {}
            }
        }
        best.map(|(i, _)| (vec[i].0.clone(), i))
    }

    pub async fn record(
        &self,
        capability: &str,
        index: usize,
        ok: bool,
        latency_ms: f64,
        ban_ttl: Duration,
    ) {
        let mut inner = self.inner.lock().await;
        if let Some(vec) = inner.by_capability.get_mut(capability)
            && let Some((_, health)) = vec.get_mut(index) {
                if ok {
                    health.record_success(latency_ms);
                } else {
                    health.record_failure(ban_ttl);
                }
            }
    }

    pub async fn snapshot(&self) -> Vec<ProviderSnapshot> {
        let inner = self.inner.lock().await;
        let mut out = Vec::new();
        for (cap, vec) in &inner.by_capability {
            for (manifest, health) in vec {
                out.push(ProviderSnapshot {
                    id: manifest.id.clone(),
                    capability: cap.clone(),
                    driver: manifest.driver.clone(),
                    trust_tier: manifest.trust_tier.clone(),
                    banned: health.is_banned(),
                    avg_latency_ms: health.avg_latency_ms,
                    successes: health.successes,
                    failures: health.failures,
                });
            }
        }
        out
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ProviderSnapshot {
    pub id: String,
    pub capability: String,
    pub driver: String,
    pub trust_tier: String,
    pub banned: bool,
    pub avg_latency_ms: f64,
    pub successes: u64,
    pub failures: u64,
}

// ---------------------------------------------------------------------------
// Router (registry + semaphore + config)
// ---------------------------------------------------------------------------

pub struct Router {
    pub config: Config,
    pub registry: Registry,
    pub cdp_semaphore: Arc<Semaphore>,
    pub cli_driver: Arc<cli::CliDriver>,
}

impl Router {
    pub fn new(config: Config) -> Self {
        Self {
            cdp_semaphore: Arc::new(Semaphore::new(config.max_cdp_contexts)),
            cli_driver: Arc::new(cli::CliDriver::new(config.max_cli_jobs)),
            registry: Registry::new(),
            config,
        }
    }

    pub async fn load_manifests(&self, dir: PathBuf) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
        self.registry.load_manifests(dir).await
    }

    pub async fn pick(&self, capability: &str) -> Option<(ProviderManifest, usize)> {
        self.registry.pick(capability).await
    }

    pub async fn record(&self, capability: &str, index: usize, ok: bool, latency_ms: f64) {
        self.registry
            .record(capability, index, ok, latency_ms, Duration::from_secs(self.config.ban_ttl_secs))
            .await;
    }

    pub async fn cdp_permit(&self) -> tokio::sync::SemaphorePermit<'_> {
        self.cdp_semaphore.acquire().await.expect("semaphore closed")
    }

    pub async fn snapshot(&self) -> Vec<ProviderSnapshot> {
        self.registry.snapshot().await
    }

    pub async fn merge_mirrors(&self, capability: &str, mirrors: Vec<String>) {
        self.registry.merge_mirrors(capability, mirrors).await;
    }

    pub async fn find_provider_by_id(&self, id: &str) -> Option<(String, ProviderManifest)> {
        self.registry.find_provider_by_id(id).await
    }
}

// ---------------------------------------------------------------------------
// Drivers
// ---------------------------------------------------------------------------

#[allow(clippy::large_enum_variant)]
pub enum DriverOutcome {
    /// Streamed response: (status, content-type, byte stream). Errors upstream are
    /// mapped into io errors so nothing is ever buffered in RAM.
    Stream(StatusCode, Option<String>, Box<dyn futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Unpin + Send>),
    /// JSON body
    Json(StatusCode, serde_json::Value),
    /// Client-first manifest: gateway serves nothing, client runs the app
    ClientFirst(ProviderManifest),
    /// Not implemented yet (stub drivers)
    Unimplemented(String),
}

/// Fill `{key}` placeholders in an endpoint template. Lookup order:
///
/// 1. URI query parameter `key`
/// 2. JSON body field `key`
/// 3. Empty string
///
/// Keeps the http driver generic across providers without hardcoding params.
fn fill_template(tmpl: &str, query: Option<&str>, body_json: Option<&Value>) -> String {
    let mut out = String::new();
    let mut rest = tmpl;
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}') else {
            break;
        };
        let end = start + end;
        out.push_str(&rest[..start]);
        let key = &rest[start + 1..end];
        let val = query
            .and_then(|q| {
                q.split('&').find_map(|p| {
                    let mut kv = p.splitn(2, '=');
                    (kv.next() == Some(key)).then(|| kv.next().unwrap_or("").to_string())
                })
            })
            .or_else(|| {
                body_json.and_then(|v| v.get(key).and_then(|v| v.as_str()).map(|s| s.to_string()))
            })
            .unwrap_or_default();
        out.push_str(&val);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

#[allow(clippy::io_other_error)]
pub async fn drive_http(
    manifest: &ProviderManifest,
    capability: &str,
    method: axum::http::Method,
    req_headers: &HeaderMap,
    req_uri: &Uri,
    body: Bytes,
) -> DriverOutcome {
    let Some(base) = manifest.base_urls.first() else {
        return DriverOutcome::Json(StatusCode::BAD_REQUEST, json!({"error": "no base_urls"}));
    };
    let Some(path_tmpl) = manifest.endpoint(capability) else {
        return DriverOutcome::Json(StatusCode::BAD_REQUEST, json!({"error": "no endpoint for capability"}));
    };

    let body_json: Option<Value> = serde_json::from_slice(&body).ok();
    let path = fill_template(path_tmpl, req_uri.query(), body_json.as_ref());
    let url = format!("{base}{path}");

    let mut builder = reqwest::Client::new().request(
        match method {
            Method::GET => reqwest::Method::GET,
            Method::POST => reqwest::Method::POST,
            _ => reqwest::Method::POST,
        },
        &url,
    );

    // Incognito hygiene: strip client cookies, forward a sane UA, no linger.
    // RequestBuilder::header consumes self, so we reassign at every step.
    builder = builder
        .timeout(Duration::from_millis(manifest.timeout_ms))
        .header(reqwest::header::USER_AGENT, "PseudoMedusa/0.1 (incognito)");
    if let Some(ua) = req_headers.get(header::USER_AGENT) {
        builder = builder.header(reqwest::header::USER_AGENT, ua.clone());
    }
    for (k, v) in &manifest.headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    // never forward client cookies upstream
    builder = builder.header(reqwest::header::COOKIE, "");

    let builder = if method == Method::POST && !body.is_empty() {
        let ct = req_headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream");
        builder.body(body).header(reqwest::header::CONTENT_TYPE, ct)
    } else {
        builder
    };

    match builder.send().await {
        Ok(resp) => {
            let status = resp.status();
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let stream = resp
                .bytes_stream()
                // Body::from_stream needs TryStream<Item = Result<Bytes, _>>.
                // Map reqwest errors into io errors; nothing is ever buffered.
                .map(|r| r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)));
            DriverOutcome::Stream(status, content_type, Box::new(stream))
        }
        Err(e) => DriverOutcome::Json(
            StatusCode::BAD_GATEWAY,
            json!({"error": "upstream_error", "detail": e.to_string()}),
        ),
    }
}

pub async fn drive_cdp(
    router: &Router,
    manifest: &ProviderManifest,
    _capability: &str,
    input: &serde_json::Value,
) -> DriverOutcome {
    let _permit = router.cdp_permit().await;
    let cdp_endpoint = manifest
        .endpoint
        .as_deref()
        .unwrap_or("ws://127.0.0.1:9222");
    let target_url = manifest
        .target_url
        .as_deref()
        .unwrap_or("about:blank");
    let recipe: Vec<cdp::CdpRecipeStep> = manifest
        .cdp_recipe
        .as_ref()
        .map(|r| {
            r.steps
                .iter()
                .map(|s| cdp::CdpRecipeStep {
                    action: s.action.clone(),
                    selector: s.selector.clone(),
                    value: s.value.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let timeout = Duration::from_millis(manifest.timeout_ms);
    match tokio::time::timeout(
        timeout,
        cdp::run_cdp_recipe(cdp_endpoint, target_url, &recipe, input, manifest.timeout_ms),
    )
    .await
    {
        Ok(Ok(result)) => DriverOutcome::Json(StatusCode::OK, result),
        Ok(Err(e)) => DriverOutcome::Json(
            StatusCode::BAD_GATEWAY,
            json!({"error": "cdp_error", "detail": e.to_string()}),
        ),
        Err(_) => DriverOutcome::Json(
            StatusCode::GATEWAY_TIMEOUT,
            json!({"error": "cdp_timeout", "timeout_ms": manifest.timeout_ms}),
        ),
    }
}

pub async fn drive_cli(
    driver: &cli::CliDriver,
    manifest: &ProviderManifest,
    body: &Bytes,
) -> DriverOutcome {
    let command = match &manifest.command {
        Some(c) => c.clone(),
        None => {
            return DriverOutcome::Json(
                StatusCode::BAD_REQUEST,
                json!({"error": "cli_driver_missing_command"}),
            )
        }
    };

    let cli_manifest = cli::CliManifest {
        id: manifest.id.clone(),
        capability: manifest.capability.clone(),
        command,
        args: manifest.args.clone(),
        output_extension: manifest.output_extension.clone(),
        timeout_ms: manifest.timeout_ms,
        ram_mb_estimate: manifest.ram_mb_estimate,
        trust_tier: manifest.trust_tier.clone(),
    };

    // Extract input file extension and URL from JSON body.
    // - {"file":"/path/to/test.wav"} → read file from disk, preserve extension
    // - {"url":"https://..."} → pass URL as-is for {{input.url}} replacement
    let (input_bytes, input_extension, input_url): (Bytes, Option<String>, Option<String>) = {
        let mut ext: Option<String> = None;
        let mut url: Option<String> = None;
        let bytes = if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
            if let Some(file_path) = val.get("file").and_then(|f| f.as_str()) {
                ext = std::path::Path::new(file_path)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_string());
                match std_fs::read(file_path) {
                    Ok(content) => Bytes::from(content),
                    Err(_) => body.clone(),
                }
            } else if let Some(u) = val.get("url").and_then(|f| f.as_str()) {
                url = Some(u.to_string());
                body.clone()
            } else {
                body.clone()
            }
        } else {
            body.clone()
        };
        (bytes, ext, url)
    };

    // Write input bytes as the input file for the CLI tool
    match driver
        .run_manifest(
            &cli_manifest,
            &input_bytes,
            input_extension.as_deref(),
            input_url.as_deref(),
        )
        .await
    {
        Ok((_status, output)) => {
            // Binary-safe: write output to a temp file and return the path,
            // so binary data (MP3, PDF, PNG) is never corrupted as UTF-8 text.
            let tmp_dir = std::env::temp_dir().join("pseudomedusa/cli");
            let _ = std_fs::create_dir_all(&tmp_dir);
            let uid = Uuid::new_v4();
            let ext = manifest
                .output_extension
                .as_deref()
                .unwrap_or("bin");
            let file_path = tmp_dir.join(format!("{uid}.{ext}"));
            match std_fs::File::create(&file_path) {
                Ok(mut f) => {
                    let _ = f.write_all(&output);
                }
                Err(e) => {
                    return DriverOutcome::Json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": "cli_write_failed", "detail": e.to_string()}),
                    )
                }
            }
            DriverOutcome::Json(
                StatusCode::OK,
                json!({ "type": "file", "path": file_path.to_string_lossy() }),
            )
        }
        Err(e) => DriverOutcome::Json(
            StatusCode::BAD_GATEWAY,
            json!({"error": "cli_error", "detail": e.to_string()}),
        ),
    }
}

// ---------------------------------------------------------------------------
// Axum handlers
// ---------------------------------------------------------------------------

pub async fn run(
    State(router): State<Arc<Router>>,
    Path(capability): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let start = Instant::now();

    // 1. Route
    let Some((manifest, index)) = router.pick(&capability).await else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error": "no_provider", "capability": capability})),
        )
            .into_response();
    };

    // 2. Dispatch by driver (route is POST-only, so method is always POST)
    let outcome = match manifest.driver.as_str() {
        "http" => drive_http(&manifest, &capability, Method::POST, &headers, &uri, body).await,
        "cdp" => {
            let _permit = router.cdp_permit().await;
            let input: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            drive_cdp(&router, &manifest, &capability, &input).await
        }
        "cli" => drive_cli(&router.cli_driver, &manifest, &body).await,
        "wasm" => DriverOutcome::ClientFirst(manifest.clone()),
        other => DriverOutcome::Json(
            StatusCode::BAD_REQUEST,
            json!({"error": "unknown_driver", "driver": other}),
        ),
    };

    // 3. Render + record health
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    match outcome {
        DriverOutcome::Stream(status, content_type, stream) => {
            let ok = status.is_success();
            router.record(&capability, index, ok, elapsed_ms).await;
            let mut resp = Response::new(Body::from_stream(stream));
            *resp.status_mut() = status;
            if let Some(ct) = content_type {
                let _ = resp.headers_mut().insert(
                    header::CONTENT_TYPE,
                    ct.parse().unwrap_or(header::HeaderValue::from_static("application/octet-stream")),
                );
            }
            resp
        }
        DriverOutcome::Json(status, value) => {
            let ok = status.is_success();
            router.record(&capability, index, ok, elapsed_ms).await;
            render_json(status, &value)
        }
        DriverOutcome::ClientFirst(_) => {
            router.record(&capability, index, true, elapsed_ms).await;
            render_json(
                StatusCode::OK,
                &json!({"driver": "wasm", "manifest_id": manifest.id}),
            )
        }
        DriverOutcome::Unimplemented(msg) => {
            router.record(&capability, index, false, elapsed_ms).await;
            render_json(StatusCode::NOT_IMPLEMENTED, &json!({"error": msg}))
        }
    }
}

fn render_json(status: StatusCode, value: &Value) -> Response {
    (status, Json(value.clone())).into_response()
}

pub async fn home() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        INDEX_HTML,
    )
        .into_response()
}

pub async fn webmanifest() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/manifest+json")],
        WEBMANIFEST,
    )
        .into_response()
}

pub async fn service_worker() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        SW_JS,
    )
        .into_response()
}

pub async fn icon_192() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/png")],
        ICON_192.to_vec(),
    )
        .into_response()
}

pub async fn icon_512() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/png")],
        ICON_512.to_vec(),
    )
        .into_response()
}

pub async fn health() -> Response {
    (StatusCode::OK, Json(json!({"status": "ok", "service": "pseudomedusa-gateway"})))
        .into_response()
}

/// Lightweight metrics endpoint: reads /proc/self/status for VmRSS so you can
/// verify actual RAM usage on the SDM439 phone and in CI.
pub async fn metrics() -> Response {
    let rss_kb = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|content| {
            content
                .lines()
                .find(|line| line.starts_with("VmRSS:"))
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
        })
        .unwrap_or(0);
    (
        StatusCode::OK,
        Json(json!({
            "service": "pseudomedusa-gateway",
            "vmrss_kb": rss_kb,
            "vmrss_mb": rss_kb / 1024,
        })),
    )
        .into_response()
}

pub async fn list_manifests(State(router): State<Arc<Router>>) -> Response {
    (StatusCode::OK, Json(json!({"providers": router.snapshot().await}))).into_response()
}

/// Probe a specific provider by id using its built-in probe_payload.
/// Returns latency_ms, status, byte_length, pass/fail, and raw output.
pub async fn probe(
    State(router): State<Arc<Router>>,
    Path(provider_id): Path<String>,
    _body: Bytes,
) -> Response {
    let start = std::time::Instant::now();

    // Look up provider by id across all capabilities
    let Some((capability, manifest)) = router.find_provider_by_id(&provider_id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "provider_not_found", "id": provider_id})),
        )
            .into_response();
    };

    let probe = match &manifest.probe {
        Some(p) => p.clone(),
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "no_probe_configured", "id": provider_id})),
            )
                .into_response();
        }
    };

    // Execute probe based on driver
    let result = match manifest.driver.as_str() {
        "http" => {
            // Build the probe URL by filling {key} placeholders from payload
            let endpoint = manifest
                .endpoints
                .get(&capability)
                .map(|s| s.as_str())
                .unwrap_or("/");
            let path = fill_template_probe(endpoint, &probe.payload);
            let url = format!("{}{}", manifest.base_urls.first().cloned().unwrap_or_default(), path);

            let method = if probe.method.eq_ignore_ascii_case("POST") {
                Method::POST
            } else {
                Method::GET
            };

            let client = reqwest::Client::builder()
                .timeout(Duration::from_millis(manifest.timeout_ms))
                .redirect(reqwest::redirect::Policy::default())
                .build()
                .unwrap_or_default();

            let is_post = method == Method::POST;
            let mut req_builder = client.request(method.clone(), &url);
            for (k, v) in &manifest.headers {
                req_builder = req_builder.header(k, v);
            }
            if is_post && !probe.payload.is_empty() {
                req_builder = req_builder.body(probe.payload.clone());
            }

            match req_builder.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let bytes = resp.bytes().await.unwrap_or_default();
                    let byte_len = bytes.len();
                    let text = String::from_utf8_lossy(&bytes);
                    let pass = status == probe.expect_status
                        && (probe.expect_contains.is_empty()
                            || text.contains(&probe.expect_contains));
                    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
                    json!({
                        "id": provider_id,
                        "capability": capability,
                        "driver": "http",
                        "pass": pass,
                        "latency_ms": latency_ms,
                        "status": status,
                        "byte_length": byte_len,
                        "output": text,
                        "expect_status": probe.expect_status,
                        "expect_contains": probe.expect_contains,
                    })
                }
                Err(e) => {
                    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
                    json!({
                        "id": provider_id,
                        "capability": capability,
                        "driver": "http",
                        "pass": false,
                        "latency_ms": latency_ms,
                        "status": 0,
                        "byte_length": 0,
                        "output": e.to_string(),
                        "expect_status": probe.expect_status,
                        "expect_contains": probe.expect_contains,
                    })
                }
            }
        }
        "cli" => {
            // For CLI probes, write payload to temp input and run the command.
            // Input resolution:
            //   - probe.payload starts with "file:" → read the file at the
            //     remaining path as binary input; uses its extension as
            //     {{input.file}}.
            //   - probe.payload is a JSON object → each key becomes
            //     {{input.<key>}} (e.g. { url = "..." } sets {{input.url}});
            //     the raw payload bytes are still written as the temp file.
            //   - probe.payload is a plain URL string → passes as
            //     {{input.url}} with empty input bytes.
            //   - otherwise → payload bytes written as temp file, no url.
            let payload_str = probe.payload.clone();
            let (input_bytes, input_extension, input_url) =
                if let Some(fixture_rel) = payload_str.strip_prefix("file:") {
                    let fixture_path = std::path::Path::new(fixture_rel);
                    let ext = fixture_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_string());
                    match std_fs::read(fixture_rel) {
                        Ok(bytes) => (Bytes::from(bytes), ext, None),
                        Err(e) => {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error": "fixture_read_failed", "path": fixture_rel, "detail": e.to_string()})),
                            )
                                .into_response();
                        }
                    }
                } else if let Ok(val) = serde_json::from_str::<serde_json::Value>(&payload_str) {
                    if let Some(obj) = val.as_object() {
                        let url = obj.get("url").and_then(|v| v.as_str()).map(|s| s.to_string());
                        (Bytes::from(payload_str.clone().into_bytes()), None, url)
                    } else {
                        (Bytes::from(payload_str.clone().into_bytes()), None, None)
                    }
                } else if payload_str.starts_with("http://") || payload_str.starts_with("https://") {
                    // Plain URL string — pass as {{input.url}} with empty input bytes
                    (Bytes::new(), None, Some(payload_str))
                } else {
                    (Bytes::from(payload_str.into_bytes()), None, None)
                };

            let command = match &manifest.command {
                Some(c) => c.clone(),
                None => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": "cli_driver_missing_command"})),
                    )
                        .into_response();
                }
            };

            let cli_manifest = cli::CliManifest {
                id: manifest.id.clone(),
                capability: manifest.capability.clone(),
                command,
                args: manifest.args.clone(),
                output_extension: manifest.output_extension.clone(),
                timeout_ms: manifest.timeout_ms,
                ram_mb_estimate: manifest.ram_mb_estimate,
                trust_tier: manifest.trust_tier.clone(),
            };

            match router.cli_driver.run_manifest(
                &cli_manifest,
                &input_bytes,
                input_extension.as_deref(),
                input_url.as_deref(),
            ).await
            {
                Ok((_status, output)) => {
                    let byte_len = output.len();
                    let text = String::from_utf8_lossy(&output);
                    let pass = probe.expect_contains.is_empty()
                        || text.contains(&probe.expect_contains);
                    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
                    json!({
                        "id": provider_id,
                        "capability": capability,
                        "driver": "cli",
                        "pass": pass,
                        "latency_ms": latency_ms,
                        "status": 200,
                        "byte_length": byte_len,
                        "output": text,
                        "expect_status": probe.expect_status,
                        "expect_contains": probe.expect_contains,
                    })
                }
                Err(e) => {
                    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
                    json!({
                        "id": provider_id,
                        "capability": capability,
                        "driver": "cli",
                        "pass": false,
                        "latency_ms": latency_ms,
                        "status": 0,
                        "byte_length": 0,
                        "output": e.to_string(),
                        "expect_status": probe.expect_status,
                        "expect_contains": probe.expect_contains,
                    })
                }
            }
        }
        _ => {
            json!({
                "id": provider_id,
                "capability": capability,
                "driver": manifest.driver,
                "pass": false,
                "latency_ms": start.elapsed().as_secs_f64() * 1000.0,
                "status": 0,
                "byte_length": 0,
                "output": format!("probe not supported for driver: {}", manifest.driver),
                "expect_status": probe.expect_status,
                "expect_contains": probe.expect_contains,
            })
        }
    };

    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
    // Ensure latency is set even if not set above
    let mut result = result;
    if let Some(obj) = result.as_object_mut() {
        obj.insert("latency_ms".to_string(), json!(latency_ms));
    }

    (
        StatusCode::OK,
        Json(result),
    )
        .into_response()
}

/// Simple template filler for probe: replaces {q}, {url}, {text}, {topic}, etc.
/// with the probe payload value.
fn fill_template_probe(tmpl: &str, payload: &str) -> String {
    // Try common placeholder keys first
    let keys = ["q", "url", "text", "topic", "from", "to", "lat", "lon", "domain", "pkg", "query"];
    let mut result = tmpl.to_string();
    for key in &keys {
        let placeholder = format!("{{{}}}", key);
        if result.contains(&placeholder) {
            result = result.replace(&placeholder, payload);
        }
    }
    // If no placeholder was replaced, append payload as query string
    if result == tmpl && !payload.is_empty() {
        if result.contains('?') {
            result = format!("{}&{}", result, payload);
        } else {
            result = format!("?{}={}", result, payload);
        }
    }
    result
}

/// Execute a multi-step pipeline chain.
/// Input: JSON array of { capability: string, input: object }
/// Output: final step's output
pub async fn pipeline(
    State(router): State<Arc<Router>>,
    body: Bytes,
) -> Response {
    // Parse the pipeline steps
    let steps: Vec<pipeline::PipelineStep> = match serde_json::from_slice(&body) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "invalid_pipeline", "detail": e.to_string()})),
            )
                .into_response();
        }
    };

    if steps.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "empty_pipeline"})),
        )
            .into_response();
    }

    match pipeline::run_pipeline(&router, &steps).await {
        Ok(output) => (
            StatusCode::OK,
            Json(json!({
                "steps": steps.len(),
                "output": output
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error": "pipeline_failed", "detail": e.to_string()})),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Router axum app factory
// ---------------------------------------------------------------------------

/// Auth middleware: requires `Authorization: Bearer <token>` when
/// `config.auth_token` is set. Skips auth for /health only.
async fn auth_middleware(
    State(router): State<Arc<Router>>,
    request: Request<Body>,
    next: middleware::Next,
) -> Result<Response, StatusCode> {
    let token = match &router.config.auth_token {
        Some(t) => t.clone(),
        None => return Ok(next.run(request).await),
    };

    // Skip auth for PWA shell assets and health endpoint — these must load
    // before a bearer token is entered (installable PWA, service worker, icons).
    // The storefront root ("/") is also public — it contains the settings drawer
    // where the bearer token is entered. All gateway API endpoints
    // (/run/* /probe/* /manifests /pipeline /metrics) stay auth-gated.
    let path = request.uri().path();
    if path == "/"
        || path == "/health"
        || path == "/manifest.webmanifest"
        || path == "/sw.js"
        || path.starts_with("/icons/")
    {
        return Ok(next.run(request).await);
    }

    let headers = request.headers();
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let expected = format!("Bearer {token}");
    if auth == expected {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub fn app(router: Arc<Router>) -> axum::Router {
    let mut r = axum::Router::new()
        .route("/", axum::routing::get(home))
        .route("/run/{capability}", post(run))
        .route("/probe/{id}", post(probe))
        .route("/pipeline", post(pipeline))
        .route("/health", get(health))
        .route("/manifests", get(list_manifests))
        .route("/metrics", get(metrics))
        .route("/manifest.webmanifest", get(webmanifest))
        .route("/sw.js", get(service_worker))
        .route("/icons/icon-192.png", get(icon_192))
        .route("/icons/icon-512.png", get(icon_512))
        .with_state(router.clone());

    // Apply auth middleware only when a token is configured
    if router.config.auth_token.is_some() {
        r = r.route_layer(middleware::from_fn_with_state(router, auth_middleware));
    }

    r
}

/// Spawn the PseudoMedusa gateway as an embeddable service.
/// Used both by the standalone binary and by the Tauri desktop wrapper.
/// Returns when the server stops.
pub async fn serve(
    config: Config,
    addr: std::net::SocketAddr,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let router = Arc::new(Router::new(config));

    let manifests_dir = std::env::var("PSEUDOMEDUSA_MANIFESTS")
        .unwrap_or_else(|_| "gateway/providers".to_string());
    match router.load_manifests(manifests_dir.into()).await {
        Ok(n) => info!(count = n, "manifests loaded"),
        Err(e) => warn!(%e, "failed to load manifests"),
    }

    // Start live mirror hydrator (searx.space every 3 hours)
    let hydrator = hydrator::Hydrator::new();
    let router_hydra = router.clone();
    tokio::spawn(async move {
        hydrator.run_periodic(router_hydra).await;
    });

    let app = app(router);

    info!(%addr, "pseudomedusa gateway listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app.into_make_service()).await?;
    Ok(())
}

// serde_json::json! macro is imported above; used for inline literal construction.
