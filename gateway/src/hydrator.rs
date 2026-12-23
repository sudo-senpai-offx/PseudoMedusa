//! Live SearXNG mirror hydration.
//!
//! Fetches https://searx.space/data/instances.json and filters for API-viable
//! nodes so PseudoMedusa never depends on hardcoded (and rotting) placeholder URLs.

use crate::Router;
use serde::Deserialize;
use serde_json;
use std::collections::HashMap;
use std::time::Duration;
use std::sync::Arc;

const SEARX_FEED_URL: &str = "https://searx.space/data/instances.json";
const HYDRATE_INTERVAL_SEC: u64 = 3 * 60 * 60; // 3 hours

#[derive(Deserialize)]
struct InstancesFeed {
    instances: HashMap<String, InstanceInfo>,
}

#[derive(Deserialize)]
struct InstanceInfo {
    #[serde(default = "default_normal")]
    network_type: String,
    timing: InstanceTiming,
    http: InstanceHttp,
}

#[derive(Deserialize, Default)]
struct InstanceTiming {
    #[serde(default)]
    search: SearchTiming,
}

#[derive(Deserialize, Default)]
struct SearchTiming {
    #[serde(default)]
    success_percentage: f64,
    #[serde(default)]
    all: Option<AllTiming>,
}

#[derive(Deserialize, Default)]
struct AllTiming {
    #[serde(default)]
    median: f64,
}

#[derive(Deserialize, Default)]
struct InstanceHttp {
    #[serde(default)]
    status_code: u16,
    #[serde(default)]
    error: Option<String>,
}

fn default_normal() -> String {
    "normal".into()
}

pub struct Hydrator {
    client: reqwest::Client,
}

impl Default for Hydrator {
    fn default() -> Self {
        Self::new()
    }
}

impl Hydrator {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .user_agent("PseudoMedusa-hydrator/0.1")
                .build()
                .expect("reqwest client"),
        }
    }

    /// Fetch and filter the live SearXNG instance feed for API-viable mirrors.
    pub async fn fetch_viable_mirrors(
        &self,
    ) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
        let resp = self
            .client
            .get(SEARX_FEED_URL)
            .timeout(Duration::from_secs(30))
            .send()
            .await?
            .error_for_status()?;
        let text = resp.text().await?;
        let feed: InstancesFeed = serde_json::from_str(&text)?;

        let mut mirrors: Vec<String> = feed
            .instances
            .into_iter()
            .filter(|(_url, info)| {
                // Skip Tor/hidden services unless Tor SOCKS5 is configured.
                if info.network_type != "normal" {
                    return false;
                }
                // HTTP must be reachable (200).
                if info.http.status_code != 200 {
                    return false;
                }
                // Skip nodes returning 403/429 errors.
                if let Some(err) = &info.http.error
                    && (err.contains("403") || err.contains("429")) {
                        return false;
                    }
                // Search must work reliably.
                if info.timing.search.success_percentage < 80.0 {
                    return false;
                }
                // Median search response under 1.5s.
                let median = info
                    .timing
                    .search
                    .all
                    .as_ref()
                    .map(|a| a.median)
                    .unwrap_or(f64::INFINITY);
                if median >= 1.5 {
                    return false;
                }
                true
            })
            .map(|(url, _)| url)
            .collect();

        mirrors.sort();
        mirrors.dedup();
        Ok(mirrors)
    }

    /// Run once immediately, then re-hydrate every HYDRATE_INTERVAL_SEC.
    pub async fn run_periodic(self, router: Arc<Router>) {
        if let Ok(mirrors) = self.fetch_viable_mirrors().await {
            let count = mirrors.len();
            router.merge_mirrors("search.web", mirrors).await;
            tracing::info!(count, "initial searxng mirror hydration complete");
        } else {
            tracing::warn!("initial searxng mirror hydration failed");
        }

        loop {
            tokio::time::sleep(Duration::from_secs(HYDRATE_INTERVAL_SEC)).await;
            match self.fetch_viable_mirrors().await {
                Ok(mirrors) => {
                    let count = mirrors.len();
                    router.merge_mirrors("search.web", mirrors).await;
                    tracing::info!(count, "searxng mirror re-hydration complete");
                }
                Err(e) => tracing::warn!(%e, "searxng mirror re-hydration failed"),
            }
        }
    }
}
