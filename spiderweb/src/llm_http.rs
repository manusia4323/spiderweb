use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;
use std::{env, fs};

/// Chat message untuk OpenAI-compatible API
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// Opsi untuk request completion
#[derive(Debug, Clone)]
pub struct CompletionOptions {
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub json_schema: Option<Value>,
    pub stop: Vec<String>,
}

/// Hasil response completion
#[derive(Debug, Clone)]
pub struct CompletionResult {
    pub content: String,
    pub provider: String,
    pub model: String,
    pub duration_ms: u128,
    pub raw_response: Value,
}

/// Profile konfigurasi provider
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderProfile {
    pub provider: String,
    pub base_url: String,
    pub api_key_env: Option<String>,
    pub model: String,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub supports_json_schema: bool,
}

fn default_timeout_secs() -> u64 {
    60
}

/// Struktur file provider konfigurasi
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderFile {
    #[serde(default)]
    pub active_profile: String,
    pub profiles: HashMap<String, ProviderProfile>,
}

/// Klien HTTP untuk LLM provider
pub struct LlmHttp {
    client: reqwest::Client,
    profile: ProviderProfile,
    provider_name: String,
    model: String,
}

impl LlmHttp {
    /// Buat LlmHttp dari profile
    pub fn from_profile(profile: ProviderProfile) -> Result<Self, String> {
        let timeout = std::time::Duration::from_secs(profile.timeout_secs.max(1));
        let provider_name = profile.provider.clone();
        let model = profile.model.clone();

        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| format!("failed to build HTTP client: {}", e))?;

        Ok(Self {
            client,
            profile,
            provider_name,
            model,
        })
    }

    /// Dapatkan nama provider
    pub fn provider_name(&self) -> &str {
        &self.provider_name
    }

    /// Dapatkan model yang digunakan
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Kirim request completion ke provider
    pub async fn complete(
        &self,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
    ) -> Result<CompletionResult, String> {
        let base_url = self
            .profile
            .base_url
            .trim_end_matches('/')
            .to_string();
        let url = format!("{}/chat/completions", base_url);

        // Dapatkan API key jika ada
        let api_key = if let Some(ref env_var) = self.profile.api_key_env {
            if !env_var.is_empty() {
                env::var(env_var).map_err(|_| {
                    format!(
                        "environment variable {} not set",
                        env_var
                    )
                })?
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        // Bangun body request
        let model = if opts.model.is_empty() {
            self.profile.model.clone()
        } else {
            opts.model.clone()
        };

        let mut body: Value = json!({
            "model": model,
            "messages": serde_json::to_value(&messages).map_err(|e| {
                format!("failed to serialize messages: {}", e)
            })?,
            "temperature": opts.temperature,
            "max_tokens": opts.max_tokens,
        });

        // Tambahkan stop tokens jika ada
        if !opts.stop.is_empty() {
            body["stop"] = json!(opts.stop);
        }

        // Tambahkan response_format jika json_schema ada
        if let Some(ref schema) = opts.json_schema {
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
                body["response_format"] = json!({
                    "type": "json_object"
                });
            }
        }

        // Bangun request dengan retry
        let mut last_error = None;
        let retry_delays = [500, 1000, 2000];

        for attempt in 0..=2 {
            let start = Instant::now();

            let mut request = self.client.post(&url).json(&body);

            // Tambahkan header authorization jika ada API key
            if !api_key.is_empty() {
                request = request.header("Authorization", format!("Bearer {}", api_key));
            }

            // Tambahkan extra headers
            for (key, value) in &self.profile.extra_headers {
                request = request.header(key, value);
            }

            let response = match request.send().await {
                Ok(resp) => resp,
                Err(e) => {
                    last_error = Some(format!("network error: {}", e));
                    if attempt < 2 {
                        let delay_ms = retry_delays[attempt];
                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms))
                            .await;
                        continue;
                    }
                    break;
                }
            };

            let status = response.status();
            let raw_response: Value = match response.json().await {
                Ok(v) => v,
                Err(e) => {
                    last_error = Some(format!("failed to parse response JSON: {}", e));
                    if attempt < 2 {
                        let delay_ms = retry_delays[attempt];
                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms))
                            .await;
                        continue;
                    }
                    break;
                }
            };

            // Cek status HTTP
            let is_error_status = (status.as_u16() == 429)
                || (400..=599).contains(&status.as_u16());

            if is_error_status && (status.as_u16() == 500 ||
                status.as_u16() == 502 ||
                status.as_u16() == 503 ||
                status.as_u16() == 504 ||
                status.as_u16() == 429)
            {
                // Retry untuk status tertentu
                if attempt < 2 {
                    let delay_ms = retry_delays[attempt];
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                    continue;
                }
            }

            // Untuk error non-retryable (401, 403, dll) langsung return error
            if is_error_status && !(status.as_u16() == 500 ||
                status.as_u16() == 502 ||
                status.as_u16() == 503 ||
                status.as_u16() == 504 ||
                status.as_u16() == 429)
            {
                let body_str = raw_response
                    .to_string();
                let truncated: String = if body_str.len() > 300 {
                    format!("{}...", &body_str[..300])
                } else {
                    body_str
                };
                last_error = Some(format!(
                    "HTTP {}: {}",
                    status.as_u16(),
                    truncated
                ));
                break;
            }

            // Parse content dari response
            let content = raw_response
                .pointer("/choices/0/message/content")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();

            let duration_ms = start.elapsed().as_millis();

            return Ok(CompletionResult {
                content,
                provider: self.provider_name.clone(),
                model: self.model.clone(),
                duration_ms,
                raw_response,
            });
        }

        // Jika sampai di sini, semua retry gagal
        if let Some(err) = last_error {
            Err(err)
        } else {
            Err("unknown error during completion".to_string())
        }
    }
}

