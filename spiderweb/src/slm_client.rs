use std::time::Duration;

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

    pub async fn query_expansion(&self, query: &str) -> Result<QueryExpansion, String> {
        let prompt = format!(
            "Expand the user's search query into primary keywords, contextual queries, and negative keywords. Return only valid JSON matching the schema. User query: {query}"
        );
        let body = json!({
            "prompt": prompt,
            "json_schema": query_expansion_schema(),
            "temperature": 0.0,
            "max_tokens": 512,
        });

        let content = self.complete(body).await?;
        parse_content(&content)
    }

    pub async fn news_graph_extract(
        &self,
        title: &str,
        snippet: &str,
    ) -> Result<NewsGraphExtract, String> {
        let prompt = format!(
            "Extract entities, affiliations, sectors, stance, scores, and keyword evidence from this news article. Return only valid JSON matching the schema. Judul: {title} | Snippet: {snippet}"
        );
        let body = json!({
            "prompt": prompt,
            "json_schema": news_graph_extract_schema(),
            "temperature": 0.0,
            "max_tokens": 1024,
        });

        let content = self.complete(body).await?;
        parse_content(&content)
    }

    pub async fn query_expansion_or_fallback(&self, query: &str) -> (QueryExpansion, bool) {
        match self.query_expansion(query).await {
            Ok(expansion) => (expansion, false),
            Err(error) => {
                tracing::warn!("SLM query_expansion failed: {}, using fallback", error);
                (fallback_query_expansion(query), true)
            }
        }
    }

    pub async fn news_graph_extract_or_fallback(
        &self,
        title: &str,
        snippet: &str,
    ) -> (NewsGraphExtract, bool) {
        match self.news_graph_extract(title, snippet).await {
            Ok(extract) => (extract, false),
            Err(error) => {
                tracing::warn!("SLM news_graph_extract failed: {}, using fallback", error);
                (fallback_news_graph_extract(title, snippet), true)
            }
        }
    }

    async fn complete(&self, body: Value) -> Result<String, String> {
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
