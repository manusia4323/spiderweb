use crate::config::AppConfig;
use crate::slm_client::{Entity, KeywordEvidence};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use strsim::jaro_winkler;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub radius: f64,
    pub word_count: usize,
    pub keywords: Vec<String>,
    pub url: Option<String>,
    pub timestamp: u64,
    pub media_count: i64,
    pub stance: Option<String>,
    pub kontribusi_pct: Option<i32>,
    pub konflik_pct: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub weight: f64,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GraphState {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub total_articles: usize,
    pub total_keywords: usize,
    pub topic_counts: HashMap<String, usize>,
    pub cross_topic_articles: usize,
}

pub fn jaccard_similarity(set_a: &HashSet<String>, set_b: &HashSet<String>) -> f64 {
    if set_a.is_empty() && set_b.is_empty() {
        return 0.0;
    }

    let intersection = set_a.intersection(set_b).count() as f64;
    let union = set_a.union(set_b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        intersection / union
    }
}

pub fn temporal_decay(t_a: i64, t_b: i64, lambda: f64, max_days: f64) -> f64 {
    let delta_seconds = (t_a as i128 - t_b as i128).unsigned_abs() as f64;
    let delta_days = delta_seconds / 86_400.0;
    if delta_days > max_days {
        return 0.0;
    }
    f64::exp(-lambda * delta_days)
}

#[derive(Debug, Clone)]
pub struct ArticleNode {
    pub id: String,
    pub url_hash: String,
    pub title: String,
    pub snippet: String,
    pub source_domain: String,
    pub published_at: i64,
    pub media_count: i64,
    pub entity_set: HashSet<String>,
    pub sectors: Vec<String>,
    pub stance: String,
    pub kontribusi_pct: i32,
    pub konflik_pct: i32,
    pub keyword_evidence: KeywordEvidence,
    pub slm_json: String,
}

pub fn combined_score(a: &ArticleNode, b: &ArticleNode, lambda: f64, max_days: f64) -> f64 {
    let jaccard = jaccard_similarity(&a.entity_set, &b.entity_set);
    let waktu = temporal_decay(a.published_at, b.published_at, lambda, max_days);
    0.75 * jaccard + 0.25 * waktu
}

#[derive(Debug, Clone)]
pub struct ArticleWithSlm {
    pub raw: crate::crawler::RawArticle,
    pub slm: crate::slm_client::NewsGraphExtract,
}

/// Remove legal-entity words from the outside of an identifier before matching.
fn strip_legal_terms(value: &str) -> String {
    let legal_terms: HashSet<&str> = [
        "pt", "tbk", "inc", "ltd", "group", "grup", "corp", "co", "llc",
    ]
    .into_iter()
    .collect();
    let mut words = value
        .split_whitespace()
        .map(str::to_string)
        .collect::<Vec<_>>();

    while words.first().is_some_and(|word| {
        legal_terms.contains(
            word.trim_matches(|character: char| !character.is_alphanumeric())
                .to_ascii_lowercase()
                .as_str(),
        )
    }) {
        words.remove(0);
    }
    while words.last().is_some_and(|word| {
        legal_terms.contains(
            word.trim_matches(|character: char| !character.is_alphanumeric())
                .to_ascii_lowercase()
                .as_str(),
        )
    }) {
        words.pop();
    }
    words.join(" ")
}

