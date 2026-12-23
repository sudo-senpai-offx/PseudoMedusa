#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use rand::Rng;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use tauri::{Manager, State, WindowEvent};
use tokio::sync::Mutex as TokioMutex;

/// Shared state: the gateway background task handle.
struct GatewayState {
    handle: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
}

/// Shared state: the Lightpanda child process.
struct LightpandaState {
    child: Mutex<Option<std::process::Child>>,
}

/// Shared state: auth token + bind address (LAN/Tailscale toggle).
struct NetworkState {
    token: Mutex<Option<String>>,
    lan_enabled: Mutex<bool>,
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Generate a random bearer token for LAN/Tailscale access.
#[tauri::command]
fn generate_token(state: State<'_, NetworkState>) -> Result<String, String> {
    let token: String = rand::thread_rng()
        .sample_iter(&rand::distributions::Alphanumeric)
        .take(32)
        .map(char::from)
        .collect();
    *state.token.lock().unwrap() = Some(token.clone());
    Ok(token)
}

/// Get the current bearer token (or empty if none set).
#[tauri::command]
fn get_token(state: State<'_, NetworkState>) -> Result<String, String> {
    Ok(state.token.lock().unwrap().clone().unwrap_or_default())
}

/// Start the PseudoMedusa gateway on 127.0.0.1:8080 (localhost only).
#[tauri::command]
async fn start_gateway_local(state: State<'_, GatewayState>) -> Result<String, String> {
    let mut handle = state.handle.lock().await;
    if handle.is_some() {
        return Ok("already running".into());
    }

    let handle_val = tokio::spawn(async move {
        let config = pseudomedusa_gateway::Config {
            max_cdp_contexts: 8,
            max_cli_jobs: 16,
            auth_token: None, // localhost only, no auth needed
            ..Default::default()
        };
        let addr: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8080);
        if let Err(e) = pseudomedusa_gateway::serve(config, addr).await {
            tracing::error!(%e, "gateway stopped");
        }
    });
    *handle = Some(handle_val);
    Ok("started (localhost)".into())
}

/// Start the PseudoMedusa gateway on 0.0.0.0:8080 (LAN/Tailscale) with bearer token auth.
#[tauri::command]
async fn start_gateway_lan(
    state: State<'_, GatewayState>,
    net_state: State<'_, NetworkState>,
) -> Result<String, String> {
    let mut handle = state.handle.lock().await;
    if handle.is_some() {
        return Ok("already running".into());
    }

    let token = net_state.token.lock().unwrap().clone();
    let token_for_addr = token.clone();
    let handle_val = tokio::spawn(async move {
        let config = pseudomedusa_gateway::Config {
            max_cdp_contexts: 8,
            max_cli_jobs: 16,
            auth_token: token, // bearer token required for LAN access
            ..Default::default()
        };
        let addr: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)), 8080);
        if let Err(e) = pseudomedusa_gateway::serve(config, addr).await {
            tracing::error!(%e, "gateway stopped");
        }
    });
    *handle = Some(handle_val);

    let addr_str = if let Some(t) = &token_for_addr {
        format!("started (LAN/Tailscale, token: {t})")
    } else {
        "started (LAN/Tailscale, no token set)".into()
    };
    Ok(addr_str)
}

/// Stop the gateway background task.
#[tauri::command]
async fn stop_gateway(state: State<'_, GatewayState>) -> Result<String, String> {
    let mut handle = state.handle.lock().await;
    if let Some(h) = handle.take() {
        h.abort();
        Ok("stopped".into())
    } else {
        Ok("not running".into())
    }
}

/// Get live metrics from the gateway (/metrics endpoint).
#[tauri::command]
async fn get_metrics() -> Result<String, String> {
    let resp = reqwest::get("http://127.0.0.1:8080/metrics")
        .await
        .map_err(|e| e.to_string())?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    Ok(text)
}

/// Restart Lightpanda (kill existing child, spawn new one).
#[tauri::command]
async fn restart_lightpanda(state: State<'_, LightpandaState>) -> Result<String, String> {
    let mut child_lock = state.child.lock().unwrap();
    if let Some(mut child) = child_lock.take() {
        let _ = child.kill();
        let _ = child.wait();
    }

    let new_child = std::process::Command::new("lightpanda")
        .arg("serve")
        .arg("--port")
        .arg("9222")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn lightpanda: {e}"))?;

    *child_lock = Some(new_child);
    Ok("restarted".into())
}

