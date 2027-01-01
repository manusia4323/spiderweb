mod config;
mod crawler;
mod db;
mod graph_engine;
mod slm_client;
mod state;

use axum::{
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use futures::{stream, Stream, StreamExt};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{convert::Infallible, net::SocketAddr, path::Path as FsPath};
use tokio::{fs::OpenOptions, io::AsyncWriteExt, sync::mpsc};
use tower_http::cors::CorsLayer;

use config::AppConfig;
use crawler::crawl;
use db::Db;
use graph_engine::{build_graph, graph_to_json, ArticleWithSlm};
use slm_client::SlmClient;
use state::AppState;

#[derive(RustEmbed)]
#[folder = "static/"]
struct StaticAssets;

#[derive(Debug, Deserialize)]
struct SearchRequest {
    query: String,
    #[serde(default, alias = "global")]
    global_sources: bool,
    #[serde(default)]
    custom_sources: Vec<String>,
    #[serde(default)]
    force_refresh: bool,
    #[serde(default)]
    edge_threshold: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct CalibrationRequest {
    news_id: String,
    corrected_stance: String,
    #[serde(default)]
    ideal_json: Option<Value>,
}

#[derive(Debug, Serialize)]
struct CalibrationResponse {
    ok: bool,
    news_id: String,
    corrected_stance: String,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
    sqlite: bool,
    llama_server: bool,
    articles: usize,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = AppConfig::from_env();
    if let Some(parent) = FsPath::new(&cfg.sqlite_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(parent) = FsPath::new(&cfg.replay_buffer_path).parent() {
        std::fs::create_dir_all(parent)?;
    }

    let db = Db::open(&cfg.sqlite_path)?;
    let slm = SlmClient::new(&cfg.slm_base_url, cfg.slm_timeout_secs);
    let bind_addr: SocketAddr = cfg.bind_addr.parse()?;
    let state = AppState::new(cfg, db, slm);

    let app = Router::new()
        .route("/", get(index))
        .route("/style.css", get(style_asset))
        .route("/app.js", get(app_asset))
        .route("/vendor/*path", get(vendor_asset))
        .route("/api/search/stream", post(search_stream))
        .route("/api/calibrate", post(calibrate))
        .route("/api/health", get(health))
        .layer(
            CorsLayer::new()
                .allow_origin(tower_http::cors::Any)
                .allow_methods([axum::http::Method::GET, axum::http::Method::POST]),
        )
        .with_state(state);

    tracing::info!(%bind_addr, "Spiderweb server listening");
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn index() -> Response {
    embedded_asset("index.html")
}

async fn style_asset() -> Response {
    embedded_asset("style.css")
}

async fn app_asset() -> Response {
    embedded_asset("app.js")
}

async fn vendor_asset(Path(path): Path<String>) -> Response {
    let normalized = path.trim_start_matches('/');
    if normalized.is_empty() || normalized.contains("..") {
        return StatusCode::NOT_FOUND.into_response();
    }
    embedded_asset(&format!("vendor/{normalized}"))
}

fn embedded_asset(path: &str) -> Response {
    match StaticAssets::get(path) {
        Some(asset) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let mut response = asset.data.into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime.as_ref())
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            response
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn search_stream(
    State(state): State<AppState>,
    Json(request): Json<SearchRequest>,
) -> Response {
    let permit = match state.search_semaphore.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => return StatusCode::TOO_MANY_REQUESTS.into_response(),
    };

    let query = request.query.trim().to_string();
    if query.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "query is required"})),
        )
            .into_response();
    }

    let threshold = request
        .edge_threshold
        .unwrap_or(state.cfg.default_edge_threshold)
        .clamp(0.30, 0.95);
    let mut custom_sources = request.custom_sources.clone();
    custom_sources.sort_unstable();
    let cache_key = cache_key(&query, request.global_sources, &custom_sources);

    let cached = if request.force_refresh {
        None
    } else {
        match state.db.lock().await.get_ttl_cache(&cache_key) {
            Ok(payload) => payload,
            Err(error) => {
                tracing::warn!(%error, "TTL cache lookup failed");
                None
            }
        }
    };

    if let Some(payload) = cached {
        drop(permit);
        let events = vec![sse_event(
            "graph_complete",
            json!({
                "graph": parse_json_or_string(&payload),
                "cached": true,
                "edge_threshold": threshold,
            }),
        )];
        return sse_response(stream::iter(events));
    }

    let (tx, rx) = mpsc::unbounded_channel::<SseMessage>();
    let worker_state = state.clone();
    tokio::spawn(async move {
        let _permit = permit;
        run_search(
            worker_state,
            request,
            custom_sources,
            threshold,
            cache_key,
            tx,
        )
        .await;
    });

    let stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|message| (message, rx))
    });
    sse_response(stream)
}

type SseMessage = Event;

