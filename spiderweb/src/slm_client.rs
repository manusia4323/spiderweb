use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{self, FallbackData};
use crate::llm_http::{self, CompletionOptions, LlmHttp, ProviderProfile};

pub struct SlmClient {
    client: reqwest::Client,
    base_url: String,
    timeout_secs: u64,
    fallback: FallbackData,
    vocab_path: String,
    slm_model: String,
    slm_local_fallback_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryExpansion {
    pub primary_keywords: Vec<String>,
    pub contextual_queries: Vec<String>,
    pub negative_keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewsGraphExtract {
    pub entities: Vec<Entity>,
    pub affiliations: Vec<Affiliation>,
    pub sectors: Vec<String>,
    pub stance: String,
    pub scores: Scores,
    pub keyword_evidence: KeywordEvidence,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entity {
    pub display: String,
    pub canonical_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Affiliation {
    pub from: String,
    pub to: String,
    pub relation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scores {
    #[serde(alias = "kontribusi_pct")]
    pub contribution_pct: i32,
    #[serde(alias = "konflik_pct")]
    pub conflict_pct: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeywordEvidence {
    #[serde(alias = "kontribusi_keywords")]
    pub contribution_keywords: Vec<KeywordScore>,
    #[serde(alias = "konflik_keywords")]
    pub conflict_keywords: Vec<KeywordScore>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeywordScore {
    pub term: String,
    pub score: i32,
}

#[derive(Debug, Deserialize)]
struct CompletionResponse {
    content: String,
}

#[derive(Debug, Clone)]
pub struct SlmTrace {
    pub prompt: String,
    pub raw_text: String,
    pub duration_ms: u128,
    pub source: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VocabEntry {
    pub trigger: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub primary: Vec<String>,
    #[serde(default)]
    pub contextual: Vec<String>,
    #[serde(default)]
    pub negative: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExpansionVocab {
    pub entries: std::collections::HashMap<String, VocabEntry>,
}

impl SlmClient {
    pub fn new(base_url: &str, timeout_secs: u64, fallback_path: &str, vocab_path: &str, slm_model: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to build SLM HTTP client");

        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            timeout_secs,
            fallback: config::load_fallback_data(fallback_path),
            vocab_path: vocab_path.to_string(),
            slm_model: slm_model.to_string(),
            slm_local_fallback_url: "http://127.0.0.1:8080/v1".to_string(),
        }
    }

    pub async fn check_health(&self) -> bool {
        self.client.get(format!("{}/health", self.base_url))
            .timeout(Duration::from_secs(2)).send().await
            .map(|response| response.status().is_success()).unwrap_or(false)
    }

    pub async fn query_expansion(&self, query: &str) -> Result<QueryExpansion, String> {
        let prompt = build_query_expansion_prompt(query);
        let raw = self
            .complete_with_prompt(&prompt, query_expansion_schema(), 256)
            .await?;
        let parsed: QueryExpansion = parse_content(&raw)?;
        validate_query_expansion(parsed)
    }

    pub async fn news_graph_extract(
        &self,
        title: &str,
        snippet: &str,
    ) -> Result<NewsGraphExtract, String> {
        let prompt = build_news_graph_extract_prompt(title, snippet);
        let raw = self
            .complete_with_prompt(&prompt, news_graph_extract_schema(), 768)
            .await?;
        let parsed: NewsGraphExtract = parse_content(&raw)?;
        validate_news_graph(parsed)
    }

    pub async fn query_expansion_traced(&self, query: &str) -> (QueryExpansion, SlmTrace) {
        self.resolve_query_expansion(query).await
    }

    pub async fn resolve_query_expansion(&self, query: &str) -> (QueryExpansion, SlmTrace) {
        let prompt = build_query_expansion_prompt(query);
        let start = Instant::now();

        // 1. Try External (active profile via config)
        match self.try_external_query_expansion(&prompt).await {
            Ok(result) => {
                let duration_ms = start.elapsed().as_millis();
                return (result, SlmTrace {
                    prompt,
                    raw_text: String::new(),
                    duration_ms,
                    source: "external".to_string(),
                    error: None,
                });
            }
            Err(err) => {
                tracing::warn!("External query_expansion failed: {}, trying local", err);
            }
        }

        // 2. Try Local fallback
        match self.try_local_query_expansion(&prompt).await {
            Ok(result) => {
                let duration_ms = start.elapsed().as_millis();
                return (result, SlmTrace {
                    prompt,
                    raw_text: String::new(),
                    duration_ms,
                    source: "local".to_string(),
                    error: None,
                });
            }
            Err(err) => {
                tracing::warn!("Local query_expansion failed: {}, trying vocab_db", err);
            }
        }

        // 3. Try Vocab DB
        match self.try_vocab_query_expansion(query).await {
            Ok(result) => {
                let duration_ms = start.elapsed().as_millis();
                return (result, SlmTrace {
                    prompt,
                    raw_text: String::new(),
                    duration_ms,
                    source: "vocab_db".to_string(),
                    error: None,
                });
            }
            Err(err) => {
                tracing::warn!("Vocab DB query_expansion failed: {}, trying fallback", err);
            }
        }

        // 4. Fallback
        let result = fallback_query_expansion(query);
        let duration_ms = start.elapsed().as_millis();
        (result, SlmTrace {
            prompt,
            raw_text: String::new(),
            duration_ms,
            source: "fallback".to_string(),
            error: Some("all cascade layers failed".to_string()),
        })
    }

    pub async fn news_graph_extract_traced(
        &self,
        title: &str,
        snippet: &str,
    ) -> (NewsGraphExtract, SlmTrace) {
        self.resolve_news_graph_extract(title, snippet).await
    }

    pub async fn resolve_news_graph_extract(&self, title: &str, snippet: &str) -> (NewsGraphExtract, SlmTrace) {
        let prompt = build_news_graph_extract_prompt(title, snippet);
        let start = Instant::now();

        // 1. Try External (active profile via config)
        match self.try_external_news_graph(&prompt, title, snippet).await {
            Ok(result) => {
                let duration_ms = start.elapsed().as_millis();
                return (result, SlmTrace {
                    prompt,
                    raw_text: String::new(),
                    duration_ms,
                    source: "external".to_string(),
                    error: None,
                });
            }
            Err(err) => {
                tracing::warn!("External news_graph_extract failed: {}, trying local", err);
            }
        }

        // 2. Try Local fallback
        match self.try_local_news_graph(&prompt, title, snippet).await {
            Ok(result) => {
                let duration_ms = start.elapsed().as_millis();
                return (result, SlmTrace {
                    prompt,
                    raw_text: String::new(),
                    duration_ms,
                    source: "local".to_string(),
                    error: None,
                });
            }
            Err(err) => {
                tracing::warn!("Local news_graph_extract failed: {}, trying fallback", err);
            }
        }

        // 3. Fallback (no vocab_db for news_graph_extract)
        let result = fallback_news_graph_extract_with_data(title, snippet, &self.fallback);
        let duration_ms = start.elapsed().as_millis();
        (result, SlmTrace {
            prompt,
            raw_text: String::new(),
            duration_ms,
            source: "fallback".to_string(),
            error: Some("all cascade layers failed".to_string()),
        })
    }

    pub async fn query_expansion_or_fallback(&self, query: &str) -> (QueryExpansion, bool) {
        let (exp, trace) = self.query_expansion_traced(query).await;
        (exp, trace.source != "external")
    }

    pub async fn news_graph_extract_or_fallback(
        &self,
        title: &str,
        snippet: &str,
    ) -> (NewsGraphExtract, bool) {
        let (extract, trace) = self.news_graph_extract_traced(title, snippet).await;
        (extract, trace.source != "external")
    }

    async fn complete_with_prompt(
        &self,
        prompt: &str,
        schema: Value,
        max_tokens: u32,
    ) -> Result<String, String> {
        let body = json!({
            "prompt": prompt,
            "json_schema": schema,
            "temperature": 0.0,
            "max_tokens": max_tokens,
            "stop": ["\n\n", "```"],
            "repeat_penalty": 1.1,
        });

        let response = self
            .client
            .post(format!("{}/completion", self.base_url))
            .timeout(Duration::from_secs(self.timeout_secs))
            .json(&body)
            .send()
            .await
            .map_err(|error| format!("request failed: {error}"))?
            .error_for_status()
            .map_err(|error| format!("SLM returned HTTP error: {error}"))?;
        response.json::<CompletionResponse>().await.map(|value| value.content)
            .map_err(|error| format!("invalid SLM response: {error}"))
    }
}

// ─── Cascade Helper Functions ───

impl SlmClient {
    async fn try_external_query_expansion(&self, prompt: &str) -> Result<QueryExpansion, String> {
        let http = llm_http::build_transport_from_config(&self.build_config())
            .map_err(|e| format!("failed to build external transport: {}", e))?;
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 256,
            json_schema: Some(query_expansion_schema()),
            stop: vec!["\n\n".to_string(), "```".to_string()],
        };
        let raw = http.complete(
            vec![llm_http::ChatMessage { role: "user".to_string(), content: prompt.to_string() }],
            opts,
        ).await.map_err(|e| format!("external request failed: {}", e))?;
        parse_content::<QueryExpansion>(&raw.raw_response.to_string())
            .and_then(validate_query_expansion)
    }

    async fn try_local_query_expansion(&self, prompt: &str) -> Result<QueryExpansion, String> {
        let profile = ProviderProfile {
            provider: "local".to_string(),
            base_url: self.slm_local_fallback_url.clone(),
            api_key_env: None,
            model: self.slm_model.clone(),
            extra_headers: std::collections::HashMap::new(),
            timeout_secs: self.timeout_secs,
            supports_json_schema: true,
        };
        let http = LlmHttp::from_profile(profile)
            .map_err(|e| format!("failed to build local transport: {}", e))?;
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 256,
            json_schema: Some(query_expansion_schema()),
            stop: vec!["\n\n".to_string(), "```".to_string()],
        };
        let raw = http.complete(
            vec![llm_http::ChatMessage { role: "user".to_string(), content: prompt.to_string() }],
            opts,
        ).await.map_err(|e| format!("local request failed: {}", e))?;
        parse_content::<QueryExpansion>(&raw.raw_response.to_string())
            .and_then(validate_query_expansion)
    }

    async fn try_vocab_query_expansion(&self, query: &str) -> Result<QueryExpansion, String> {
        let content = std::fs::read_to_string(&self.vocab_path)
            .map_err(|e| format!("failed to read vocab file: {}", e))?;
        let vocab: ExpansionVocab = serde_json::from_str(&content)
            .map_err(|e| format!("failed to parse vocab JSON: {}", e))?;

        let query_lower = query.to_lowercase();
        let query_tokens: Vec<&str> = query_lower.split_whitespace().collect();

        let mut primary: Vec<String> = Vec::new();
        let mut contextual: Vec<String> = Vec::new();
        let mut negative: Vec<String> = Vec::new();

        for entry in vocab.entries.values() {
            let trigger_lower = entry.trigger.to_lowercase();
            let aliases_lower: Vec<String> = entry.aliases.iter().map(|a| a.to_lowercase()).collect();

            let mut matched = false;
            if query_tokens.iter().any(|t| t == &trigger_lower) {
                matched = true;
            } else if query_tokens.iter().any(|t| aliases_lower.iter().any(|a| t == a)) {
                matched = true;
            } else if query_tokens.iter().any(|t| t.contains(&trigger_lower) || aliases_lower.iter().any(|a| t.contains(a))) {
                matched = true;
            }

            if matched {
                primary.extend(entry.primary.clone());
                contextual.extend(entry.contextual.clone());
                negative.extend(entry.negative.clone());
            }
        }

        let exp = QueryExpansion { primary_keywords: primary, contextual_queries: contextual, negative_keywords: negative };
        validate_query_expansion(exp).map_err(|e| e.into())
    }

    async fn try_external_news_graph(&self, prompt: &str, _title: &str, _snippet: &str) -> Result<NewsGraphExtract, String> {
        let http = llm_http::build_transport_from_config(&self.build_config())
            .map_err(|e| format!("failed to build external transport: {}", e))?;
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 768,
            json_schema: Some(news_graph_extract_schema()),
            stop: vec!["\n\n".to_string(), "```".to_string()],
        };
        let raw = http.complete(
            vec![llm_http::ChatMessage { role: "user".to_string(), content: prompt.to_string() }],
            opts,
        ).await.map_err(|e| format!("external request failed: {}", e))?;
        parse_content::<NewsGraphExtract>(&raw.raw_response.to_string())
            .and_then(validate_news_graph)
    }

    async fn try_local_news_graph(&self, prompt: &str, _title: &str, _snippet: &str) -> Result<NewsGraphExtract, String> {
        let profile = ProviderProfile {
            provider: "local".to_string(),
            base_url: self.slm_local_fallback_url.clone(),
            api_key_env: None,
            model: self.slm_model.clone(),
            extra_headers: std::collections::HashMap::new(),
            timeout_secs: self.timeout_secs,
            supports_json_schema: true,
        };
        let http = LlmHttp::from_profile(profile)
            .map_err(|e| format!("failed to build local transport: {}", e))?;
        let opts = CompletionOptions {
            model: String::new(),
            temperature: 0.0,
            max_tokens: 768,
            json_schema: Some(news_graph_extract_schema()),
            stop: vec!["\n\n".to_string(), "```".to_string()],
        };
        let raw = http.complete(
            vec![llm_http::ChatMessage { role: "user".to_string(), content: prompt.to_string() }],
            opts,
        ).await.map_err(|e| format!("local request failed: {}", e))?;
        parse_content::<NewsGraphExtract>(&raw.raw_response.to_string())
            .and_then(validate_news_graph)
    }

    fn build_config(&self) -> crate::config::AppConfig {
        crate::config::AppConfig {
            providers_path: "data/providers.json".to_string(),
            slm_profile: None,
            slm_api_key: None,
            slm_local_fallback_url: self.slm_local_fallback_url.clone(),
            auto_approve: false,
            always_ask: true,
            vocab_path: self.vocab_path.clone(),
            slm_model: self.slm_model.clone(),
            // Fill other required fields with defaults
            bind_addr: "0.0.0.0:3000".to_string(),
            sqlite_path: "data/spiderweb.db".to_string(),
            replay_buffer_path: "data/replay_buffer.jsonl".to_string(),
            errors_log_path: "data/logs/errors.log".to_string(),
            source_dir: "data/source".to_string(),
            result_dir: "data/result".to_string(),
            fallback_lexicon_path: "data/fallback_lexicon.json".to_string(),
            slm_base_url: self.base_url.clone(),
            slm_max_concurrency: 3,
            slm_timeout_secs: self.timeout_secs,
            crawl_timeout_secs: 5,
            max_articles_per_query: 35,
            simhash_max_hamming: 9,
            jaro_winkler_threshold: 0.88,
            temporal_decay_lambda: 0.15,
            temporal_max_days: 14.0,
            default_edge_threshold: 0.55,
            top_k_edges_per_node: 3,
            ttl_cache_secs: 1800,
        }
    }
}

// ─── Fallback ───
pub fn fallback_query_expansion(query: &str) -> QueryExpansion {
    QueryExpansion { primary_keywords: vec![query.to_string()], contextual_queries: vec![], negative_keywords: vec![] }
}

pub fn fallback_news_graph_extract(title: &str, snippet: &str) -> NewsGraphExtract {
    let data = config::builtin_fallback_data();
    fallback_news_graph_extract_with_data(title, snippet, &data)
}

pub fn fallback_news_graph_extract_with_data(
    title: &str,
    snippet: &str,
    data: &FallbackData,
) -> NewsGraphExtract {
    let text = format!("{} {}", title, snippet).to_lowercase();

    let mut sectors = Vec::new();
    for (code, keywords) in &data.sectors {
        if keywords.iter().any(|keyword| text.contains(keyword)) {
            sectors.push(code.clone());
        }
    }

    let mut kontribusi_keywords = Vec::new();
    let mut konflik_keywords = Vec::new();
    for entry in &data.lexicon {
        if text.contains(&entry.term) {
            let keyword = KeywordScore {
                term: entry.term.clone(),
                score: entry.score as i32,
            };
            if entry.polarity == "KONTRIBUSI" {
                kontribusi_keywords.push(keyword);
            } else {
                konflik_keywords.push(keyword);
            }
        }
    }

    let kontribusi_score: i32 = kontribusi_keywords.iter().map(|k| k.score).sum();
    let konflik_score: i32 = konflik_keywords.iter().map(|k| k.score).sum();
    let total = kontribusi_score + konflik_score;
    let (kontribusi_pct, konflik_pct) = if total > 0 {
        let kp = ((kontribusi_score as f64 / total as f64) * 100.0).round() as i32;
        (kp, 100 - kp)
    } else {
        (50, 50)
    };

    let stance = if kontribusi_pct > 55 {
        "KONTRIBUSI"
    } else if konflik_pct > 55 {
        "KONFLIK"
    } else {
        "NETRAL"
    }
    .to_string();

    NewsGraphExtract {
        entities: vec![],
        affiliations: vec![],
        sectors,
        stance,
        scores: Scores {
            contribution_pct: kontribusi_pct,
            conflict_pct: konflik_pct,
        },
        keyword_evidence: KeywordEvidence {
            contribution_keywords: kontribusi_keywords,
            conflict_keywords: konflik_keywords,
        },
    }
}

// ─── Validasi ───
fn validate_query_expansion(mut exp: QueryExpansion) -> Result<QueryExpansion, String> {
    let clean = |v: Vec<String>| -> Vec<String> {
        let mut out: Vec<String> = v
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        out.sort();
        out.dedup();
        out.truncate(10);
        out
    };

    exp.primary_keywords = clean(exp.primary_keywords);
    exp.contextual_queries = clean(exp.contextual_queries);
    exp.negative_keywords = clean(exp.negative_keywords);

    let primary_lower: HashSet<String> = exp
        .primary_keywords
        .iter()
        .map(|s| s.to_lowercase())
        .collect();
    exp.negative_keywords
        .retain(|k| !primary_lower.contains(&k.to_lowercase()));

    if exp.primary_keywords.is_empty() {
        return Err("primary_keywords empty after validation".into());
    }
    Ok(exp)
}

fn validate_news_graph(mut g: NewsGraphExtract) -> Result<NewsGraphExtract, String> {
    let valid_sectors = ["E", "P", "L", "T"];
    g.sectors.retain(|s| valid_sectors.contains(&s.as_str()));
    g.sectors.sort();
    g.sectors.dedup();

    let k = g.scores.contribution_pct.max(0);
    let c = g.scores.conflict_pct.max(0);
    let total = k + c;
    if total <= 0 {
        g.scores.contribution_pct = 50;
        g.scores.conflict_pct = 50;
    } else if total != 100 {
        let kp = ((k as f64 / total as f64) * 100.0).round() as i32;
        g.scores.contribution_pct = kp;
        g.scores.conflict_pct = 100 - kp;
    }

    g.stance = if g.scores.contribution_pct > 55 {
        "KONTRIBUSI".to_string()
    } else if g.scores.conflict_pct > 55 {
        "KONFLIK".to_string()
    } else {
        "NETRAL".to_string()
    };

    for kw in g.keyword_evidence.contribution_keywords.iter_mut() {
        kw.score = kw.score.clamp(1, 100);
    }
    for kw in g.keyword_evidence.conflict_keywords.iter_mut() {
        kw.score = kw.score.clamp(1, 100);
    }

    g.entities
        .retain(|e| !e.display.trim().is_empty() && !e.canonical_id.trim().is_empty());

    let valid_rel = ["PEMILIK", "TERAFILIASI", "ANAK_USAHA", "TERLIBAT_DALAM", "MITRA"];
    g.affiliations.retain(|a| {
        valid_rel.contains(&a.relation.as_str())
            && !a.from.trim().is_empty()
            && !a.to.trim().is_empty()
    });

    Ok(g)
}

fn parse_content<T: for<'de> Deserialize<'de>>(content: &str) -> Result<T, String> {
    if let Ok(value) = serde_json::from_str(content) { return Ok(value); }
    let start = content.find('{').ok_or_else(|| "SLM response has no JSON object".to_string())?;
    let end = content.rfind('}').ok_or_else(|| "SLM response has no complete JSON object".to_string())?;
    if start > end { return Err("SLM response has malformed JSON bounds".to_string()); }
    serde_json::from_str(&content[start..=end]).map_err(|error| format!("invalid SLM JSON: {error}"))
}

fn build_query_expansion_prompt(query: &str) -> String {
    format!(
        "Kamu adalah mesin query expansion berita. Jawab HANYA JSON valid tanpa penjelasan.\n         Contoh:\n         Query: \"epstein\"\n         JSON: {{\"primary_keywords\":[\"Jeffrey Epstein\",\"Ghislaine Maxwell\"],\"contextual_queries\":[\"epstein court\",\"epstein indictment\"],\"negative_keywords\":[\"Brian Epstein\",\"Epstein-Barr virus\"]}}\n         Sekarang:\n         Query: \"{query}\"\n         JSON:"
    )
}

fn build_news_graph_extract_prompt(title: &str, snippet: &str) -> String {
    format!(
        "Kamu adalah mesin ekstraksi graf berita. Jawab HANYA JSON valid tanpa penjelasan.\n         Judul: {title}\n         Snippet: {snippet}\n         JSON:"
    )
}

fn query_expansion_schema() -> Value {
    json!({ "type": "object", "required": ["primary_keywords", "contextual_queries", "negative_keywords"], "properties": {
        "primary_keywords": { "type": "array", "items": { "type": "string" } },
        "contextual_queries": { "type": "array", "items": { "type": "string" } },
        "negative_keywords": { "type": "array", "items": { "type": "string" } }
    } })
}

fn news_graph_extract_schema() -> Value {
    json!({ "type": "object", "required": ["entities", "affiliations", "sectors", "stance", "scores", "keyword_evidence"], "properties": {
        "entities": { "type": "array", "items": { "type": "object", "required": ["display", "canonical_id"], "properties": { "display": { "type": "string" }, "canonical_id": { "type": "string" } } } },
        "affiliations": { "type": "array", "items": { "type": "object", "required": ["from", "to", "relation"], "properties": { "from": { "type": "string" }, "to": { "type": "string" }, "relation": { "type": "string" } } } },
        "sectors": { "type": "array", "items": { "type": "string", "enum": ["E", "P", "L", "T"] } },
        "stance": { "type": "string", "enum": ["KONTRIBUSI", "KONFLIK", "NETRAL"] },
        "scores": { "type": "object", "required": ["kontribusi_pct", "konflik_pct"], "properties": { "kontribusi_pct": { "type": "integer", "minimum": 0, "maximum": 100 }, "konflik_pct": { "type": "integer", "minimum": 0, "maximum": 100 } } },
        "keyword_evidence": { "type": "object", "required": ["kontribusi_keywords", "konflik_keywords"], "properties": {
            "kontribusi_keywords": { "type": "array", "items": { "type": "object", "required": ["term", "score"], "properties": { "term": { "type": "string" }, "score": { "type": "integer", "minimum": 1, "maximum": 100 } } } },
            "konflik_keywords": { "type": "array", "items": { "type": "object", "required": ["term", "score"], "properties": { "term": { "type": "string" }, "score": { "type": "integer", "minimum": 1, "maximum": 100 } } } }
        } }
    } })
}