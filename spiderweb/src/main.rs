mod config;
mod db;

use config::AppConfig;
use db::Db;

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
    Ok(())
}