fn sse_response<S>(stream: S) -> Response
where
    S: Stream<Item = Event> + Send + 'static,
{
    Sse::new(stream.map(Ok::<Event, Infallible>))
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn run_search(
    state: AppState,
    request: SearchRequest,
    custom_sources: Vec<String>,
    edge_threshold: f32,
    cache_key: String,
    tx: mpsc::UnboundedSender<SseMessage>,
) {
    let (expansion, expansion_fallback) =
        state.slm.query_expansion_or_fallback(&request.query).await;
    if !send_event(
        &tx,
        "expansion",
        json!({
            "query": request.query,
            "expansion": expansion,
            "fallback": expansion_fallback,
        }),
    ) {
        return;
    }

    let crawl_result = crawl(
        &request.query,
        request.global_sources,
        &custom_sources,
        &state.cfg,
    )
    .await;
    if crawl_result.feeds_failed > 0 {
        let _ = send_event(
            &tx,
            "error",
            json!({
                "kind": "rss",
                "message": format!("{} RSS feed(s) failed; continuing with available feeds", crawl_result.feeds_failed),
                "feeds_failed": crawl_result.feeds_failed,
            }),
        );
    }

    let mut article_graphs = Vec::with_capacity(crawl_result.articles.len());
    for raw in crawl_result.articles {
        let (extract, fallback) = state
            .slm
            .news_graph_extract_or_fallback(&raw.title, &raw.snippet)
            .await;
        let article = ArticleWithSlm { raw, slm: extract };
        if !send_event(
            &tx,
            "node_added",
            json!({
                "title": article.raw.title,
                "url": article.raw.link,
                "fallback": fallback,
            }),
        ) {
            return;
        }
        article_graphs.push(article);
    }

    let mut cfg = (*state.cfg).clone();
    cfg.default_edge_threshold = edge_threshold;
    let graph = build_graph(&article_graphs, &cfg);
    let payload = graph_to_json(&graph);

    if let Err(error) =
        state
            .db
            .lock()
            .await
            .set_ttl_cache(&cache_key, &payload, state.cfg.ttl_cache_secs)
    {
        tracing::warn!(%error, "failed to write TTL cache");
    }
    *state.graph.write().await = graph.clone();

    let _ = send_event(
        &tx,
        "graph_complete",
        json!({
            "graph": graph,
            "cached": false,
            "edge_threshold": edge_threshold,
        }),
    );
}

fn send_event(tx: &mpsc::UnboundedSender<SseMessage>, event: &str, data: Value) -> bool {
    tx.send(sse_event(event, data)).is_ok()
}

fn sse_event(event: &str, data: Value) -> Event {
    Event::default()
        .event(event)
        .json_data(data)
        .unwrap_or_else(|_| {
            Event::default()
                .event("error")
                .data("failed to serialize SSE event")
        })
}

fn cache_key(query: &str, global: bool, custom_sources: &[String]) -> String {
    let mut source_part = custom_sources.to_vec();
    source_part.sort_unstable();
    let input = format!("{query}\n{global}\n{}", source_part.join("\n"));
    blake3::hash(input.as_bytes()).to_hex().to_string()
}

fn parse_json_or_string(payload: &str) -> Value {
    serde_json::from_str(payload).unwrap_or_else(|_| Value::String(payload.to_string()))
}

async fn calibrate(
    State(state): State<AppState>,
    Json(request): Json<CalibrationRequest>,
) -> Response {
    let corrected_stance = request.corrected_stance.trim().to_ascii_uppercase();
    if !matches!(
        corrected_stance.as_str(),
        "KONTRIBUSI" | "KONFLIK" | "NETRAL"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "corrected_stance must be KONTRIBUSI, KONFLIK, or NETRAL"})),
        )
            .into_response();
    }

    let article = if let Ok(article) = state.db.lock().await.get_article(&request.news_id) {
        article
    } else {
        None
    };
    let (term, ideal_json) = match article {
        Some(article) => (
            article.title,
            serde_json::from_str::<Value>(&article.slm_json).unwrap_or(Value::Null),
        ),
        None => {
            let ideal = request.ideal_json.unwrap_or(Value::Null);
            let term = ideal
                .get("term")
                .and_then(Value::as_str)
                .unwrap_or(&request.news_id)
                .to_string();
            (term, ideal)
        }
    };

    if let Err(error) = state
        .db
        .lock()
        .await
        .insert_calibration_rule(&term, &corrected_stance, 0)
    {
        tracing::error!(%error, "failed to store calibration rule");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "failed to store calibration rule"})),
        )
            .into_response();
    }

    let replay = json!({
        "news_id": request.news_id,
        "corrected_stance": corrected_stance,
        "ideal_json": ideal_json,
        "term": term,
        "timestamp": chrono::Utc::now().timestamp(),
    });
    if let Err(error) = append_replay(&state.cfg.replay_buffer_path, &replay).await {
        tracing::error!(%error, "failed to append replay buffer");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "failed to append replay buffer"})),
        )
            .into_response();
    }

    Json(CalibrationResponse {
        ok: true,
        news_id: request.news_id,
        corrected_stance,
    })
    .into_response()
}

async fn append_replay(path: &str, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = FsPath::new(path).parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    let mut line = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    line.push(b'\n');
    file.write_all(&line).await
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let (sqlite, articles) = match state.db.lock().await.count_articles() {
        Ok(count) => (true, count),
        Err(error) => {
            tracing::warn!(%error, "SQLite health check failed");
            (false, 0)
        }
    };
    let llama_server = state.slm.check_health().await;
    let status = if sqlite { "ok" } else { "degraded" };
    (
        if sqlite {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(HealthResponse {
            status,
            sqlite,
            llama_server,
            articles,
        }),
    )
}
