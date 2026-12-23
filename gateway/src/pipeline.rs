//! Multi-step pipeline chaining engine.
//!
//! Downstream web apps send one JSON array of steps to POST /pipeline.
//! Each step's output feeds into the next step's input via {{step.N.output}} placeholders.
//! Intermediate temp files are cleaned up immediately upon step completion.
//!
//! Example pipeline JSON:
//!   [
//!     { "capability": "media.extract",   "input": { "url": "https://youtu.be/..." } },
//!     { "capability": "media.extract_audio", "input": { "file": "{{step.0.output}}" } },
//!     { "capability": "audio.transcribe", "input": { "file": "{{step.1.output}}" } }
//!   ]

use crate::Value;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PipelineStep {
    pub capability: String,
    pub input: Value,
}

#[derive(Debug)]
pub enum PipelineError {
    StepFailed(String),
    InvalidStep(String),
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PipelineError::StepFailed(s) => write!(f, "step failed: {s}"),
            PipelineError::InvalidStep(s) => write!(f, "invalid step: {s}"),
        }
    }
}

impl std::error::Error for PipelineError {}

/// Replace {{step.N.output}} placeholders in a JSON value with previous step outputs.
fn resolve_placeholders(value: &Value, step_outputs: &HashMap<String, Value>) -> Value {
    match value {
        Value::String(s) => {
            let mut result = s.clone();
            for (step_key, output) in step_outputs {
                let placeholder = format!("{{{{{}.output}}}}", step_key);
                if let Some(output_str) = output.as_str() {
                    result = result.replace(&placeholder, output_str);
                }
            }
            Value::String(result)
        }
        Value::Array(arr) => Value::Array(
            arr.iter().map(|v| resolve_placeholders(v, step_outputs)).collect(),
        ),
        Value::Object(obj) => Value::Object(
            obj.iter()
                .map(|(k, v)| (k.clone(), resolve_placeholders(v, step_outputs)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Find a provider manifest by capability name (first match).
async fn find_manifest_by_capability(
    router: &crate::Router,
    capability: &str,
) -> Option<crate::ProviderManifest> {
    let inner = router.registry.inner.lock().await;
    for (cap, vec) in &inner.by_capability {
        if cap == capability {
            if let Some((manifest, _)) = vec.first() {
                return Some(manifest.clone());
            }
        }
    }
    None
}

/// Execute a pipeline of steps through the router.
/// Each step is: { capability: string, input: object }
/// Step outputs are chained: {{step.0.output}}, {{step.1.output}}, etc.
pub async fn run_pipeline(
    router: &crate::Router,
    steps: &[PipelineStep],
) -> Result<Value, PipelineError> {
    let mut step_outputs: HashMap<String, Value> = HashMap::new();

    for (idx, step) in steps.iter().enumerate() {
        let step_key = format!("step.{idx}");

        // Resolve {{step.N.output}} placeholders in the input
        let resolved_input = resolve_placeholders(&step.input, &step_outputs);

        // Serialize the resolved input as the request body
        let body_bytes = serde_json::to_vec(&resolved_input).unwrap_or_default();

        let headers = axum::http::HeaderMap::new();
        let full_uri = format!("/run/{}", step.capability);
        let uri: axum::http::Uri = full_uri.parse().unwrap();

        // Find manifest by capability
        let manifest = find_manifest_by_capability(router, &step.capability).await
            .ok_or_else(|| PipelineError::InvalidStep(format!(
                "capability '{}' not found in any provider", step.capability
            )))?;

        // Determine driver and execute
        let outcome = match manifest.driver.as_str() {
            "http" => {
                crate::drive_http(
                    &manifest,
                    &step.capability,
                    axum::http::Method::POST,
                    &headers,
                    &uri,
                    body_bytes.into(),
                )
                .await
            }
            "cli" => {
                crate::drive_cli(&router.cli_driver, &manifest, &body_bytes.into()).await
            }
            "cdp" => {
                let input: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap_or_default();
                crate::drive_cdp(&router, &manifest, &step.capability, &input).await
            }
            "wasm" => {
                return Err(PipelineError::InvalidStep(format!(
                    "capability '{}' is client-wasm, cannot run in pipeline", step.capability
                )));
            }
            other => {
                return Err(PipelineError::InvalidStep(format!(
                    "unknown driver '{}'", other
                )));
            }
        };

        // Extract output from outcome
        let output = match outcome {
            crate::DriverOutcome::Json(_status, value) => value,
            crate::DriverOutcome::Stream(_status, _content_type, mut stream) => {
                // Collect all bytes from stream
                let mut bytes = Vec::new();
                while let Some(chunk) = futures_util::stream::StreamExt::next(&mut stream).await {
                    match chunk {
                        Ok(b) => bytes.extend_from_slice(&b),
                        Err(_) => break,
                    }
                }
                json!(String::from_utf8_lossy(&bytes))
            }
            crate::DriverOutcome::ClientFirst(_) => {
                return Err(PipelineError::InvalidStep(format!(
                    "capability '{}' is client-first, cannot run in pipeline", step.capability
                )));
            }
            crate::DriverOutcome::Unimplemented(msg) => {
                return Err(PipelineError::StepFailed(msg));
            }
        };

        step_outputs.insert(step_key.clone(), output.clone());
    }

    // Return the last step's output
    let last_key = format!("step.{}", steps.len() - 1);
    Ok(step_outputs
        .get(&last_key)
        .cloned()
        .unwrap_or(json!(null)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_placeholders() {
        let mut outputs = HashMap::new();
        outputs.insert("step.0".to_string(), json!("hello world"));
        outputs.insert("step.1".to_string(), json!("translated"));

        let input = json!({
            "text": "{{step.0.output}}",
            "lang": "{{step.1.output}}"
        });
        let result = resolve_placeholders(&input, &outputs);

        assert_eq!(result["text"], "hello world");
        assert_eq!(result["lang"], "translated");
    }
}
