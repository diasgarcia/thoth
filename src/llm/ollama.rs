use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use indicatif::{ProgressBar, ProgressStyle};
use serde::{Deserialize, Serialize};

use crate::llm::{Summarizer, SummaryOutput, SummaryRequest, build_prompt, parse_summary_json};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct OllamaClient {
    base_url: String,
    model: String,
    ollama_bin: PathBuf,
    spawned_child: Mutex<Option<Child>>,
}

impl Drop for OllamaClient {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.spawned_child.lock()
            && let Some(mut child) = guard.take()
        {
            #[cfg(windows)]
            {
                // Kill the whole process tree so Ollama's GPU runner subprocesses exit too.
                let _ = Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &child.id().to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[derive(Serialize)]
struct GenerateBody<'a> {
    model: &'a str,
    prompt: &'a str,
    format: &'a str,
    stream: bool,
    options: GenerateOptions,
}

#[derive(Serialize)]
struct GenerateOptions {
    temperature: f32,
    num_ctx: u32,
}

#[derive(Deserialize)]
struct StreamChunk {
    #[serde(default)]
    response: String,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    eval_count: Option<u64>,
    #[serde(default)]
    eval_duration: Option<u64>,
}

// Keep KV cache compact on 6 GB GPUs by sizing context to the prompt plus summary headroom.
pub fn choose_num_ctx(prompt_chars: usize) -> u32 {
    let estimated_tokens = (prompt_chars / 3) + 1_500;
    match estimated_tokens {
        0..=4_096 => 4_096,
        4_097..=8_192 => 8_192,
        8_193..=12_288 => 12_288,
        _ => 16_384,
    }
}

#[derive(Deserialize)]
struct TagsResponse {
    #[serde(default)]
    models: Vec<ModelItem>,
}

#[derive(Deserialize)]
struct ModelItem {
    name: String,
}

#[derive(Serialize)]
struct PullBody<'a> {
    name: &'a str,
    stream: bool,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct PullChunk {
    #[serde(default)]
    status: String,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    completed: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

impl OllamaClient {
    pub fn new(base_url: &str, model: &str, ollama_bin: PathBuf) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            ollama_bin,
            spawned_child: Mutex::new(None),
        }
    }

    pub fn is_local_url(&self) -> bool {
        self.base_url.contains("127.0.0.1") || self.base_url.contains("localhost")
    }

    pub fn ensure_running(&self) -> Result<()> {
        if self.list_models().is_ok() {
            return Ok(());
        }
        if !self.is_local_url() {
            return Ok(());
        }

        let spinner = new_spinner("Starting local Ollama server...");

        let work_dir = self
            .ollama_bin
            .parent()
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);

        let mut cmd = Command::new(&self.ollama_bin);
        cmd.arg("serve")
            .current_dir(work_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        apply_portable_models_env(&mut cmd, &self.ollama_bin);

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd.spawn().with_context(|| {
            format!(
                "failed to auto-start `{}` serve (run `thoth config` to install Ollama)",
                self.ollama_bin.display()
            )
        })?;

        if let Ok(mut guard) = self.spawned_child.lock() {
            *guard = Some(child);
        }

        let deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < deadline {
            if self.list_models().is_ok() {
                spinner.finish_and_clear();
                return Ok(());
            }
            thread::sleep(Duration::from_millis(250));
        }

        spinner.finish_and_clear();
        bail!(
            "started `ollama serve` but {} did not respond in time",
            self.base_url
        )
    }

    pub fn list_models(&self) -> Result<Vec<String>> {
        let url = format!("{}/api/tags", self.base_url);
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(5))
            .build();
        let resp: TagsResponse = agent
            .get(&url)
            .call()
            .with_context(|| format!("could not reach Ollama at {}", self.base_url))?
            .into_json()
            .context("invalid JSON from Ollama /api/tags")?;

        Ok(resp.models.into_iter().map(|m| m.name).collect())
    }

    pub fn pull_model(&self, model: &str) -> Result<()> {
        self.ensure_running()?;

        let url = format!("{}/api/pull", self.base_url);
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(300))
            .build();

        let pb = new_spinner(&format!("Pulling {model}..."));
        let resp = match agent.post(&url).send_json(PullBody {
            name: model,
            stream: true,
        }) {
            Ok(resp) => resp,
            Err(err) => {
                pb.finish_and_clear();
                return Err(err).with_context(|| format!("failed to pull '{model}' via {url}"));
            }
        };

        let bar_style = ProgressStyle::with_template(
            "  {spinner:.cyan} {msg} [{bar:18.cyan/dim}] {bytes}/{total_bytes} ({bytes_per_sec}, {eta})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
        let spinner_style = ProgressStyle::with_template("  {spinner:.cyan} {msg}")
            .unwrap_or_else(|_| ProgressStyle::default_spinner());

        let mut using_bar = false;
        let reader = BufReader::new(resp.into_reader());
        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(err) => {
                    pb.finish_and_clear();
                    return Err(err).context("interrupted while reading Ollama pull stream");
                }
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(chunk) = serde_json::from_str::<PullChunk>(trimmed) else {
                continue;
            };
            if let Some(err_msg) = chunk.error {
                pb.finish_and_clear();
                bail!("ollama pull '{model}' failed: {err_msg}");
            }
            if let Some(total) = chunk.total.filter(|&t| t > 0) {
                if !using_bar {
                    pb.set_style(bar_style.clone());
                    using_bar = true;
                }
                pb.set_length(total);
                pb.set_position(chunk.completed.unwrap_or(0));
                pb.set_message(format!("Pulling {model}"));
            } else if !chunk.status.is_empty() {
                if using_bar {
                    pb.set_style(spinner_style.clone());
                    using_bar = false;
                }
                pb.set_message(format!("Pulling {model}: {}", chunk.status));
            }
        }