fn normalized_canonical_id(value: &str) -> String {
    strip_legal_terms(value)
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| word.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn merge_canonical_ids(entities: &[Entity], threshold: f64) -> Vec<Entity> {
    let mut merged: Vec<Entity> = Vec::new();

    for entity in entities {
        let stripped = strip_legal_terms(&entity.canonical_id);
        let candidate_id = if stripped.is_empty() {
            entity.canonical_id.clone()
        } else {
            stripped
        };
        let normalized = normalized_canonical_id(&candidate_id);

        if let Some(existing) = merged.iter_mut().find(|existing| {
            let existing_normalized = normalized_canonical_id(&existing.canonical_id);
            jaro_winkler(&existing_normalized, &normalized) > threshold
        }) {
            if candidate_id.len() < existing.canonical_id.len() {
                existing.canonical_id = candidate_id;
            }
            if entity.display.len() < existing.display.len() {
                existing.display = entity.display.clone();
            }
        } else {
            merged.push(Entity {
                display: entity.display.clone(),
                canonical_id: candidate_id,
            });
        }
    }

    merged
}

fn canonical_entity_id(value: &str, merged: &[Entity], threshold: f64) -> String {
    let normalized = normalized_canonical_id(value);
    if let Some(entity) = merged.iter().find(|entity| {
        let candidate = normalized_canonical_id(&entity.canonical_id);
        candidate == normalized || jaro_winkler(&candidate, &normalized) > threshold
    }) {
        return entity.canonical_id.clone();
    }
    if normalized.is_empty() {
        value.to_ascii_lowercase()
    } else {
        normalized
    }
}

fn keyword_list(evidence: &KeywordEvidence) -> Vec<String> {
    evidence
        .kontribusi_keywords
        .iter()
        .chain(evidence.konflik_keywords.iter())
        .map(|keyword| keyword.term.clone())
        .collect()
}

fn make_article_node(
    index: usize,
    article: &ArticleWithSlm,
    entity_set: HashSet<String>,
) -> ArticleNode {
    let slm_json = serde_json::to_string(&article.slm).unwrap_or_else(|_| "{}".to_string());
    ArticleNode {
        id: format!("article_{index}"),
        url_hash: blake3::hash(article.raw.link.as_bytes())
            .to_hex()
            .to_string(),
        title: article.raw.title.clone(),
        snippet: article.raw.snippet.clone(),
        source_domain: article.raw.source_domain.clone(),
        published_at: article.raw.published_at,
        media_count: 1,
        entity_set,
        sectors: article.slm.sectors.clone(),
        stance: article.slm.stance.clone(),
        kontribusi_pct: article.slm.scores.kontribusi_pct,
        konflik_pct: article.slm.scores.konflik_pct,
        keyword_evidence: article.slm.keyword_evidence.clone(),
        slm_json,
    }
}

fn topic_for_sector(sector: &str) -> Option<&'static str> {
    match sector.to_ascii_uppercase().as_str() {
        "P" => Some("topic_korupsi"),
        "E" => Some("topic_harga"),
        "L" => Some("topic_bencana"),
        // There is no dedicated technology topic in the required fixed topic set.
        "T" => Some("topic_harga"),
        _ => None,
    }
}

