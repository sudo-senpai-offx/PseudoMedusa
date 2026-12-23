use axum::serve;
use pseudomedusa_gateway::{app, Config, Router, hydrator};
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::{info, warn};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() {
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("PSEUDOMEDUSA_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = Config {
        max_cdp_contexts: std::env::var("PSEUDOMEDUSA_MAX_CDP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8), // PC-first: higher CDP concurrency on desktop
        max_cli_jobs: std::env::var("PSEUDOMEDUSA_MAX_CLI")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(16), // PC-first: parallel local CLI jobs
        ..Default::default()
    };
    let router = Arc::new(Router::new(config));

    let manifests_dir = std::env::var("PSEUDOMEDUSA_MANIFESTS")
        .unwrap_or_else(|_| "gateway/providers".to_string());
    match router.load_manifests(manifests_dir.into()).await {
        Ok(n) => info!(count = n, "manifests loaded"),
        Err(e) => warn!(%e, "failed to load manifests"),
    }

    // Start live SearXNG mirror hydrator (fetches searx.space on startup,
    // then every 3 hours) — no hardcoded placeholder mirrors.
    let hydrator = hydrator::Hydrator::new();
    let router_hydra = router.clone();
    tokio::spawn(async move {
        hydrator.run_periodic(router_hydra).await;
    });

    let app = app(router);

    let addr: SocketAddr = std::env::var("PSEUDOMEDUSA_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".to_string())
        .parse()
        .expect("invalid PSEUDOMEDUSA_ADDR");

    info!(%addr, "pseudomedusa gateway listening");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to bind address");
    serve(listener, app.into_make_service())
        .await
        .expect("server error");
}
