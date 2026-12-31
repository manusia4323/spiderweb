mod config;

use config::AppConfig;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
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
}