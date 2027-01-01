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

impl SlmClient {
    pub fn new(base_url: &str, timeout_secs: u64) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to build SLM HTTP client");
        Self { client, base_url: base_url.trim_end_matches('/').to_string(), timeout_secs }
    }

    pub async fn check_health(&self) -> bool {
        self.client.get(format!("{}/health", self.base_url))
            .timeout(Duration::from_secs(2)).send().await
            .map(|response| response.status().is_success()).unwrap_or(false)
    }

    pub async fn query_expansion(&self, query: &str) -> Result<QueryExpansion, String> {
        let prompt = format!("Expand this search query. Return only JSON with primary_keywords, contextual_queries, and negative_keywords. Query: {query}");
        let body = json!({ "prompt": prompt, "temperature": 0.0, "n_predict": 512, "json_schema": query_expansion_schema() });
        parse_content(&self.complete(body).await?)
    }

    pub async fn news_graph_extract(&self, title: &str, snippet: &str) -> Result<NewsGraphExtract, String> {
        let prompt = format!("Extract entities, affiliations, sectors, stance, scores, and keyword evidence. Return only JSON. Article title: {title}\nArticle snippet: {snippet}");
        let body = json!({ "prompt": prompt, "temperature": 0.0, "n_predict": 1024, "json_schema": news_graph_extract_schema() });
        let mut extract: NewsGraphExtract = parse_content(&self.complete(body).await?)?;
        normalize_extract(&mut extract);
        Ok(extract)
    }

    pub async fn query_expansion_or_fallback(&self, query: &str) -> (QueryExpansion, bool) {
        match self.query_expansion(query).await {
            Ok(value) => (value, false),
            Err(error) => {
                tracing::warn!("SLM expansion failed: {error}; using fallback");
                (fallback_query_expansion(query), true)
            }
        }
    }

    pub async fn news_graph_extract_or_fallback(&self, title: &str, snippet: &str) -> (NewsGraphExtract, bool) {
        match self.news_graph_extract(title, snippet).await {
            Ok(value) => (value, false),
            Err(error) => {
                tracing::warn!("SLM extraction failed: {error}; using fallback");
                (fallback_news_graph_extract(title, snippet), true)
            }
        }
    }

    async fn complete(&self, body: Value) -> Result<String, String> {
        let response = self.client.post(format!("{}/completion", self.base_url))
            .timeout(Duration::from_secs(self.timeout_secs)).json(&body).send().await
            .map_err(|error| format!("request failed: {error}"))?.error_for_status()
            .map_err(|error| format!("SLM returned HTTP error: {error}"))?;
        response.json::<CompletionResponse>().await.map(|value| value.content)
            .map_err(|error| format!("invalid SLM response: {error}"))
    }
}

fn normalize_extract(extract: &mut NewsGraphExtract) {
    extract.stance = match extract.stance.to_ascii_uppercase().as_str() {
        "KONTRIBUSI" | "CONTRIBUTION" => "CONTRIBUTION",
        "KONFLIK" | "CONFLICT" => "CONFLICT",
        _ => "NEUTRAL",
    }.to_string();
    extract.sectors.retain(|sector| matches!(sector.to_ascii_uppercase().as_str(), "E" | "P" | "L" | "T"));
    extract.sectors = extract.sectors.iter().map(|sector| sector.to_ascii_uppercase()).collect();
    extract.scores.contribution_pct = extract.scores.contribution_pct.clamp(0, 100);
    extract.scores.conflict_pct = 100 - extract.scores.contribution_pct;
}

pub fn fallback_query_expansion(query: &str) -> QueryExpansion {
    QueryExpansion { primary_keywords: vec![query.to_string()], contextual_queries: vec![], negative_keywords: vec![] }
}

pub fn fallback_news_graph_extract(title: &str, snippet: &str) -> NewsGraphExtract {
    let text = format!("{title} {snippet}").to_lowercase();
    let sectors = config::FALLBACK_SECTORS.iter().filter(|(_, words)| words.iter().any(|word| text.contains(word))).map(|(code, _)| code.to_string()).collect();
    let mut contribution_keywords = Vec::new();
    let mut conflict_keywords = Vec::new();
    for (term, polarity, score) in config::FALLBACK_LEXICON {
        if text.contains(term) {
            let keyword = KeywordScore { term: term.to_string(), score: i32::from(*score) };
            if *polarity == "CONTRIBUTION" { contribution_keywords.push(keyword); } else { conflict_keywords.push(keyword); }
        }
    }
    let contribution: i32 = contribution_keywords.iter().map(|item| item.score).sum();
    let conflict: i32 = conflict_keywords.iter().map(|item| item.score).sum();
    let total = contribution + conflict;
    let contribution_pct = if total == 0 { 50 } else { ((contribution as f64 / total as f64) * 100.0).round() as i32 };
    let conflict_pct = 100 - contribution_pct;
    let stance = if contribution_pct > 55 { "CONTRIBUTION" } else if conflict_pct > 55 { "CONFLICT" } else { "NEUTRAL" };
    NewsGraphExtract { entities: vec![], affiliations: vec![], sectors, stance: stance.to_string(), scores: Scores { contribution_pct, conflict_pct }, keyword_evidence: KeywordEvidence { contribution_keywords, conflict_keywords } }
}

fn parse_content<T: for<'de> Deserialize<'de>>(content: &str) -> Result<T, String> {
    if let Ok(value) = serde_json::from_str(content) { return Ok(value); }
    let start = content.find('{').ok_or_else(|| "SLM response has no JSON object".to_string())?;
    let end = content.rfind('}').ok_or_else(|| "SLM response has no complete JSON object".to_string())?;
    if start > end { return Err("SLM response has malformed JSON bounds".to_string()); }
    serde_json::from_str(&content[start..=end]).map_err(|error| format!("invalid SLM JSON: {error}"))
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
        "stance": { "type": "string", "enum": ["CONTRIBUTION", "CONFLICT", "NEUTRAL"] },
        "scores": { "type": "object", "required": ["contribution_pct", "conflict_pct"], "properties": { "contribution_pct": { "type": "integer", "minimum": 0, "maximum": 100 }, "conflict_pct": { "type": "integer", "minimum": 0, "maximum": 100 } } },
        "keyword_evidence": { "type": "object", "required": ["contribution_keywords", "conflict_keywords"], "properties": { "contribution_keywords": { "type": "array", "items": { "$ref": "#/definitions/keyword" } }, "conflict_keywords": { "type": "array", "items": { "$ref": "#/definitions/keyword" } } } }
    }, "definitions": { "keyword": { "type": "object", "required": ["term", "score"], "properties": { "term": { "type": "string" }, "score": { "type": "integer", "minimum": 1, "maximum": 100 } } } } })
}
