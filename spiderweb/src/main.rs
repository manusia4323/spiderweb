mod config;
mod crawler;
mod db;
mod graph_engine;
mod slm_client;

use config::AppConfig;
use crawler::{build_rss_urls, canonicalize_url, compute_simhash, crawl, is_ssrf_safe};
use db::Db;
use graph_engine::{
    build_graph, combined_score, graph_to_json, jaccard_similarity, merge_canonical_ids,
    temporal_decay, ArticleNode, ArticleWithSlm,
};
use slm_client::{
    fallback_news_graph_extract, fallback_query_expansion, Affiliation, Entity, KeywordEvidence,
    NewsGraphExtract, Scores, SlmClient,
};
use std::collections::HashSet;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = AppConfig::from_env();
    println!("Config loaded successfully");
    println!("  bind_addr: {}", cfg.bind_addr);
    println!("  sqlite_path: {}", cfg.sqlite_path);
    println!("  slm_base_url: {}", cfg.slm_base_url);
    println!("  max_articles: {}", cfg.max_articles_per_query);
    println!("  tier1 domains: {}", config::TIER1_DOMAINS.len());
    println!("  fallback lexicon: {}", config::FALLBACK_LEXICON.len());

    if let Some(parent) = std::path::Path::new(&cfg.sqlite_path).parent() {
        std::fs::create_dir_all(parent)?;
    }

    let db = Db::open(&cfg.sqlite_path)?;
    println!("DB opened at: {}", cfg.sqlite_path);
    let source_tiers_count: i64 =
        db.conn
            .query_row("SELECT COUNT(*) FROM source_tiers", [], |row| row.get(0))?;
    println!("source_tiers count: {}", source_tiers_count);
    println!(
        "tier1 weight for kompas.com: {:.1}",
        db.get_tier_weight("kompas.com")?
    );
    println!(
        "tier2 weight for detik.com: {:.1}",
        db.get_tier_weight("detik.com")?
    );
    println!(
        "unknown domain weight: {}",
        db.get_tier_weight("unknown.example")?
    );
    println!("articles count: {}", db.count_articles()?);
    println!("DB test passed");

    let slm = SlmClient::new(&cfg.slm_base_url, cfg.slm_timeout_secs);
    println!("SLM health: {}", slm.check_health().await);

    let (query_expansion, query_used_fallback) = slm.query_expansion_or_fallback("epstein").await;
    println!(
        "Query expansion (fallback={}): {}",
        query_used_fallback,
        serde_json::to_string_pretty(&query_expansion)?
    );

    let (news_extract, news_used_fallback) = slm
        .news_graph_extract_or_fallback("Korupsi di Kementerian", "Tersangka korupsi ditangkap KPK")
        .await;
    println!(
        "News graph extract (fallback={}): {}",
        news_used_fallback,
        serde_json::to_string_pretty(&news_extract)?
    );

    println!(
        "Fallback query expansion: {}",
        serde_json::to_string_pretty(&fallback_query_expansion("test"))?
    );
    println!(
        "Fallback news graph extract: {}",
        serde_json::to_string_pretty(&fallback_news_graph_extract(
            "investasi",
            "penyerapan tenaga kerja"
        ))?
    );
    println!("SLM test passed");

    let national_urls = build_rss_urls("epstein", false, &[]);
    println!("Crawler national URL count: {}", national_urls.len());
    let custom_sources = vec!["theguardian.com".to_string()];
    let global_urls = build_rss_urls("epstein", true, &custom_sources);
    println!("Crawler global + custom URL count: {}", global_urls.len());
    println!(
        "SSRF loopback safe: {}",
        is_ssrf_safe("http://127.0.0.1:8080")
    );
    println!(
        "SSRF Tempo safe: {}",
        is_ssrf_safe("https://rss.tempo.co/nasional")
    );
    println!(
        "Canonical URL: {}",
        canonicalize_url("https://example.com/news?utm_source=fb&fbclid=abc&id=123")
    );
    println!(
        "SimHash: {}",
        compute_simhash("judul berita", "snippet berita")
    );

    let crawl_result = crawl("epstein", false, &[], &cfg).await;
    println!(
        "Crawl result: total_fetched={}, total_unique={}, feeds_succeeded={}, feeds_failed={}",
        crawl_result.total_fetched,
        crawl_result.total_unique,
        crawl_result.feeds_succeeded,
        crawl_result.feeds_failed
    );
    println!("Crawler test passed");

    let dummy_keyword_evidence = || KeywordEvidence {
        kontribusi_keywords: Vec::new(),
        konflik_keywords: Vec::new(),
    };
    let make_dummy = |title: &str,
                      snippet: &str,
                      entity: Entity,
                      sector: &str,
                      stance: &str,
                      kontribusi_pct: i32,
                      konflik_pct: i32,
                      published_at: i64| ArticleWithSlm {
        raw: crawler::RawArticle {
            title: title.to_string(),
            snippet: snippet.to_string(),
            link: format!("https://example.com/{}", title.replace(' ', "-")),
            published_at,
            source_domain: "example.com".to_string(),
            categories: vec![sector.to_string()],
        },
        slm: NewsGraphExtract {
            entities: vec![entity],
            affiliations: Vec::<Affiliation>::new(),
            sectors: vec![sector.to_string()],
            stance: stance.to_string(),
            scores: Scores {
                kontribusi_pct,
                konflik_pct,
            },
            keyword_evidence: dummy_keyword_evidence(),
        },
    };

    let article_1 = make_dummy(
        "Korupsi di Kementerian",
        "Tersangka korupsi ditangkap KPK",
        Entity {
            display: "KPK".to_string(),
            canonical_id: "ENT_KPK".to_string(),
        },
        "P",
        "KONFLIK",
        20,
        80,
        1_700_000_000,
    );
    let article_2 = make_dummy(
        "Korupsi Kementerian Baru",
        "KPK menyidik kasus korupsi",
        Entity {
            display: "KPK".to_string(),
            canonical_id: "ENT_KPK".to_string(),
        },
        "P",
        "KONFLIK",
        15,
        85,
        1_700_604_800,
    );
    let article_3 = make_dummy(
        "Investasi Tambang",
        "Perusahaan tambang investasi besar",
        Entity {
            display: "PT Tambang".to_string(),
            canonical_id: "ENT_TAMBANG".to_string(),
        },
        "E",
        "KONTRIBUSI",
        90,
        10,
        1_700_000_000,
    );

    let set_a = HashSet::from(["ENT_KPK".to_string(), "ENT_KEMENTERIAN".to_string()]);
    let set_b = HashSet::from(["ENT_KPK".to_string(), "ENT_HUKUM".to_string()]);
    println!(
        "jaccard_similarity: {:.4}",
        jaccard_similarity(&set_a, &set_b)
    );
    println!(
        "temporal_decay 0 hari: {:.4}, 7 hari: {:.4}, 15 hari: {:.4}",
        temporal_decay(0, 0, cfg.temporal_decay_lambda, cfg.temporal_max_days),
        temporal_decay(
            0,
            7 * 86_400,
            cfg.temporal_decay_lambda,
            cfg.temporal_max_days
        ),
        temporal_decay(
            0,
            15 * 86_400,
            cfg.temporal_decay_lambda,
            cfg.temporal_max_days
        )
    );

    let article_node_a = ArticleNode {
        id: "article_a".to_string(),
        url_hash: "hash_a".to_string(),
        title: article_1.raw.title.clone(),
        snippet: article_1.raw.snippet.clone(),
        source_domain: article_1.raw.source_domain.clone(),
        published_at: article_1.raw.published_at,
        media_count: 1,
        entity_set: HashSet::from(["ENT_KPK".to_string()]),
        sectors: article_1.slm.sectors.clone(),
        stance: article_1.slm.stance.clone(),
        kontribusi_pct: article_1.slm.scores.kontribusi_pct,
        konflik_pct: article_1.slm.scores.konflik_pct,
        keyword_evidence: article_1.slm.keyword_evidence.clone(),
        slm_json: "{}".to_string(),
    };
    let article_node_b = ArticleNode {
        id: "article_b".to_string(),
        url_hash: "hash_b".to_string(),
        title: article_2.raw.title.clone(),
        snippet: article_2.raw.snippet.clone(),
        source_domain: article_2.raw.source_domain.clone(),
        published_at: article_2.raw.published_at,
        media_count: 1,
        entity_set: HashSet::from(["ENT_KPK".to_string()]),
        sectors: article_2.slm.sectors.clone(),
        stance: article_2.slm.stance.clone(),
        kontribusi_pct: article_2.slm.scores.kontribusi_pct,
        konflik_pct: article_2.slm.scores.konflik_pct,
        keyword_evidence: article_2.slm.keyword_evidence.clone(),
        slm_json: "{}".to_string(),
    };
    println!(
        "combined_score: {:.4}",
        combined_score(
            &article_node_a,
            &article_node_b,
            cfg.temporal_decay_lambda,
            cfg.temporal_max_days
        )
    );

    let merged_entities = merge_canonical_ids(
        &[
            Entity {
                display: "PT Tambang".to_string(),
                canonical_id: "PT Tambang".to_string(),
            },
            Entity {
                display: "Tambang Tbk".to_string(),
                canonical_id: "Tambang Tbk".to_string(),
            },
        ],
        cfg.jaro_winkler_threshold,
    );
    println!("merge_canonical_ids: {} entity", merged_entities.len());

    let graph = build_graph(&[article_1, article_2, article_3], &cfg);
    println!("GraphState JSON:\n{}", graph_to_json(&graph));
    println!("Graph engine test passed");
    Ok(())
}