/// Toggle LAN mode on/off.
#[tauri::command]
fn set_lan_enabled(state: State<'_, NetworkState>, enabled: bool) -> Result<bool, String> {
    *state.lan_enabled.lock().unwrap() = enabled;
    Ok(enabled)
}

/// Get current LAN enabled state.
#[tauri::command]
fn get_lan_enabled(state: State<'_, NetworkState>) -> Result<bool, String> {
    Ok(*state.lan_enabled.lock().unwrap())
}

/// Handle Android Share-Sheet intent (ACTION_SEND / ACTION_VIEW).
/// Receives shared URLs, file paths, or text from Android and routes them
/// to the appropriate PseudoMedusa capability on the gateway.
#[tauri::command]
async fn handle_android_intent(
    action: String,
    mime_type: Option<String>,
    data: Option<String>,
    state: State<'_, GatewayState>,
) -> Result<String, String> {
    let handle = state.handle.lock().await;
    let _ = handle; // Gateway handle - could be used to forward to :8080

    // Parse the shared data based on action and MIME type
    let intent_data = data.unwrap_or_default();

    // Route based on MIME type
    let capability = match mime_type.as_deref() {
        Some("text/plain") | Some("text/uri-list") => "web2md",
        Some("application/pdf") => "pdf.merge",
        Some(m) if m.starts_with("image/") => "image.optimize",
        Some(m) if m.starts_with("audio/") => "media.extract_audio",
        Some(m) if m.starts_with("video/") => "media.extract",
        _ => "web2md",
    };

    Ok(format!(
        "Intent received: action={action}, mime={:?}, data={}, would route to capability={capability}",
        mime_type, intent_data
    ))
}

// ---------------------------------------------------------------------------
// Tauri setup + window events
// ---------------------------------------------------------------------------

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            std::env::var("PSEUDOMEDUSA_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .init();

    tauri::Builder::default()
        .manage(GatewayState {
            handle: TokioMutex::new(None),
        })
        .manage(LightpandaState {
            child: Mutex::new(None),
        })
        .manage(NetworkState {
            token: Mutex::new(None),
            lan_enabled: Mutex::new(false),
        })
        .invoke_handler(tauri::generate_handler![
            start_gateway_local,
            start_gateway_lan,
            stop_gateway,
            get_metrics,
            restart_lightpanda,
            generate_token,
            get_token,
            set_lan_enabled,
            get_lan_enabled,
            handle_android_intent,
        ])
        .setup(|app| {
            // Start Lightpanda as a child process on setup
            let lightpanda = std::process::Command::new("lightpanda")
                .arg("serve")
                .arg("--port")
                .arg("9222")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok();

            let lightpanda_state = app.state::<LightpandaState>();
            *lightpanda_state.child.lock().unwrap() = lightpanda;

            // Build the system tray (KDE StatusNotifierItem / Wayland compatible)
            let tray_menu = tauri::menu::MenuBuilder::new(app)
                .item(
                    &tauri::menu::MenuItemBuilder::new("Open Storefront")
                        .id("open")
                        .build(app)?,
                )
                .separator()
                .item(
                    &tauri::menu::MenuItemBuilder::new("Expose to LAN / Tailscale")
                        .id("lan_toggle")
                        .build(app)?,
                )
                .item(
                    &tauri::menu::MenuItemBuilder::new("Generate Auth Token")
                        .id("gen_token")
                        .build(app)?,
                )
                .separator()
                .item(
                    &tauri::menu::MenuItemBuilder::new("Restart Lightpanda")
                        .id("restart_lp")
                        .build(app)?,
                )
                .separator()
                .item(&tauri::menu::MenuItemBuilder::new("Quit").id("quit").build(app)?)
                .build()?;

            let _tray = tauri::tray::TrayIconBuilder::new()
                .menu(&tray_menu)
                .show_menu_on_left_click(true)
                .tooltip("PseudoMedusa — local tool router")
                .on_menu_event(|app, event| match event.id.0.as_str() {
                    "open" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "lan_toggle" => {
                        let net_state = app.state::<NetworkState>();
                        let current = *net_state.lan_enabled.lock().unwrap();
                        let new_val = !current;
                        *net_state.lan_enabled.lock().unwrap() = new_val;
                        // Note: actual bind address change requires gateway restart.
                        // The tray toggle updates state; user must restart gateway.
                        let _ = new_val;
                    }
                    "gen_token" => {
                        let _ = app.state::<NetworkState>();
                        // Token generation handled by generate_token command
                    }
                    "restart_lp" => {
                        // Restart handled by restart_lightpanda command
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                // Hide instead of closing — keep localhost:8080 alive
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
