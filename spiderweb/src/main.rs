mod config;
mod crawler;
mod db;
mod llm_http;
mod slm_client;
mod trace;

use config::AppConfig;
use crawler::crawl;
use llm_http::{load_active_profile, CompletionOptions};
use serde_json::json;
use slm_client::SlmClient;
use std::env;
use trace::RunTrace;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    // Cek untuk subcommand --test-transport
    let args: Vec<String> = env::args().collect();
    if args.len() > 1 && args[1] == "--test-transport" {
        return test_transport().await;
    }

    // Ambil query dari argumen CLI, fallback ke "jokowi memakan buah"
    let query = args.iter().skip(1).map(|s| s.as_str()).collect::<Vec<_>>().join(" ");
    let query = if query.trim().is_empty() {
        "jokowi memakan buah".to_string()
    } else {
        query.trim().to_string()
    };

    let global_sources = env::var("SPIDERWEB_GLOBAL_SOURCES")
        .map(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes"))
        .unwrap_or(false);

    let cfg = AppConfig::from_env();
    println!("Config loaded successfully");
    println!("  source_dir: {}", cfg.source_dir);
    println!("  result_dir: {}", cfg.result_dir);
    println!("  slm_base_url: {}", cfg.slm_base_url);
    println!("  global_sources: {}", global_sources);
    println!("  query: {}\n", query);

    if let Some(parent) = std::path::Path::new(&cfg.sqlite_path).parent() {
        std::fs::create_dir_all(parent)?;
    }

    let _db = db::Db::open(&cfg.sqlite_path)?;
    println!("DB opened at: {}", cfg.sqlite_path);

   let slm = SlmClient::new(
    &cfg.slm_base_url,
    cfg.slm_timeout_secs,
    &cfg.fallback_lexicon_path,
    &cfg.vocab_path,
    &cfg.slm_model,
);
    let slm_online = slm.check_health().await;
    println!("SLM health: {}\n", slm_online);

    // ── Buat run trace ──
    let tr = RunTrace::new(&cfg.source_dir, &cfg.result_dir, &query);
    println!("Run ID: {}", tr.run_id);
    println!("Source dir: {}", tr.source_dir.display());
    println!("Result dir: {}\n", tr.result_dir.display());

    tr.log("INFO", &format!("run started query=\"{}\" global={}", query, global_sources));

    // ── 1. Query Expansion ──
    tr.log("INFO", "calling SLM query_expansion_traced");
    let (expansion, exp_trace) = slm.query_expansion_traced(&query).await;

    tr.write_source("expansion.prompt.txt", &exp_trace.prompt);
    tr.write_source("expansion.raw.txt", &exp_trace.raw_text);

    let expansion_json = json!({
        "query": query,
        "source": exp_trace.source,
        "duration_ms": exp_trace.duration_ms,
        "error": exp_trace.error,
        "parsed": expansion,
    });
    tr.write_source(
        "expansion.json",
        &serde_json::to_string_pretty(&expansion_json).unwrap_or_default(),
    );

    tr.log(
        if exp_trace.source != "external" { "WARN" } else { "INFO" },
        &format!(
            "query_expansion done source={} duration_ms={} error={:?}",
            exp_trace.source, exp_trace.duration_ms, exp_trace.error
        ),
    );

    let is_fallback = exp_trace.source != "external";
    println!("Query expansion (source={}, fallback={}):", exp_trace.source, is_fallback);
    println!("{}\n", serde_json::to_string_pretty(&expansion)?);

    // ── 2. Crawl ──
    tr.log("INFO", "calling crawler::crawl");
    let crawl_result = crawl(&query, global_sources, &[], &cfg).await;

    let feeds_json: Vec<_> = crawl_result
        .feed_status
        .iter()
        .map(|f| {
            json!({
                "url": f.url,
                "ok": f.ok,
                "error": f.error,
                "duration_ms": f.duration_ms,
                "articles_count": f.articles_count,
            })
        })
        .collect();
    tr.write_source(
        "crawl_feeds.json",
        &serde_json::to_string_pretty(&feeds_json).unwrap_or_default(),
    );

    // Simpan artikel mentah dengan ID N-001, N-002, ...
    let raw_articles_json: Vec<_> = crawl_result
        .articles
        .iter()
        .enumerate()
        .map(|(i, a)| {
            json!({
                "id": format!("N-{:03}", i + 1),
                "title": a.title,
                "snippet": a.snippet,
                "link": a.link,
                "source_domain": a.source_domain,
                "published_at": a.published_at,
                "categories": a.categories,
            })
        })
        .collect();
    tr.write_source(
        "articles_raw.json",
        &serde_json::to_string_pretty(&raw_articles_json).unwrap_or_default(),
    );

    tr.log(
        "INFO",
        &format!(
            "crawl done fetched={} unique={} succeeded={} failed={}",
            crawl_result.total_fetched,
            crawl_result.total_unique,
            crawl_result.feeds_succeeded,
            crawl_result.feeds_failed
        ),
    );

    println!(
        "Crawl: fetched={} unique={} feeds_ok={} feeds_fail={}\n",
        crawl_result.total_fetched,
        crawl_result.total_unique,
        crawl_result.feeds_succeeded,
        crawl_result.feeds_failed
    );

    // ── 3. Ekstraksi per artikel ──
    let mut final_articles = Vec::new();
    let mut fallback_count = 0usize;

    for (i, raw) in crawl_result.articles.iter().enumerate() {
        let article_id = format!("N-{:03}", i + 1);
        tr.log(
            "INFO",
            &format!("SLM news_graph_extract_traced {} ({})", article_id, raw.link),
        );

        let (extract, trc) = slm
            .news_graph_extract_traced(&raw.title, &raw.snippet)
            .await;

        tr.write_article_trace(&article_id, "prompt.txt", &trc.prompt);
        tr.write_article_trace(&article_id, "raw.txt", &trc.raw_text);

        let trace_json = json!({
            "article_id": article_id,
            "title": raw.title,
            "link": raw.link,
            "source": trc.source,
            "duration_ms": trc.duration_ms,
            "error": trc.error,
            "parsed": extract,
        });
        tr.write_article_trace(
            &article_id,
            "json",
            &serde_json::to_string_pretty(&trace_json).unwrap_or_default(),
        );

        if trc.source != "external" {
            fallback_count += 1;
            tr.write_article_trace(
                &article_id,
                "fallback.txt",
                &format!(
                    "source={}\nerror={:?}\nduration_ms={}\n",
                    trc.source, trc.error, trc.duration_ms
                ),
            );
            tr.log(
                "WARN",
                &format!(
                    "{} used non-external source: {}",
                    article_id, trc.source
                ),
            );
        }

        let _is_fallback = trc.source != "external";
        final_articles.push(json!({
            "id": article_id,
            "title": raw.title,
            "url": raw.link,
            "source_domain": raw.source_domain,
            "published_at": raw.published_at,
            "source": trc.source,
            "extract": extract,
        }));
    }

    // ── 4. Tulis result ──
    tr.write_result(
        "articles.json",
        &serde_json::to_string_pretty(&final_articles).unwrap_or_default(),
    );

    let summary = json!({
        "run_id": tr.run_id,
        "query": query,
        "slm_online": slm_online,
        "total_articles": final_articles.len(),
        "fallback_articles": fallback_count,
        "expansion_source": exp_trace.source,
        "feeds_succeeded": crawl_result.feeds_succeeded,
        "feeds_failed": crawl_result.feeds_failed,
        "total_fetched": crawl_result.total_fetched,
        "total_unique": crawl_result.total_unique,
    });
    tr.write_result(
        "summary.json",
        &serde_json::to_string_pretty(&summary).unwrap_or_default(),
    );

    tr.log("INFO", "run finished");
    println!("Run finished. Trace files:");
    println!("  source: {}", tr.source_dir.display());
    println!("  result: {}", tr.result_dir.display());

    Ok(())
}

