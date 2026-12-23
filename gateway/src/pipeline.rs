//! Multi-step pipeline chaining engine — binary-safe.
//!
//! Downstream web apps send one JSON array of steps to POST /pipeline.
//! Each step's output feeds into the next step's input via {{step.N.output}} placeholders.
//!
//! Binary-safe design:
//!   • CLI step outputs that are binary (MP3, PDF, PNG, etc.) are written to
//!     /tmp/pseudomedusa/pipeline-<uid>-<step>.<ext> and the FILE PATH is
//!       returned as {{step.N.output}}.
//!   • The next CLI step reads that path via {{input.file}}.
//!   • Intermediate temp files are cleaned up via Drop guards after each step.
//!   • HTTP text outputs (JSON, HTML, markdown) are passed as strings.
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
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use uuid::Uuid;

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

/// A step output is either a file path (binary) or text/JSON (string).
#[derive(Debug, Clone)]
enum StepOutput {
    File(PathBuf),
    Text(String),
    Json(Value),
}

/// Temp file guard — guarantees cleanup of pipeline intermediate files.
struct PipelineTempFile(PathBuf);

impl Drop for PipelineTempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Replace {{step.N.output}} placeholders in a JSON value with previous step outputs.
/// For File outputs, the path string is substituted.
fn resolve_placeholders(value: &Value, step_outputs: &HashMap<String, StepOutput>) -> Value {
    match value {
        Value::String(s) => {
            let mut result = s.clone();
            for (step_key, output) in step_outputs {
                let placeholder = format!("{{{{{}.output}}}}", step_key);
                let replacement = match output {
                    StepOutput::File(p) => p.to_string_lossy().to_string(),
                    StepOutput::Text(s) => s.clone(),
                    StepOutput::Json(v) => serde_json::to_string(v).unwrap_or_default(),
                };
                result = result.replace(&placeholder, &replacement);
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

/// Determine if a driver outcome contains binary data that should be saved to file.
fn is_binary_driver(driver: &str) -> bool {
    matches!(driver, "cli" | "cdp")
}

/// Execute a pipeline of steps through the router.
pub async fn run_pipeline(
    router: &crate::Router,
    steps: &[PipelineStep],
) -> Result<Value, PipelineError> {
    let mut step_outputs: HashMap<String, StepOutput> = HashMap::new();
    let mut temp_guards: Vec<PipelineTempFile> = Vec::new();

    let tmp_dir = std::env::temp_dir().join("pseudomedusa/pipeline");
    fs::create_dir_all(&tmp_dir).map_err(|e| PipelineError::StepFailed(e.to_string()))?;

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
            crate::DriverOutcome::Json(_status, value) => {
                // For CLI drivers, the JSON value IS the output text (or file path hint)
                if is_binary_driver(&manifest.driver) {
                    // CLI drivers write output to temp file and return the path as text
                    let text = if let Value::String(s) = &value {
                        s.clone()
                    } else {
                        serde_json::to_string(&value).unwrap_or_default()
                    };
                    // If the text looks like a file path, treat it as File
                    if text.starts_with("/tmp/pseudomedusa/") {
                        StepOutput::File(PathBuf::from(text))
                    } else {
                        StepOutput::Text(text)
                    }
                } else {
                    // HTTP text output — pass as JSON/text
                    StepOutput::Json(value)
                }
            }
            crate::DriverOutcome::Stream(_status, _content_type, mut stream) => {
                // Binary stream — write to temp file
                let mut bytes = Vec::new();
                while let Some(chunk) = futures_util::stream::StreamExt::next(&mut stream).await {
                    match chunk {
                        Ok(b) => bytes.extend_from_slice(&b),
                        Err(_) => break,
                    }
                }
                let ext = manifest
                    .output_extension
                    .as_deref()
                    .unwrap_or("bin");
                let uid = Uuid::new_v4();
                let file_path = tmp_dir.join(format!("{uid}-{idx}.{ext}"));
                {
                    let mut f = fs::File::create(&file_path)
                        .map_err(|e| PipelineError::StepFailed(e.to_string()))?;
                    f.write_all(&bytes)
                        .map_err(|e| PipelineError::StepFailed(e.to_string()))?;
                }
                temp_guards.push(PipelineTempFile(file_path.clone()));
                StepOutput::File(file_path)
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
    let final_output = step_outputs
        .get(&last_key)
        .cloned()
        .unwrap_or(StepOutput::Text(String::new()));

    // Convert to JSON for the response
    let result = match final_output {
        StepOutput::File(p) => json!({ "type": "file", "path": p.to_string_lossy() }),
        StepOutput::Text(s) => json!({ "type": "text", "text": s }),
        StepOutput::Json(v) => v,
    };

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_placeholders() {
        let mut outputs = HashMap::new();
        outputs.insert(
            "step.0".to_string(),
            StepOutput::File(PathBuf::from("/tmp/pseudomedusa/abc.mp3")),
        );
        outputs.insert("step.1".to_string(), StepOutput::Text("translated".to_string()));

        let input = json!({
            "file": "{{step.0.output}}",
            "lang": "{{step.1.output}}"
        });
        let result = resolve_placeholders(&input, &outputs);

        assert_eq!(result["file"], "/tmp/pseudomedusa/abc.mp3");
        assert_eq!(result["lang"], "translated");
    }

    #[test]
    fn test_resolve_placeholders_json() {
        let mut outputs = HashMap::new();
        outputs.insert(
            "step.0".to_string(),
            StepOutput::Json(json!({"result": "hello"})),
        );

        let input = json!({ "data": "{{step.0.output}}" });
        let result = resolve_placeholders(&input, &outputs);

        assert_eq!(result["data"], r#"{"result":"hello"}"#);
    }
}
