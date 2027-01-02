use std::collections::HashMap;
use std::env;
use std::fs;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct CompletionOptions {
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub json_schema: Option<Value>,
    pub stop: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CompletionResult {
    pub content: String,
    pub provider: String,
    pub model: String,
    pub duration_ms: u128,
    pub raw_response: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderProfile {
    pub provider: String,
    pub base_url: String,
    pub api_key_env: Option<String>,
    pub model: String,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub supports_json_schema: bool,
}

fn default_timeout() -> u64 {
    60
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderFile {
    pub active_profile: String,
    pub profiles: HashMap<String, ProviderProfile>,
}

pub struct LlmHttp {
    client: reqwest::Client,
    profile: ProviderProfile,
    provider_name: String,
    model: String,
    api_key: String,
}

impl LlmHttp {
    pub fn from_profile(profile: ProviderProfile) -> Result<Self, String> {
        let timeout = Duration::from_secs(profile.timeout_secs.max(1));
        let provider_name = profile.provider.clone();
        let model = profile.model.clone();

        let api_key = match profile.api_key_env.as_deref() {
            Some(var) if !var.trim().is_empty() => env::var(var).unwrap_or_default(),
            _ => String::new(),
        };

        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| format!("failed to build HTTP client: {e}"))?;

        Ok(Self {
            client,
            profile,
            provider_name,
            model,
            api_key,
        })
    }

    pub fn provider_name(&self) -> &str {
        &self.provider_name
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn set_api_key(&mut self, key: String) {
        self.api_key = key;
    }

    pub async fn complete(
        &self,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
    ) -> Result<CompletionResult, String> {
        let url = format!(
            "{}/chat/completions",
            self.profile.base_url.trim_end_matches('/')
        );

        let model = if opts.model.trim().is_empty() {
            self.profile.model.clone()
        } else {
            opts.model.clone()
        };

        let mut body = json!({
            "model": model,
            "messages": messages,
            "temperature": opts.temperature,
            "max_tokens": opts.max_tokens,
        });

        if !opts.stop.is_empty() {
            body["stop"] = json!(opts.stop);
        }

        if let Some(schema) = &opts.json_schema {
            if self.profile.supports_json_schema {
                body["response_format"] = json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": "output",
                        "schema": schema,
                        "strict": true
                    }
                });
            } else {
                body["response_format"] = json!({ "type": "json_object" });
            }
        }

        let start = Instant::now();
        let max_attempts = 3u32;

        for attempt in 1..=max_attempts {
            let mut req = self.client.post(&url).json(&body);
            if !self.api_key.trim().is_empty() {
                req = req.header("Authorization", format!("Bearer {}", self.api_key));
            }
            for (k, v) in &self.profile.extra_headers {
                req = req.header(k, v);
            }

            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let raw: Value = resp
                            .json()
                            .await
                            .map_err(|e| format!("invalid response json: {e}"))?;

                        let content = raw
                            .pointer("/choices/0/message/content")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();

                        return Ok(CompletionResult {
                            content,
                            provider: self.provider_name.clone(),
                            model: self.model.clone(),
                            duration_ms: start.elapsed().as_millis(),
                            raw_response: raw,
                        });
                    }

                    let code = status.as_u16();
                    let text = resp.text().await.unwrap_or_default();
                    let retryable = matches!(code, 429 | 500 | 502 | 503 | 504);

                    if retryable && attempt < max_attempts {
                        let backoff_ms = 500u64 * (1 << (attempt - 1));
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        continue;
                    }

                    return Err(format!("HTTP {}: {}", code, truncate(&text, 300)));
                }
                Err(err) => {
                    if attempt < max_attempts {
                        let backoff_ms = 500u64 * (1 << (attempt - 1));
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        continue;
                    }
                    return Err(format!("request failed: {err}"));
                }
            }
        }

        Err("unreachable".to_string())
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max])
    }
}

pub fn load_active_profile(path: &str) -> Result<ProviderProfile, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("failed to read provider file {path}: {e}"))?;
    load_profile_from_content(&content, None, path)
}

pub fn load_profile_with_override(
    path: &str,
    profile_override: Option<&str>,
) -> Result<ProviderProfile, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("failed to read provider file {path}: {e}"))?;
    load_profile_from_content(&content, profile_override, path)
}

