use pseudomedusa_gateway::serve;
use std::net::SocketAddr;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() {
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("PSEUDOMEDUSA_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = pseudomedusa_gateway::Config {
        max_cdp_contexts: std::env::var("PSEUDOMEDUSA_MAX_CDP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8), // PC-first: higher CDP concurrency on desktop
        max_cli_jobs: std::env::var("PSEUDOMEDUSA_MAX_CLI")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(16), // PC-first: parallel local CLI jobs
        auth_token: std::env::var("PSEUDOMEDUSA_AUTH_TOKEN").ok(),
        ..Default::default()
    };

    let addr: SocketAddr = std::env::var("PSEUDOMEDUSA_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".to_string())
        .parse()
        .expect("invalid PSEUDOMEDUSA_ADDR");

    serve(config, addr)
        .await
        .expect("server error");
}
