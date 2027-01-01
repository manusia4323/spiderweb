    mod trace;
mod config;
mod crawler;
mod db;
mod slm_client;

use config::AppConfig;
use crawler::{build_rss_urls, canonicalize_url, compute_simhash, crawl, is_ssrf_safe};
use db::Db;
use slm_client::{fallback_news_graph_extract, fallback_query_expansion, SlmClient};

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
    Ok(())
}