pub fn build_graph(articles: &[ArticleWithSlm], cfg: &AppConfig) -> GraphState {
    let mut state = GraphState::default();
    let topic_ids = ["topic_korupsi", "topic_harga", "topic_bencana"];

    state.nodes.push(GraphNode {
        id: "engine".to_string(),
        kind: "engine".to_string(),
        label: "Spiderweb OSINT".to_string(),
        radius: 30.0,
        word_count: 0,
        keywords: Vec::new(),
        url: None,
        timestamp: 0,
        media_count: 0,
        stance: None,
        kontribusi_pct: None,
        konflik_pct: None,
    });

    for topic_id in topic_ids {
        state.nodes.push(GraphNode {
            id: topic_id.to_string(),
            kind: "topic".to_string(),
            label: topic_id
                .strip_prefix("topic_")
                .unwrap_or(topic_id)
                .to_string(),
            radius: 12.0,
            word_count: 0,
            keywords: Vec::new(),
            url: None,
            timestamp: 0,
            media_count: 0,
            stance: None,
            kontribusi_pct: None,
            konflik_pct: None,
        });
        state.edges.push(GraphEdge {
            from: "engine".to_string(),
            to: topic_id.to_string(),
            weight: 1.0,
            kind: "engine-topic".to_string(),
        });
    }

    let all_entities = articles
        .iter()
        .flat_map(|article| article.slm.entities.iter().cloned())
        .collect::<Vec<_>>();
    let merged_entities = merge_canonical_ids(&all_entities, cfg.jaro_winkler_threshold);

    let article_nodes = articles
        .iter()
        .enumerate()
        .map(|(index, article)| {
            let entity_set = article
                .slm
                .entities
                .iter()
                .map(|entity| {
                    canonical_entity_id(
                        &entity.canonical_id,
                        &merged_entities,
                        cfg.jaro_winkler_threshold,
                    )
                })
                .collect();
            make_article_node(index, article, entity_set)
        })
        .collect::<Vec<_>>();

    let mut article_article_candidates = Vec::new();
    for (article_index, article) in article_nodes.iter().enumerate() {
        let keywords = keyword_list(&article.keyword_evidence);
        let timestamp = article.published_at.max(0) as u64;
        state.nodes.push(GraphNode {
            id: article.id.clone(),
            kind: "article".to_string(),
            label: article.title.clone(),
            radius: 5.0 + (keywords.len() as f64).sqrt() * 3.0,
            word_count: article
                .title
                .split_whitespace()
                .chain(article.snippet.split_whitespace())
                .count(),
            keywords: keywords.clone(),
            url: Some(articles[article_index].raw.link.clone()),
            timestamp,
            media_count: article.media_count,
            stance: Some(article.stance.clone()),
            kontribusi_pct: Some(article.kontribusi_pct),
            konflik_pct: Some(article.konflik_pct),
        });
        state.total_keywords += keywords.len();

        for sector in &article.sectors {
            *state.topic_counts.entry(sector.clone()).or_insert(0) += 1;
            if let Some(topic_id) = topic_for_sector(sector) {
                state.edges.push(GraphEdge {
                    from: topic_id.to_string(),
                    to: article.id.clone(),
                    weight: 1.0,
                    kind: "topic-article".to_string(),
                });
            }
        }

        for entity_id in &article.entity_set {
            let org_node_id = format!("org_{entity_id}");
            if !state.nodes.iter().any(|node| node.id == org_node_id) {
                state.nodes.push(GraphNode {
                    id: org_node_id.clone(),
                    kind: "org".to_string(),
                    label: entity_id.clone(),
                    radius: 8.0,
                    word_count: 0,
                    keywords: Vec::new(),
                    url: None,
                    timestamp: 0,
                    media_count: 0,
                    stance: None,
                    kontribusi_pct: None,
                    konflik_pct: None,
                });
            }
            state.edges.push(GraphEdge {
                from: article.id.clone(),
                to: org_node_id,
                weight: 1.0,
                kind: "article-org".to_string(),
            });
        }

        for affiliation in &articles[article_index].slm.affiliations {
            let case_id = normalized_canonical_id(&affiliation.to);
            if case_id.is_empty() {
                continue;
            }
            let case_node_id = format!("case_{case_id}");
            if !state.nodes.iter().any(|node| node.id == case_node_id) {
                state.nodes.push(GraphNode {
                    id: case_node_id.clone(),
                    kind: "case".to_string(),
                    label: case_id.clone(),
                    radius: 8.0,
                    word_count: 0,
                    keywords: Vec::new(),
                    url: None,
                    timestamp: 0,
                    media_count: 0,
                    stance: None,
                    kontribusi_pct: None,
                    konflik_pct: None,
                });
            }
            state.edges.push(GraphEdge {
                from: article.id.clone(),
                to: case_node_id,
                weight: 1.0,
                kind: "article-case".to_string(),
            });
        }
    }

    for left in 0..article_nodes.len() {
        for right in (left + 1)..article_nodes.len() {
            let weight = combined_score(
                &article_nodes[left],
                &article_nodes[right],
                cfg.temporal_decay_lambda,
                cfg.temporal_max_days,
            );
            if weight >= f64::from(cfg.default_edge_threshold) {
                article_article_candidates.push((left, right, weight));
            }
        }
    }

    let mut selected_by_node = vec![Vec::<usize>::new(); article_nodes.len()];
    for node_index in 0..article_nodes.len() {
        let mut candidates = article_article_candidates
            .iter()
            .enumerate()
            .filter(|(_, (left, right, _))| *left == node_index || *right == node_index)
            .collect::<Vec<_>>();
        candidates.sort_by(|(_, (_, _, left_weight)), (_, (_, _, right_weight))| {
            right_weight.total_cmp(left_weight)
        });
        selected_by_node[node_index] = candidates
            .into_iter()
            .take(cfg.top_k_edges_per_node)
            .map(|(candidate_index, _)| candidate_index)
            .collect();
    }

    for (candidate_index, (left, right, weight)) in
        article_article_candidates.into_iter().enumerate()
    {
        let selected_for_left = selected_by_node[left].contains(&candidate_index);
        let selected_for_right = selected_by_node[right].contains(&candidate_index);
        if selected_for_left && selected_for_right {
            state.edges.push(GraphEdge {
                from: article_nodes[left].id.clone(),
                to: article_nodes[right].id.clone(),
                weight,
                kind: "article-article".to_string(),
            });
        }
    }

    state.total_articles = articles.len();
    state.cross_topic_articles = articles
        .iter()
        .filter(|article| {
            article
                .slm
                .sectors
                .iter()
                .map(|sector| sector.to_ascii_uppercase())
                .collect::<HashSet<_>>()
                .len()
                > 1
        })
        .count();
    state
}

pub fn graph_to_json(state: &GraphState) -> String {
    serde_json::to_string_pretty(state).unwrap_or_else(|_| "{}".into())
}
