use crate::db::CalibrationRule;
use crate::slm_client::{Entity, KeywordEvidence};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use strsim::jaro_winkler;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub sublabel: Option<String>,
    pub tooltip: String,
    pub radius: f64,
    pub word_count: usize,
    pub keywords: Vec<String>,
    pub url: Option<String>,
    pub timestamp: u64,
    pub media_count: i64,
    pub stance: Option<String>,
    pub contribution_pct: Option<i32>,
    pub conflict_pct: Option<i32>,
    pub active: bool,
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
    pub contribution_pct: i32,
    pub conflict_pct: i32,
}

pub fn jaccard_similarity(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 { 0.0 } else { a.intersection(b).count() as f64 / union as f64 }
}

pub fn temporal_decay(t_a: i64, t_b: i64) -> f64 {
    let delta_days = (t_a - t_b).unsigned_abs() as f64 / 86_400.0;
    if delta_days > 14.0 { 0.0 } else { (-0.15 * delta_days).exp() }
}

#[derive(Debug, Clone)]
pub struct ArticleWithSlm {
    pub raw: crate::crawler::RawArticle,
    pub slm: crate::slm_client::NewsGraphExtract,
}

#[derive(Debug, Clone)]
struct ArticleNode {
    id: String,
    title: String,
    snippet: String,
    link: String,
    published_at: i64,
    media_count: i64,
    entities: HashSet<String>,
    sectors: Vec<String>,
    stance: String,
    contribution_pct: i32,
    conflict_pct: i32,
    keywords: Vec<String>,
    evidence: KeywordEvidence,
    affiliations: Vec<(String, String)>,
}

