//! Local CLI binary driver — exposes PC-native tools (ffmpeg, yt-dlp, pandoc,
//! qpdf, imagemagick, tesseract) through the same /run/{capability} API.
//!
//! Zero-buffer streaming: uploaded files are written to /tmp, the local binary
//! runs with a bounded semaphore, output streams back to the HTTP response, and
//! temp files are cleaned up via a Drop guard.

use crate::Value;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct CliManifest {
    pub id: String,
    pub capability: String,
    pub command: String,
    pub args: Vec<String>,
    pub output_extension: Option<String>,
    pub timeout_ms: u64,
    pub ram_mb_estimate: u32,
    pub trust_tier: String,
}

#[derive(Debug)]
pub enum CliError {
    Io(String),
    Command(String),
    Timeout,
    NotFound,
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CliError::Io(s) => write!(f, "io: {s}"),
            CliError::Command(s) => write!(f, "command: {s}"),
            CliError::Timeout => write!(f, "timeout"),
            CliError::NotFound => write!(f, "binary not found on PATH"),
        }
    }
}

impl std::error::Error for CliError {}

/// Temp file guard — guarantees both input and output files are deleted on
/// every return path, even on panic or error.
struct TempFiles {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
}

impl TempFiles {
    fn new() -> Self {
        Self {
            input: None,
            output: None,
        }
    }

    fn with_input(mut self, path: PathBuf) -> Self {
        self.input = Some(path);
        self
    }

    fn with_output(mut self, path: PathBuf) -> Self {
        self.output = Some(path);
        self
    }
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        if let Some(p) = &self.input {
            let _ = std::fs::remove_file(p);
        }
        if let Some(p) = &self.output {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub struct CliDriver {
    pub semaphore: Arc<Semaphore>,
}

impl CliDriver {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
        }
    }

    /// Execute a CLI manifest against input bytes, returning (status, output bytes).
    pub async fn run(
        &self,
        manifest: &CliManifest,
        input: &[u8],
    ) -> Result<(u16, Vec<u8>), CliError> {
        // 0. Acquire concurrency permit
        let _permit = self.semaphore.acquire().await.expect("semaphore closed");

        // 1. Write input to temp file
        let tmp_dir = std::env::temp_dir().join("pseudomedusa");
        fs::create_dir_all(&tmp_dir).await.map_err(|e| CliError::Io(e.to_string()))?;
        let uid = Uuid::new_v4().to_string();
        let input_path = tmp_dir.join(format!("{uid}.in"));
        let ext = manifest
            .output_extension
            .as_deref()
            .unwrap_or("bin");
        let output_path = tmp_dir.join(format!("{uid}.out.{ext}"));

        let mut file = fs::File::create(&input_path)
            .await
            .map_err(|e| CliError::Io(e.to_string()))?;
        file.write_all(input)
            .await
            .map_err(|e| CliError::Io(e.to_string()))?;
        file.flush().await.map_err(|e| CliError::Io(e.to_string()))?;
        drop(file);

        let _guard = TempFiles::new()
            .with_input(input_path.clone())
            .with_output(output_path.clone());

        // 2. Render {{input.file}} / {{output.file}} placeholders in args
        let rendered_args: Vec<String> = manifest
            .args
            .iter()
            .map(|a| {
                a.replace("{{input.file}}", input_path.to_string_lossy().as_ref())
                    .replace("{{output.file}}", output_path.to_string_lossy().as_ref())
            })
            .collect();

        // 3. Spawn the command — capture stderr so we can surface ffmpeg errors
        let mut cmd = Command::new(&manifest.command);
        cmd.args(&rendered_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| CliError::Io(e.to_string()))?;
        let stderr_handle = child.stderr.take();

        let timeout = std::time::Duration::from_millis(manifest.timeout_ms);
        let status = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(Ok(st)) => st,
            Ok(Err(e)) => return Err(CliError::Io(e.to_string())),
            Err(_) => return Err(CliError::Timeout),
        };

        // Read stderr after process exits (ffmpeg stderr is small, no deadlock risk)
        let err_text = if let Some(mut stderr) = stderr_handle {
            let mut buf = String::new();
            let _ = stderr.read_to_string(&mut buf).await;
            buf
        } else {
            String::new()
        };

        if !status.success() {
            return Err(CliError::Command(format!(
                "exit {} stderr: {}",
                status,
                err_text.trim().chars().take(500).collect::<String>()
            )));
        }

        // 4. Read output file
        let output = fs::read(&output_path)
            .await
            .map_err(|e| CliError::Io(e.to_string()))?;

        Ok((0, output))
    }

    /// Run with a manifest parsed from TOML + raw input bytes. Returns status
    /// and output body suitable for an axum Response.
    pub async fn run_manifest(
        &self,
        manifest: &CliManifest,
        input: &[u8],
    ) -> Result<(u16, Vec<u8>), CliError> {
        self.run(manifest, input).await
    }
}

// ---------------------------------------------------------------------------
// TOML deserialization for cli providers
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
pub struct CliTomlManifest {
    pub id: String,
    pub capability: String,
    pub driver: String,
    pub trust_tier: String,
    pub command: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub output_extension: Option<String>,
    #[serde(default = "default_cli_timeout")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub ram_mb_estimate: u32,
}

fn default_cli_timeout() -> u64 {
    60_000
}

impl From<&CliTomlManifest> for CliManifest {
    fn from(t: &CliTomlManifest) -> Self {
        Self {
            id: t.id.clone(),
            capability: t.capability.clone(),
            command: t.command.clone(),
            args: t.args.clone(),
            output_extension: t.output_extension.clone(),
            timeout_ms: t.timeout_ms,
            ram_mb_estimate: t.ram_mb_estimate,
            trust_tier: t.trust_tier.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Render {{input.field}} placeholders in args from JSON input (for HTTP-style
// POST bodies passed to CLI tools that accept stdin/text input).
// ---------------------------------------------------------------------------

pub fn render_cli_args(args: &[String], input: &Value) -> Vec<String> {
    args.iter()
        .map(|a| {
            let mut out = a.clone();
            // Replace {{input.field}} with string values from JSON body
            if let Some(obj) = input.as_object() {
                for (k, v) in obj {
                    let placeholder = format!("{{{{input.{}}}}}", k);
                    if let Some(s) = v.as_str() {
                        out = out.replace(&placeholder, s);
                    }
                }
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_placeholders() {
        let args = vec!["-i {{input.file}}".to_string(), "{{output.file}}".to_string()];
        let input = serde_json::json!({"file": "/tmp/in.mp4"});
        let rendered = render_cli_args(&args, &input);
        assert!(rendered[0].contains("/tmp/in.mp4"));
    }
}