/// Test transport subcommand untuk debugging
async fn test_transport() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Load active profile
    let profile = load_active_profile("data/providers.json")
        .map_err(|e| {
            eprintln!("ERROR: {}", e);
            std::process::exit(1);
        })?;

    // 2. Buat LlmHttp dari profile
    let llm = llm_http::LlmHttp::from_profile(profile)
        .map_err(|e| {
            eprintln!("ERROR: {}", e);
            std::process::exit(1);
        })?;

    // 3. Buat test prompt
    let messages = vec![
        llm_http::ChatMessage {
            role: "system".to_string(),
            content: r#"Balas HANYA JSON: {"ok":true}"#.to_string(),
        },
        llm_http::ChatMessage {
            role: "user".to_string(),
            content: "ping".to_string(),
        },
    ];

    let opts = CompletionOptions {
        model: String::new(),
        temperature: 0.0,
        max_tokens: 16,
        json_schema: None,
        stop: vec![],
    };

    // 4. Panggil complete
    match llm.complete(messages, opts).await {
        Ok(result) => {
            println!("provider={}, model={}, duration_ms={}, content={}",
                result.provider,
                result.model,
                result.duration_ms,
                result.content
            );
            Ok(())
        }
        Err(e) => {
            eprintln!("ERROR: {}", e);
            std::process::exit(1);
        }
    }
}