fn normalized(value: &str) -> String {
    value.to_ascii_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

fn merged_entities(entities: &[Entity]) -> Vec<Entity> {
    let mut merged = Vec::new();
    for entity in entities {
        let id = normalized(&entity.canonical_id);
        if let Some(existing) = merged.iter_mut().find(|item: &&mut Entity| jaro_winkler(&normalized(&item.canonical_id), &id) > 0.88) {
            if entity.display.len() < existing.display.len() { existing.display = entity.display.clone(); }
        } else {
            merged.push(Entity { display: entity.display.clone(), canonical_id: id });
        }
    }
    merged
}

fn canonical(value: &str, entities: &[Entity]) -> String {
    let value = normalized(value);
    entities.iter().find(|entity| entity.canonical_id == value || jaro_winkler(&entity.canonical_id, &value) > 0.88)
        .map(|entity| entity.canonical_id.clone()).unwrap_or(value)
}

fn graph_node(id: &str, kind: &str, label: &str, tooltip: String, radius: f64) -> GraphNode {
    GraphNode { id: id.to_string(), kind: kind.to_string(), label: label.to_string(), sublabel: None, tooltip, radius, word_count: 0, keywords: vec![], url: None, timestamp: 0, media_count: 0, stance: None, contribution_pct: None, conflict_pct: None, active: true }
}

pub fn build_graph(
    query: &str,
    articles: &[ArticleWithSlm],
    calibration_rules: &[CalibrationRule],
    source_tiers: &HashMap<String, f64>,
    edge_threshold: f32,
) -> GraphState {
    let threshold = edge_threshold.clamp(0.30, 0.95) as f64;
    let mut state = GraphState::default();
    let mut all_entities = Vec::new();
    for article in articles { all_entities.extend(article.slm.entities.clone()); }
    let entities = merged_entities(&all_entities);

    let mut hub = graph_node("S/O", "hub", "S/O", format!("Search / Origin: {query}"), 28.0);
    hub.sublabel = Some(query.to_string());
    state.nodes.push(hub);
    for code in ["E", "P", "L", "T"] {
        state.nodes.push(graph_node(code, "sector", code, sector_tooltip(code), 14.0));
        state.edges.push(GraphEdge { from: "S/O".into(), to: code.into(), weight: 1.0, kind: "hub-sector".into() });
    }

    let mut org_ids = HashMap::new();
    let mut case_ids = HashMap::new();
    for entity in &entities {
        let id = format!("ORG-{:03}", org_ids.len() + 1);
        org_ids.insert(entity.canonical_id.clone(), id.clone());
        let mut node = graph_node(&id, "org", &entity.display, format!("Organization: {}\nCanonical ID: {}", entity.display, entity.canonical_id), 10.0);
        node.sublabel = Some(entity.canonical_id.clone());
        state.nodes.push(node);
    }
    for article in articles {
        for affiliation in &article.slm.affiliations {
            let key = normalized(&affiliation.to);
            if !key.is_empty() && !case_ids.contains_key(&key) {
                let id = format!("CASE-{:03}", case_ids.len() + 1);
                case_ids.insert(key.clone(), id.clone());
                state.nodes.push(graph_node(&id, "case", &affiliation.to, format!("Case / affiliation target: {}\nRelation: {}", affiliation.to, affiliation.relation), 10.0));
            }
        }
    }

    let mut article_nodes = Vec::new();
    for (index, article) in articles.iter().enumerate() {
        let mut contribution = article.slm.scores.contribution_pct.clamp(0, 100);
        let mut stance = article.slm.stance.to_ascii_uppercase();
        let title_lower = article.raw.title.to_ascii_lowercase();
        for rule in calibration_rules {
            if title_lower.contains(&rule.term.to_ascii_lowercase()) {
                match rule.polarity.to_ascii_uppercase().as_str() {
                    "CONTRIBUTION" => { contribution = (contribution + rule.weight_override as i32).clamp(0, 100); stance = "CONTRIBUTION".into(); }
                    "CONFLICT" => { contribution = (contribution - rule.weight_override as i32).clamp(0, 100); stance = "CONFLICT".into(); }
                    _ => {}
                }
            }
        }
        let conflict = 100 - contribution;
        let entity_set = article.slm.entities.iter().map(|entity| canonical(&entity.canonical_id, &entities)).filter(|id| !id.is_empty()).collect::<HashSet<_>>();
        let sectors = article.slm.sectors.iter().map(|sector| sector.to_ascii_uppercase()).filter(|sector| matches!(sector.as_str(), "E" | "P" | "L" | "T")).collect::<Vec<_>>();
        let keywords = article.slm.keyword_evidence.contribution_keywords.iter().chain(article.slm.keyword_evidence.conflict_keywords.iter()).map(|item| item.term.clone()).collect::<Vec<_>>();
        let affiliations = article.slm.affiliations.iter().map(|item| (normalized(&item.from), normalized(&item.to))).collect();
        article_nodes.push(ArticleNode { id: format!("N-{:03}", index + 1), title: article.raw.title.clone(), snippet: article.raw.snippet.clone(), link: article.raw.link.clone(), published_at: article.raw.published_at, media_count: article.raw.media_count.max(1), entities: entity_set, sectors, stance, contribution_pct: contribution, conflict_pct: conflict, keywords, evidence: article.slm.keyword_evidence.clone(), affiliations });
    }

    let mut candidates = Vec::new();
    for left in 0..article_nodes.len() {
        for right in left + 1..article_nodes.len() {
            let score = 0.75 * jaccard_similarity(&article_nodes[left].entities, &article_nodes[right].entities) + 0.25 * temporal_decay(article_nodes[left].published_at, article_nodes[right].published_at);
            if score > threshold { candidates.push((left, right, score)); }
        }
    }
    let mut selected = HashSet::new();
    for index in 0..article_nodes.len() {
        let mut choices = candidates.iter().enumerate().filter(|(_, (left, right, _))| *left == index || *right == index).collect::<Vec<_>>();
        choices.sort_by(|(_, a), (_, b)| b.2.total_cmp(&a.2));
        for (candidate, _) in choices.into_iter().take(3) { selected.insert(candidate); }
    }

    let mut retained = Vec::new();
    for (index, article) in article_nodes.iter().enumerate() {
        let has_sector = !article.sectors.is_empty();
        let has_org = !article.entities.is_empty() || !article.affiliations.is_empty();
        let has_article_edge = candidates.iter().enumerate().any(|(candidate, (left, right, _))| (*left == index || *right == index) && selected.contains(&candidate));
        if has_sector || has_org || has_article_edge { retained.push(index); }
    }
    let retained_set = retained.iter().copied().collect::<HashSet<_>>();
    let mut weighted_contribution = 0.0;
    let mut weighted_conflict = 0.0;
    for index in retained {
        let article = &article_nodes[index];
        let tier = source_tiers.get(&articles[index].raw.source_domain.to_ascii_lowercase()).copied().unwrap_or(0.5);
        let weight = tier * article.media_count as f64;
        weighted_contribution += article.contribution_pct as f64 * weight;
        weighted_conflict += article.conflict_pct as f64 * weight;
        let mut node = graph_node(&article.id, "article", &format!("N-{:03}", index + 1), format!("{}\n{}", article.title, article.snippet), 8.0 + article.keywords.len() as f64);
        node.sublabel = Some(article.title.clone()); node.word_count = article.title.split_whitespace().count() + article.snippet.split_whitespace().count(); node.keywords = article.keywords.clone(); node.url = Some(article.link.clone()); node.timestamp = article.published_at.max(0) as u64; node.media_count = article.media_count; node.stance = Some(article.stance.clone()); node.contribution_pct = Some(article.contribution_pct); node.conflict_pct = Some(article.conflict_pct);
        state.nodes.push(node);
        for sector in &article.sectors { if let Some(sector_node) = state.nodes.iter_mut().find(|node| node.id == *sector) { sector_node.active = true; } state.topic_counts.entry(sector.clone()).and_modify(|count| *count += 1).or_insert(1); state.edges.push(GraphEdge { from: sector.clone(), to: article.id.clone(), weight: 1.0, kind: "sector-article".into() }); }
        for entity in &article.entities { if let Some(org) = org_ids.get(entity) { state.edges.push(GraphEdge { from: article.id.clone(), to: org.clone(), weight: 1.0, kind: "article-org".into() }); } }
        for (_, target) in &article.affiliations { if let Some(case_id) = case_ids.get(target) { state.edges.push(GraphEdge { from: article.id.clone(), to: case_id.clone(), weight: 1.0, kind: "article-case".into() }); } }
        state.total_keywords += article.keywords.len();
    }
    for (candidate, (left, right, score)) in candidates.into_iter().enumerate() {
        if retained_set.contains(&left) && retained_set.contains(&right) && selected.contains(&candidate) { state.edges.push(GraphEdge { from: article_nodes[left].id.clone(), to: article_nodes[right].id.clone(), weight: score, kind: "article-article".into() }); }
    }
    state.total_articles = state.nodes.iter().filter(|node| node.kind == "article").count();
    state.cross_topic_articles = state.nodes.iter().filter(|node| node.kind == "article" && node.keywords.len() > 1).count();
    let total = weighted_contribution + weighted_conflict;
    state.contribution_pct = if total == 0.0 { 50 } else { (weighted_contribution / total * 100.0).round() as i32 };
    state.conflict_pct = 100 - state.contribution_pct;
    state
}

fn sector_tooltip(code: &str) -> String {
    match code { "E" => "Economy", "P" => "Politics / Policy", "L" => "Land / Environment", "T" => "Technology", _ => "Sector" }.into()
}

pub fn graph_to_json(state: &GraphState) -> String { serde_json::to_string_pretty(state).unwrap_or_else(|_| "{}".into()) }