fn load_profile_from_content(
    content: &str,
    profile_override: Option<&str>,
    path: &str,
) -> Result<ProviderProfile, String> {
    let file: ProviderFile = serde_json::from_str(content)
        .map_err(|e| format!("failed to parse provider file {path}: {e}"))?;

    let profile_name = profile_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env::var("SPIDERWEB_SLM_PROFILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| file.active_profile.clone());

    file.profiles
        .get(&profile_name)
        .cloned()
        .ok_or_else(|| {
            let available: Vec<String> = file.profiles.keys().cloned().collect();
            format!(
                "profile '{}' not found in providers file. Available: {}",
                profile_name,
                available.join(", ")
            )
        })
}

pub fn build_transport_from_config(cfg: &crate::config::AppConfig) -> Result<LlmHttp, String> {
    let profile = load_profile_with_override(&cfg.providers_path, cfg.slm_profile.as_deref())?;
    let mut http = LlmHttp::from_profile(profile)?;

    if http.api_key.trim().is_empty() {
        if let Some(ref key) = cfg.slm_api_key {
            http.set_api_key(key.clone());
        }
    }

    Ok(http)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sample_response(content: &str) -> Value {
        json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": content
                }
            }]
        })
    }

    #[test]
    fn test_load_profile_priority() {
        let content = r#"{
            "active_profile": "local",
            "profiles": {
                "local": {
                    "provider": "local-provider",
                    "base_url": "http://localhost:8080/v1",
                    "api_key_env": null,
                    "model": "local-model",
                    "extra_headers": {},
                    "timeout_secs": 60,
                    "supports_json_schema": true
                },
                "remote": {
                    "provider": "remote-provider",
                    "base_url": "https://api.example.com/v1",
                    "api_key_env": "API_KEY",
                    "model": "remote-model",
                    "extra_headers": {},
                    "timeout_secs": 60,
                    "supports_json_schema": false
                }
            }
        }"#;

        let p = load_profile_from_content(content, None, "test.json").unwrap();
        assert_eq!(p.provider, "local-provider");

        let p = load_profile_from_content(content, Some("remote"), "test.json").unwrap();
        assert_eq!(p.provider, "remote-provider");
    }

    #[tokio::test]
    async fn test_complete_success_with_bearer() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("Authorization", "Bearer test-key"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_response("{\"ok\":true}")),
            )
            .mount(&server)
            .await;

        env::set_var("TEST_KEY_AI2", "test-key");

        let profile = ProviderProfile {
            provider: "test".into(),
            base_url: server.uri(),
            api_key_env: Some("TEST_KEY_AI2".into()),
            model: "test-model".into(),
            extra_headers: HashMap::new(),
            timeout_secs: 10,
            supports_json_schema: false,
        };

        let http = LlmHttp::from_profile(profile).unwrap();
        let res = http
            .complete(
                vec![
                    ChatMessage { role: "system".into(), content: "sys".into() },
                    ChatMessage { role: "user".into(), content: "ping".into() },
                ],
                CompletionOptions {
                    model: String::new(),
                    temperature: 0.0,
                    max_tokens: 16,
                    json_schema: None,
                    stop: vec![],
                },
            )
            .await
            .unwrap();

        assert_eq!(res.content, "{\"ok\":true}");
        assert_eq!(res.provider, "test");

        env::remove_var("TEST_KEY_AI2");
    }

    #[tokio::test]
    async fn test_complete_json_object_when_schema_unsupported() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sample_response("{}")))
            .mount(&server)
            .await;

        let profile = ProviderProfile {
            provider: "test".into(),
            base_url: server.uri(),
            api_key_env: None,
            model: "test-model".into(),
            extra_headers: HashMap::new(),
            timeout_secs: 10,
            supports_json_schema: false,
        };

        let http = LlmHttp::from_profile(profile).unwrap();
        let res = http
            .complete(
                vec![ChatMessage { role: "user".into(), content: "ping".into() }],
                CompletionOptions {
                    model: String::new(),
                    temperature: 0.0,
                    max_tokens: 16,
                    json_schema: Some(json!({"type":"object"})),
                    stop: vec![],
                },
            )
            .await
            .unwrap();

        assert_eq!(res.content, "{}");
    }

    #[tokio::test]
    async fn test_http_401_returns_error() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
            .mount(&server)
            .await;

        let profile = ProviderProfile {
            provider: "test".into(),
            base_url: server.uri(),
            api_key_env: None,
            model: "test-model".into(),
            extra_headers: HashMap::new(),
            timeout_secs: 10,
            supports_json_schema: false,
        };

        let http = LlmHttp::from_profile(profile).unwrap();
        let res = http
            .complete(
                vec![ChatMessage { role: "user".into(), content: "ping".into() }],
                CompletionOptions {
                    model: String::new(),
                    temperature: 0.0,
                    max_tokens: 16,
                    json_schema: None,
                    stop: vec![],
                },
            )
            .await;

        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.contains("401"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn test_complete_with_authorization() {
        // Setup mock server
        let server = MockServer::start().await;

        // Set env var for API key BEFORE creating profile
        env::set_var("TEST_API_KEY", "test-api-key");

        // Create profile
        let profile = ProviderProfile {
            provider: "test-provider".to_string(),
            base_url: server.uri(),
            api_key_env: Some("TEST_API_KEY".to_string()),
            model: "test-model".to_string(),
            extra_headers: HashMap::new(),
            timeout_secs: 60,
            supports_json_schema: false,
        };

        // Mock response
        let response = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "{\"ok\":true}"
                }
            }]
        });
        let template = ResponseTemplate::new(200).set_body_json(&response);

        // Register mock
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(template)
            .mount(&server)
            .await;

        // Create LlmHttp and call complete
        let llm = LlmHttp::from_profile(profile).unwrap();
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: "test".to_string(),
        }];
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 16,
            json_schema: None,
            stop: vec![],
        };

        let result = llm.complete(messages, opts).await.unwrap();

        assert_eq!(result.content, "{\"ok\":true}");
        assert_eq!(result.provider, "test-provider");
        assert_eq!(result.model, "test-model");

        // Clean up
        env::remove_var("TEST_API_KEY");
    }

    #[tokio::test]
    async fn test_complete_with_json_schema_supported() {
        let server = MockServer::start().await;

        let response = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "{\"ok\":true}"
                }
            }]
        });
        let template = ResponseTemplate::new(200).set_body_json(&response);

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(template)
            .mount(&server)
            .await;

        let profile = ProviderProfile {
            provider: "test".to_string(),
            base_url: server.uri(),
            api_key_env: None,
            model: "test-model".to_string(),
            extra_headers: HashMap::new(),
            timeout_secs: 60,
            supports_json_schema: true,
        };

        let llm = LlmHttp::from_profile(profile).unwrap();
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: "ping".to_string(),
        }];

        let json_schema = json!({"type": "object"});
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 16,
            json_schema: Some(json_schema),
            stop: vec![],
        };

        let result = llm.complete(messages, opts).await.unwrap();
        assert_eq!(result.content, "{\"ok\":true}");
    }

    #[tokio::test]
    async fn test_complete_retry_on_500() {
        let server = MockServer::start().await;

        // Use a mock that will respond with 500
        let error_template = ResponseTemplate::new(500).set_body_json(&json!({"error": {"message": "Internal server error"}}));

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(error_template.clone())
            .expect(3) // Expect 3 attempts (initial + 2 retries)
            .mount(&server)
            .await;

        let profile = ProviderProfile {
            provider: "test".to_string(),
            base_url: server.uri(),
            api_key_env: None,
            model: "test-model".to_string(),
            extra_headers: HashMap::new(),
            timeout_secs: 60,
            supports_json_schema: false,
        };

        let llm = LlmHttp::from_profile(profile).unwrap();
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: "ping".to_string(),
        }];
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 16,
            json_schema: None,
            stop: vec![],
        };

        let result = llm.complete(messages, opts).await;

        // After 3 retries (all 500), should return error
        assert!(result.is_err(), "Expected error after 500 retries");
        let err = result.unwrap_err();
        assert!(err.contains("Internal server error") || err.contains("unknown error"), "Error message: {}", err);
    }

    #[tokio::test]
    async fn test_complete_401_no_retry() {
        let server = MockServer::start().await;

        let error_response = json!({"error": {"message": "Unauthorized"}});
        let template = ResponseTemplate::new(401).set_body_json(&error_response);

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(template)
            .expect(1)
            .mount(&server)
            .await;

        // Set env var for wrong API key BEFORE creating profile
        env::set_var("TEST_API_KEY", "wrong-key");
        let profile = ProviderProfile {
            provider: "test".to_string(),
            base_url: server.uri(),
            api_key_env: Some("TEST_API_KEY".to_string()),
            model: "test-model".to_string(),
            extra_headers: HashMap::new(),
            timeout_secs: 60,
            supports_json_schema: false,
        };

        let llm = LlmHttp::from_profile(profile).unwrap();

        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: "ping".to_string(),
        }];
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 16,
            json_schema: None,
            stop: vec![],
        };

        let result = llm.complete(messages, opts).await;

        // Cleanup env var at the end
        let err = result.expect_err("Should have failed with 401");

        // The 401 error from server should contain "HTTP 401"
        assert!(err.contains("HTTP 401"), "Error should contain HTTP 401: {}", err);

        env::remove_var("TEST_API_KEY");
    }
}