use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config;

pub struct SlmClient {
    client: reqwest::Client,
    base_url: String,
    timeout_secs: u64,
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
    pub kontribusi_pct: i32,
    pub konflik_pct: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeywordEvidence {
    pub kontribusi_keywords: Vec<KeywordScore>,
    pub konflik_keywords: Vec<KeywordScore>,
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
    pub used_fallback: bool,
    pub error: Option<String>,
}

impl SlmClient {
    pub fn new(base_url: &str, timeout_secs: u64) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to build SLM HTTP client");

        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            timeout_secs,
        }
    }

    pub async fn check_health(&self) -> bool {
        self.client
            .get(format!("{}/health", self.base_url))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map(|response| response.status().is_success())
            .unwrap_or(false)
    }

    /// Fungsi lama: tetap mengembalikan hasil atau Err.
    pub async fn query_expansion(&self, query: &str) -> Result<QueryExpansion, String> {
        let prompt = build_query_expansion_prompt(query);
        let raw = self
            .complete_with_prompt(&prompt, query_expansion_schema(), 256)
            .await?;
        parse_content(&raw)
    }

    /// Fungsi lama: tetap mengembalikan hasil atau Err.
    pub async fn news_graph_extract(
        &self,
        title: &str,
        snippet: &str,
    ) -> Result<NewsGraphExtract, String> {
        let prompt = build_news_graph_extract_prompt(title, snippet);
        let raw = self
            .complete_with_prompt(&prompt, news_graph_extract_schema(), 1024)
            .await?;
        parse_content(&raw)
    }

    /// Versi transparan untuk eksperimen: selalu mengembalikan hasil + jejak.
    pub async fn query_expansion_traced(&self, query: &str) -> (QueryExpansion, SlmTrace) {
        let prompt = build_query_expansion_prompt(query);
        let start = Instant::now();

        match self
            .complete_with_prompt(&prompt, query_expansion_schema(), 256)
            .await
        {
            Ok(raw) => {
                let duration_ms = start.elapsed().as_millis();
                match parse_content::<QueryExpansion>(&raw) {
                    Ok(parsed) => (
                        parsed,
                        SlmTrace {
                            prompt,
                            raw_text: raw,
                            duration_ms,
                            used_fallback: false,
                            error: None,
                        },
                    ),
                    Err(err) => {
                        tracing::warn!("SLM query_expansion parse failed: {}, using fallback", err);
                        (
                            fallback_query_expansion(query),
                            SlmTrace {
                                prompt,
                                raw_text: raw,
                                duration_ms,
                                used_fallback: true,
                                error: Some(err),
                            },
                        )
                    }
                }
            }
            Err(err) => {
                tracing::warn!("SLM query_expansion failed: {}, using fallback", err);
                (
                    fallback_query_expansion(query),
                    SlmTrace {
                        prompt,
                        raw_text: String::new(),
                        duration_ms: start.elapsed().as_millis(),
                        used_fallback: true,
                        error: Some(err),
                    },
                )
            }
        }
    }

    /// Versi transparan untuk ekstraksi artikel.
    pub async fn news_graph_extract_traced(
        &self,
        title: &str,
        snippet: &str,
    ) -> (NewsGraphExtract, SlmTrace) {
        let prompt = build_news_graph_extract_prompt(title, snippet);
        let start = Instant::now();

        match self
            .complete_with_prompt(&prompt, news_graph_extract_schema(), 1024)
            .await
        {
            Ok(raw) => {
                let duration_ms = start.elapsed().as_millis();
                match parse_content::<NewsGraphExtract>(&raw) {
                    Ok(parsed) => (
                        parsed,
                        SlmTrace {
                            prompt,
                            raw_text: raw,
                            duration_ms,
                            used_fallback: false,
                            error: None,
                        },
                    ),
                    Err(err) => {
                        tracing::warn!(
                            "SLM news_graph_extract parse failed: {}, using fallback",
                            err
                        );
                        (
                            fallback_news_graph_extract(title, snippet),
                            SlmTrace {
                                prompt,
                                raw_text: raw,
                                duration_ms,
                                used_fallback: true,
                                error: Some(err),
                            },
                        )
                    }
                }
            }
            Err(err) => {
                tracing::warn!("SLM news_graph_extract failed: {}, using fallback", err);
                (
                    fallback_news_graph_extract(title, snippet),
                    SlmTrace {
                        prompt,
                        raw_text: String::new(),
                        duration_ms: start.elapsed().as_millis(),
                        used_fallback: true,
                        error: Some(err),
                    },
                )
            }
        }
    }

    pub async fn query_expansion_or_fallback(&self, query: &str) -> (QueryExpansion, bool) {
        let (exp, trace) = self.query_expansion_traced(query).await;
        (exp, trace.used_fallback)
    }

    pub async fn news_graph_extract_or_fallback(
        &self,
        title: &str,
        snippet: &str,
    ) -> (NewsGraphExtract, bool) {
        let (extract, trace) = self.news_graph_extract_traced(title, snippet).await;
        (extract, trace.used_fallback)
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

        response
            .json::<CompletionResponse>()
            .await
            .map(|completion| completion.content)
            .map_err(|error| format!("invalid SLM response: {error}"))
    }
}

pub fn fallback_query_expansion(query: &str) -> QueryExpansion {
    QueryExpansion {
        primary_keywords: vec![query.to_string()],
        contextual_queries: vec![],
        negative_keywords: vec![],
    }
}