/// Load profile aktif dari file konfigurasi
pub fn load_active_profile(path: &str) -> Result<ProviderProfile, String> {
    let content = fs::read_to_string(path).map_err(|e| {
        format!("failed to read provider file {}: {}", path, e)
    })?;

    let provider_file: ProviderFile = serde_json::from_str(&content).map_err(|e| {
        format!("failed to parse provider file {}: {}", path, e)
    })?;

    // Cek environment variable untuk profile yang aktif
    let active_profile = env::var("SPIDERWEB_SLM_PROFILE")
        .unwrap_or_else(|_| provider_file.active_profile);

    provider_file
        .profiles
        .get(&active_profile)
        .cloned()
        .ok_or_else(|| {
            let available: Vec<String> = provider_file.profiles.keys().cloned().collect();
            format!(
                "profile '{}' not found in providers file. Available: {}",
                active_profile,
                available.join(", ")
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path, header};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn test_complete_success_with_authorization() {
        // Setup mock server
        let server = MockServer::start().await;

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
            .match_header("Authorization", "Bearer test-api-key")
            .match_header("Content-Type", "application/json")
            .respond_with(template)
            .expect(1)
            .mount(&server)
            .await;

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

        // Set env var for API key
        env::set_var("TEST_API_KEY", "test-api-key");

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
            .expect(1)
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
    async fn test_complete_with_json_schema_not_supported() {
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
            .expect(1)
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

        // First response: 500
        let error_response = json!({"error": {"message": "Internal server error"}});
        let error_template = ResponseTemplate::new(500).set_body_json(&error_response);

        // Second/third response: 200
        let response = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "{\"ok\":true}"
                }
            }]
        });
        let success_template = ResponseTemplate::new(200).set_body_json(&response);

        // Register mocks - two 500s then success
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(error_template.clone())
            .expect(2)
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(success_template.clone())
            .expect(1)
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

        let result = llm.complete(messages, opts).await.unwrap();
        assert_eq!(result.content, "{\"ok\":true}");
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

        let profile = ProviderProfile {
            provider: "test".to_string(),
            base_url: server.uri(),
            api_key_env: Some("TEST_API_KEY".to_string()),
            model: "test-model".to_string(),
            extra_headers: HashMap::new(),
            timeout_secs: 60,
            supports_json_schema: false,
        };

        // Wrong API key - will cause 401
        env::set_var("TEST_API_KEY", "wrong-key");
        let llm = LlmHttp::from_profile(profile).unwrap();
        env::remove_var("TEST_API_KEY");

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

        // Should get error with status 401
        let err = result.expect_err("Should have failed with 401");
        assert!(err.contains("HTTP 401"), "Error should contain HTTP 401: {}", err);

        env::remove_var("TEST_API_KEY");
    }
}