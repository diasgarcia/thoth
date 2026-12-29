use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use indicatif::{ProgressBar, ProgressStyle};
use serde::{Deserialize, Serialize};

use crate::llm::{
    FINAL_JSON_MAX_ATTEMPTS, JsonCompletion, OPENAI_CHUNK_CHARS, OPENAI_MAX_SINGLE_PASS_CHARS,
    Summarizer, SummaryOutput, SummaryRequest, summarize_json_with_retry, summarize_with_chunking,
};

pub struct OpenAiCompatClient {
    base_url: String,
    model: String,
    api_key: String,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    temperature: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat<'a>>,
    messages: Vec<ChatMessage<'a>>,
}

#[derive(Serialize)]
struct ResponseFormat<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
}

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChatChoiceMessage {
    content: Option<String>,
}

impl OpenAiCompatClient {
    pub fn new(base_url: &str, model: &str, api_key: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_key: api_key.to_string(),
        }
    }

    pub fn resolve_api_key(config_key: Option<&str>, env_var: Option<&str>) -> Result<String> {
        if let Some(var) = env_var.filter(|v| !v.trim().is_empty())
            && let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
        {
            return Ok(val.trim().to_string());
        }
        if let Some(key) = config_key.filter(|k| !k.trim().is_empty()) {
            return Ok(key.trim().to_string());
        }
        bail!(
            "API key not found: set environment variable {:?} or run `thoth config`",
            env_var.unwrap_or("DEEPSEEK_API_KEY")
        );
    }
}

impl OpenAiCompatClient {
    fn complete(&self, prompt: &str, json_mode: bool, stage_label: &str) -> Result<JsonCompletion> {
        let url = format!("{}/chat/completions", self.base_url);
        let body = ChatRequest {
            model: &self.model,
            temperature: 0.2,
            response_format: json_mode.then_some(ResponseFormat {
                kind: "json_object",
            }),
            messages: vec![ChatMessage {
                role: "user",
                content: prompt,
            }],
        };

        let started = Instant::now();
        let spinner = ProgressBar::new_spinner();
        let style = ProgressStyle::with_template("  {spinner:.cyan} [{elapsed_precise}] {msg}")
            .unwrap_or_else(|_| ProgressStyle::default_spinner());
        spinner.set_style(style);
        spinner.set_message(format!("{stage_label} with {}...", self.model));
        spinner.enable_steady_tick(Duration::from_millis(120));

        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(180))
            .build();

        let resp_res = agent
            .post(&url)
            .set("Authorization", &format!("Bearer {}", self.api_key))
            .send_json(&body);

        let resp: ChatResponse = match resp_res {
            Ok(r) => {
                spinner.finish_and_clear();
                r.into_json()
                    .context("invalid JSON response from OpenAI-compatible API")?
            }
            Err(err) => {
                spinner.finish_and_clear();
                return Err(err).with_context(|| {
                    format!("LLM API request failed at {url} (model '{}')", self.model)
                });
            }
        };

        let choice = resp
            .choices
            .into_iter()
            .next()
            .context("LLM API returned no choices")?;
        let completion = extract_completion(
            choice.message.content,
            choice.finish_reason.as_deref(),
            &self.model,
            json_mode,
        )?;

        if completion.truncated {
            println!(
                "  ! {stage_label} with {} hit output token limit in {:.1}s",
                self.model,
                started.elapsed().as_secs_f64()
            );
        } else {
            println!(
                "  ✓ {stage_label} with {} in {:.1}s",
                self.model,
                started.elapsed().as_secs_f64()
            );
        }

        Ok(completion)
    }
}

fn extract_completion(
    content: Option<String>,
    finish_reason: Option<&str>,
    model: &str,
    json_mode: bool,
) -> Result<JsonCompletion> {
    let truncated = finish_reason == Some("length");
    let text = content.unwrap_or_default();

    if text.trim().is_empty() {
        if truncated && json_mode {
            return Ok(JsonCompletion {
                content: text,
                truncated: true,
            });
        }
        if truncated {
            bail!(
                "LLM API hit its output token limit before emitting a response (model '{}')",
                model
            );
        }
        bail!(
            "LLM API returned empty message content (model '{}', finish_reason: {:?})",
            model,
            finish_reason
        );
    }

    Ok(JsonCompletion {
        content: text,
        truncated,
    })
}

impl Summarizer for OpenAiCompatClient {
    fn summarize(&self, req: &SummaryRequest<'_>) -> Result<SummaryOutput> {
        summarize_with_chunking(
            req,
            OPENAI_MAX_SINGLE_PASS_CHARS,
            OPENAI_CHUNK_CHARS,
            |idx, total, chunk_prompt| {
                let completion = self.complete(
                    chunk_prompt,
                    false,
                    &format!("Summarizing part {idx}/{total}"),
                )?;
                Ok(completion.content)
            },
            |final_prompt| {
                summarize_json_with_retry(
                    final_prompt,
                    FINAL_JSON_MAX_ATTEMPTS,
                    |attempt, prompt| {
                        let label = if attempt == 1 {
                            "Summarized"
                        } else {
                            "Summarized (retry)"
                        };
                        self.complete(prompt, true, label)
                    },
                )
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_api_key_from_config_when_env_is_absent() {
        let key = OpenAiCompatClient::resolve_api_key(
            Some("sk-test-123"),
            Some("THOTH_NONEXISTENT_TEST_ENV_KEY"),
        )
        .expect("resolve key");

        assert_eq!(key, "sk-test-123");
    }

    #[test]
    fn fails_when_neither_env_nor_config_api_key_is_set() {
        let result =
            OpenAiCompatClient::resolve_api_key(None, Some("THOTH_NONEXISTENT_TEST_ENV_KEY"));

        assert!(result.is_err());
    }

    #[test]
    fn flags_partial_json_completion_with_length_finish_reason_as_truncated() {
        let partial = Some(r#"{"title": "Long Call", "topics": [{"heading": "A""#.to_string());

        let completion = extract_completion(partial, Some("length"), "deepseek-flash", true)
            .expect("should return truncated completion for retry");

        assert!(completion.truncated);
        assert!(completion.content.contains("Long Call"));
    }
}