pub fn fallback_news_graph_extract(title: &str, snippet: &str) -> NewsGraphExtract {
    let text = format!("{} {}", title, snippet).to_lowercase();

    let mut sectors = Vec::new();
    for (code, keywords) in config::FALLBACK_SECTORS {
        if keywords.iter().any(|keyword| text.contains(keyword)) {
            sectors.push(code.to_string());
        }
    }

    let mut kontribusi_keywords = Vec::new();
    let mut konflik_keywords = Vec::new();
    for (term, polarity, score) in config::FALLBACK_LEXICON {
        if text.contains(term) {
            let keyword = KeywordScore {
                term: term.to_string(),
                score: *score as i32,
            };
            if *polarity == "KONTRIBUSI" {
                kontribusi_keywords.push(keyword);
            } else {
                konflik_keywords.push(keyword);
            }
        }
    }

    let kontribusi_score: i32 = kontribusi_keywords
        .iter()
        .map(|keyword| keyword.score)
        .sum();
    let konflik_score: i32 = konflik_keywords.iter().map(|keyword| keyword.score).sum();
    let total = kontribusi_score + konflik_score;
    let (kontribusi_pct, konflik_pct) = if total > 0 {
        let kontribusi_pct = ((kontribusi_score as f64 / total as f64) * 100.0).round() as i32;
        (kontribusi_pct, 100 - kontribusi_pct)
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
            kontribusi_pct,
            konflik_pct,
        },
        keyword_evidence: KeywordEvidence {
            kontribusi_keywords,
            konflik_keywords,
        },
    }
}

fn parse_content<T: for<'de> Deserialize<'de>>(content: &str) -> Result<T, String> {
    match serde_json::from_str(content) {
        Ok(value) => Ok(value),
        Err(original_error) => {
            let start = content.find('{');
            let end = content.rfind('}');
            match (start, end) {
                (Some(start), Some(end)) if start <= end => {
                    serde_json::from_str(&content[start..=end]).map_err(|error| {
                        format!(
                            "invalid JSON content after sanitization: {error} (original: {original_error})"
                        )
                    })
                }
                _ => Err(format!("invalid JSON content: {original_error}")),
            }
        }
    }
}

fn build_query_expansion_prompt(query: &str) -> String {
    format!(
        "Kamu adalah mesin query expansion berita. Jawab HANYA JSON sesuai schema.\n\
         Contoh:\n\
         Query: \"epstein\"\n\
         JSON: {{\"primary_keywords\":[\"Jeffrey Epstein\",\"Ghislaine Maxwell\"],\"contextual_queries\":[\"epstein court\",\"epstein indictment\"],\"negative_keywords\":[\"Brian Epstein\",\"Epstein-Barr virus\"]}}\n\
         Sekarang:\n\
         Query: \"{query}\"\n\
         JSON:"
    )
}

fn build_news_graph_extract_prompt(title: &str, snippet: &str) -> String {
    format!(
        "Kamu adalah mesin ekstraksi graf berita. Jawab HANYA JSON sesuai schema.\n\
         Judul: {title}\n\
         Snippet: {snippet}\n\
         JSON:"
    )
}

fn query_expansion_schema() -> Value {
    json!({
        "type": "object",
        "required": ["primary_keywords", "contextual_queries", "negative_keywords"],
        "properties": {
            "primary_keywords": { "type": "array", "items": { "type": "string" } },
            "contextual_queries": { "type": "array", "items": { "type": "string" } },
            "negative_keywords": { "type": "array", "items": { "type": "string" } }
        }
    })
}

fn news_graph_extract_schema() -> Value {
    json!({
        "type": "object",
        "required": ["entities", "affiliations", "sectors", "stance", "scores", "keyword_evidence"],
        "properties": {
            "entities": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["display", "canonical_id"],
                    "properties": {
                        "display": { "type": "string" },
                        "canonical_id": { "type": "string" }
                    }
                }
            },
            "affiliations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["from", "to", "relation"],
                    "properties": {
                        "from": { "type": "string" },
                        "to": { "type": "string" },
                        "relation": {
                            "type": "string",
                            "enum": ["PEMILIK", "TERAFILIASI", "ANAK_USAHA", "TERLIBAT_DALAM", "MITRA"]
                        }
                    }
                }
            },
            "sectors": {
                "type": "array",
                "items": { "type": "string", "enum": ["E", "P", "L", "T"] }
            },
            "stance": {
                "type": "string",
                "enum": ["KONTRIBUSI", "KONFLIK", "NETRAL"]
            },
            "scores": {
                "type": "object",
                "required": ["kontribusi_pct", "konflik_pct"],
                "properties": {
                    "kontribusi_pct": { "type": "integer", "minimum": 0, "maximum": 100 },
                    "konflik_pct": { "type": "integer", "minimum": 0, "maximum": 100 }
                }
            },
            "keyword_evidence": {
                "type": "object",
                "required": ["kontribusi_keywords", "konflik_keywords"],
                "properties": {
                    "kontribusi_keywords": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["term", "score"],
                            "properties": {
                                "term": { "type": "string" },
                                "score": { "type": "integer", "minimum": 1, "maximum": 100 }
                            }
                        }
                    },
                    "konflik_keywords": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["term", "score"],
                            "properties": {
                                "term": { "type": "string" },
                                "score": { "type": "integer", "minimum": 1, "maximum": 100 }
                            }
                        }
                    }
                }
            }
        }
    })
}