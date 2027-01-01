use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{self, FallbackData};

pub struct SlmClient {
    client: reqwest::Client,
    base_url: String,
    timeout_secs: u64,
    fallback: FallbackData,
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
    pub fn new(base_url: &str, timeout_secs: u64, fallback_path: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to build SLM HTTP client");

        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            timeout_secs,
            fallback: config::load_fallback_data(fallback_path),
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
        let prompt = build_query_expansion_prompt(query);
        let start = Instant::now();

        match self
            .complete_with_prompt(&prompt, query_expansion_schema(), 256)
            .await
        {
            Ok(raw) => {
                let duration_ms = start.elapsed().as_millis();
                match parse_content::<QueryExpansion>(&raw)
                    .and_then(validate_query_expansion)
                {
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
                        tracing::warn!("SLM query_expansion invalid: {}, fallback", err);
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
                tracing::warn!("SLM query_expansion failed: {}, fallback", err);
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

    pub async fn news_graph_extract_traced(
        &self,
        title: &str,
        snippet: &str,
    ) -> (NewsGraphExtract, SlmTrace) {
        let prompt = build_news_graph_extract_prompt(title, snippet);
        let start = Instant::now();

        match self
            .complete_with_prompt(&prompt, news_graph_extract_schema(), 768)
            .await
        {
            Ok(raw) => {
                let duration_ms = start.elapsed().as_millis();
                match parse_content::<NewsGraphExtract>(&raw)
                    .and_then(validate_news_graph)
                {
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
                        tracing::warn!("SLM news_graph_extract invalid: {}, fallback", err);
                        (
                            fallback_news_graph_extract_with_data(title, snippet, &self.fallback),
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
                tracing::warn!("SLM news_graph_extract failed: {}, fallback", err);
                (
                    fallback_news_graph_extract_with_data(title, snippet, &self.fallback),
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

// ─── Fallback ───
pub fn fallback_query_expansion(query: &str) -> QueryExpansion {
    QueryExpansion {
        primary_keywords: vec![query.to_string()],
        contextual_queries: vec![],
        negative_keywords: vec![],
    }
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
            kontribusi_pct,
            konflik_pct,
        },
        keyword_evidence: KeywordEvidence {
            kontribusi_keywords,
            konflik_keywords,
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

    let k = g.scores.kontribusi_pct.max(0);
    let c = g.scores.konflik_pct.max(0);
    let total = k + c;
    if total <= 0 {
        g.scores.kontribusi_pct = 50;
        g.scores.konflik_pct = 50;
    } else if total != 100 {
        let kp = ((k as f64 / total as f64) * 100.0).round() as i32;
        g.scores.kontribusi_pct = kp;
        g.scores.konflik_pct = 100 - kp;
    }

    g.stance = if g.scores.kontribusi_pct > 55 {
        "KONTRIBUSI".to_string()
    } else if g.scores.konflik_pct > 55 {
        "KONFLIK".to_string()
    } else {
        "NETRAL".to_string()
    };

    for kw in g.keyword_evidence.kontribusi_keywords.iter_mut() {
        kw.score = kw.score.clamp(1, 100);
    }
    for kw in g.keyword_evidence.konflik_keywords.iter_mut() {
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
        "Kamu adalah mesin query expansion berita. Jawab HANYA JSON valid tanpa penjelasan.\n\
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
        "Kamu adalah mesin ekstraksi graf berita. Jawab HANYA JSON valid tanpa penjelasan.\n\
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