        pb.finish_and_clear();
        Ok(())
    }
}

fn apply_portable_models_env(cmd: &mut Command, ollama_bin: &Path) {
    if std::env::var_os("OLLAMA_MODELS").is_none()
        && let Some(parent) = ollama_bin.parent().filter(|p| !p.as_os_str().is_empty())
    {
        cmd.env("OLLAMA_MODELS", parent.join("models"));
    }
}

fn new_spinner(message: &str) -> ProgressBar {
    let pb = ProgressBar::new_spinner();
    let style = ProgressStyle::with_template("  {spinner:.cyan} [{elapsed_precise}] {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner());
    pb.set_style(style);
    pb.set_message(message.to_string());
    pb.enable_steady_tick(Duration::from_millis(120));
    pb
}

impl Summarizer for OllamaClient {
    fn summarize(&self, req: &SummaryRequest<'_>) -> Result<SummaryOutput> {
        self.ensure_running()?;
        let prompt = build_prompt(req);
        let num_ctx = choose_num_ctx(prompt.len());
        let url = format!("{}/api/generate", self.base_url);
        let body = GenerateBody {
            model: &self.model,
            prompt: &prompt,
            format: "json",
            stream: true,
            options: GenerateOptions {
                temperature: 0.2,
                num_ctx,
            },
        };

        let started = Instant::now();
        let spinner = new_spinner(&format!(
            "Summarizing with {} (loading model, ctx {num_ctx})...",
            self.model
        ));

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(300))
            .build();

        let response = match agent.post(&url).send_json(&body) {
            Ok(resp) => resp,
            Err(err) => {
                spinner.finish_and_clear();
                return Err(err).with_context(|| {
                    format!(
                        "Ollama request failed at {url} (make sure Ollama is running and model '{}' is pulled)",
                        self.model
                    )
                });
            }
        };

        let reader = BufReader::new(response.into_reader());
        let mut full_response = String::new();
        let mut streamed_tokens: u64 = 0;
        let mut first_token_at: Option<Instant> = None;
        let mut final_eval_count: Option<u64> = None;
        let mut final_eval_duration_ns: Option<u64> = None;

        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(err) => {
                    spinner.finish_and_clear();
                    return Err(err).context("failed reading Ollama stream");
                }
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let chunk: StreamChunk = match serde_json::from_str(trimmed) {
                Ok(c) => c,
                Err(err) => {
                    spinner.finish_and_clear();
                    return Err(err).context("invalid NDJSON chunk from Ollama /api/generate");
                }
            };

            if !chunk.response.is_empty() {
                full_response.push_str(&chunk.response);
                streamed_tokens += 1;
                let gen_start = *first_token_at.get_or_insert_with(Instant::now);
                let gen_secs = gen_start.elapsed().as_secs_f64();
                if gen_secs >= 0.2 {
                    let tps = streamed_tokens as f64 / gen_secs;
                    spinner.set_message(format!(
                        "Summarizing with {} · {streamed_tokens} tokens ({tps:.1} tok/s)",
                        self.model
                    ));
                } else {
                    spinner.set_message(format!(
                        "Summarizing with {} · {streamed_tokens} tokens",
                        self.model
                    ));
                }
            }

            if chunk.done {
                final_eval_count = chunk.eval_count;
                final_eval_duration_ns = chunk.eval_duration;
                break;
            }
        }

        spinner.finish_and_clear();

        let tokens = final_eval_count.unwrap_or(streamed_tokens);
        let tps_str = match (final_eval_count, final_eval_duration_ns) {
            (Some(count), Some(ns)) if ns > 0 => {
                let tps = count as f64 / (ns as f64 / 1_000_000_000.0);
                format!(", {tps:.1} tok/s")
            }
            _ => String::new(),
        };
        println!(
            "  ✓ Summarized with {} ({tokens} tokens{tps_str}) in {:.1}s",
            self.model,
            started.elapsed().as_secs_f64()
        );

        parse_summary_json(&full_response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_local_and_remote_ollama_urls() {
        let local = OllamaClient::new(
            "http://127.0.0.1:11434",
            "qwen2.5:7b",
            PathBuf::from("ollama"),
        );
        let remote = OllamaClient::new(
            "http://100.75.160.17:11434",
            "qwen2.5:7b",
            PathBuf::from("ollama"),
        );

        assert!(local.is_local_url());
        assert!(!remote.is_local_url());
    }

    #[test]
    fn scales_context_window_to_prompt_size() {
        let short_ctx = choose_num_ctx(3_000);
        let medium_ctx = choose_num_ctx(15_000);
        let long_ctx = choose_num_ctx(30_000);
        let huge_ctx = choose_num_ctx(60_000);

        assert_eq!(short_ctx, 4_096);
        assert_eq!(medium_ctx, 8_192);
        assert_eq!(long_ctx, 12_288);
        assert_eq!(huge_ctx, 16_384);
    }

    #[test]
    fn parses_streaming_ollama_pull_progress_chunk() {
        let line = r#"{"status":"pulling layer","total":4700000000,"completed":1200000000}"#;

        let chunk: PullChunk = serde_json::from_str(line).expect("parse pull chunk");

        assert_eq!(chunk.status, "pulling layer");
        assert_eq!(chunk.total, Some(4_700_000_000));
        assert_eq!(chunk.completed, Some(1_200_000_000));
        assert_eq!(chunk.error, None);
    }
}
