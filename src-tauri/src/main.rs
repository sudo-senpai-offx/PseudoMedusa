#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Start the PseudoMedusa gateway (Axum) on 127.0.0.1:8080 inside Tauri's
/// tokio runtime. Safe to call multiple times — second call is a no-op.
#[tauri::command]
async fn start_gateway(state: State<'_, GatewayState>) -> Result<String, String> {
    let mut handle = state.handle.lock().await;
    if handle.is_some() {
        return Ok("already running".into());
    }

    let handle_val = tokio::spawn(async move {
        let config = pseudomedusa_gateway::Config {
            max_cdp_contexts: 8,
            max_cli_jobs: 16,
            ..Default::default()
        };
        let addr: std::net::SocketAddr = "127.0.0.1:8080".parse().unwrap();
        if let Err(e) = pseudomedusa_gateway::serve(config, addr).await {
            tracing::error!(%e, "gateway stopped");
        }
    });
    *handle = Some(handle_val);
    Ok("started".into())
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

// ---------------------------------------------------------------------------
// Tauri setup + window events
// ---------------------------------------------------------------------------

fn main() {
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("PSEUDOMEDUSA_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .with(tracing_subscriber::fmt::layer())
        .init();

    tauri::Builder::default()
        .manage(GatewayState {
            handle: TokioMutex::new(None),
        })
        .manage(LightpandaState {
            child: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            start_gateway,
            stop_gateway,
            get_metrics,
            restart_lightpanda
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
                .item(&tauri::menu::MenuItemBuilder::new("Open Storefront").id("open").build(app)?)
                .item(&tauri::menu::MenuItemBuilder::new("Restart Lightpanda").id("restart_lp").build(app)?)
                .separator(app)?
                .item(&tauri::menu::MenuItemBuilder::new("Quit").id("quit").build(app)?)
                .build()?;

            let _tray = tauri::tray::TrayIconBuilder::new()
                .menu(&tray_menu)
                .show_menu_on_left_click(true)
                .tooltip("PseudoMedusa — local tool router")
                .on_menu_event(|app, event| match event.id.as_str() {
                    "open" => {
                        if let Some(window) = app.get_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "restart_lp" => {
                        let _ = app
                            .state::<LightpandaState>()
                            .child
                            .lock()
                            .unwrap()
                            .take();
                        // Actual restart is triggered via the restart_lightpanda command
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
