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
        sse::{Event, KeepAlive},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use futures::{stream, Stream, StreamExt};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, convert::Infallible, net::SocketAddr, path::Path as FsPath};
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

#[derive(Debug, Deserialize)]
struct CancelRequest { search_id: String }

#[derive(Debug, Serialize)]
struct LogsResponse { logs: Vec<state::LogEntry>, count: usize }

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = AppConfig::from_env();
    if let Some(parent) = FsPath::new(&cfg.sqlite_path).parent() { std::fs::create_dir_all(parent)?; }
    if let Some(parent) = FsPath::new(&cfg.replay_buffer_path).parent() { std::fs::create_dir_all(parent)?; }
    if let Some(parent) = FsPath::new(&cfg.errors_log_path).parent() { std::fs::create_dir_all(parent)?; }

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
        .route("/api/search/cancel", post(cancel_search))
        .route("/api/calibrate", post(calibrate))
        .route("/api/logs", get(get_logs).delete(delete_logs))
        .route("/api/health", get(health))
        .layer(
            CorsLayer::new()
                .allow_origin(tower_http::cors::Any)
                .allow_methods([axum::http::Method::GET, axum::http::Method::POST, axum::http::Method::DELETE]),
        )
        .with_state(state);

    tracing::info!(%bind_addr, "Spiderweb server listening");
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn index() -> Response { embedded_asset("index.html") }
async fn style_asset() -> Response { embedded_asset("style.css") }
async fn app_asset() -> Response { embedded_asset("app.js") }
async fn vendor_asset(Path(path): Path<String>) -> Response {
    let normalized = path.trim_start_matches('/');
    if normalized.is_empty() || normalized.contains("..") { return StatusCode::NOT_FOUND.into_response(); }
    embedded_asset(&format!("vendor/{normalized}"))
}
fn embedded_asset(path: &str) -> Response {
    if let Some(asset) = StaticAssets::get(path) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let mut response = asset.data.into_response();
        response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")));
        response
    } else { StatusCode::NOT_FOUND.into_response() }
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
    if query.is_empty() { return (StatusCode::BAD_REQUEST, Json(json!({"error": "query is required"}))).into_response(); }

    let threshold = request.edge_threshold.unwrap_or(state.cfg.default_edge_threshold).clamp(0.30, 0.95);
    let mut custom_sources = request.custom_sources.clone();
    custom_sources.sort_unstable();
    let cache_key = cache_key(&query, request.global_sources, &custom_sources);

    let cached = if request.force_refresh { None } else { state.db.lock().await.get_ttl_cache(&cache_key).unwrap_or(None) };
    if let Some(payload) = cached {
        drop(permit);
        let events = vec![sse_event("graph_complete", json!({"graph": parse_json_or_string(&payload), "cached": true, "edge_threshold": threshold}))];
        return sse_response(stream::iter(events));
    }

    let (tx, rx) = mpsc::unbounded_channel::<SseMessage>();
    let worker_state = state.clone(); let tx2 = tx.clone();
    tokio::spawn(async move { run_search(worker_state, request, custom_sources, threshold, cache_key, tx2).await; });
    let stream = stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|message| (message, rx)) });
    sse_response(stream)
}

type SseMessage = Event;
fn sse_response<S>(stream: S) -> Response where S: Stream<Item = Event> + Send + 'static {
    use axum::response::sse::Sse;
    Sse::new(stream.map(Ok::<Event, Infallible>)).keep_alive(KeepAlive::default()).into_response()
}

async fn run_search(
    state: AppState,
    request: SearchRequest,
    custom_sources: Vec<String>,
    edge_threshold: f32,
    cache_key: String,
    tx: mpsc::UnboundedSender<SseMessage>,
) {
    let (expansion, fallback) = state.slm.query_expansion_or_fallback(&request.query).await;
    if !send_event(&tx, "expansion", json!({"query": request.query, "expansion": expansion, "fallback": fallback})) { return; }

    let crawl_result = crawl(&request.query, request.global_sources, &custom_sources, &state.cfg).await;
    if crawl_result.feeds_failed > 0 {
        let _ = send_event(&tx, "error", json!({"kind": "rss", "message": format!("{} RSS feed(s) failed", crawl_result.feeds_failed), "feeds_failed": crawl_result.feeds_failed}));
    }

    let mut articles = Vec::new();
    let mut source_tiers = HashMap::new();
    {
        let db_lock = state.db.lock().await;
        source_tiers = db_lock.get_source_tiers().unwrap_or_default();
        for raw in crawl_result.articles {
            let (extract, fb) = state.slm.news_graph_extract_or_fallback(&raw.title, &raw.snippet).await;
            articles.push(ArticleWithSlm { raw, slm: extract });
            if !send_event(&tx, "node_added", json!({"title": articles.last().unwrap().raw.title, "url": articles.last().unwrap().raw.link, "fallback": fb})) { return; }
        }
    }

    let calibration_rules = state.db.lock().await.get_calibration_rules().unwrap_or_default();
    let graph = build_graph(&request.query, &articles, &calibration_rules, &source_tiers, edge_threshold);
    let payload = graph_to_json(&graph);

    if let Err(error) = state.db.lock().await.set_ttl_cache(&cache_key, &payload, state.cfg.ttl_cache_secs) {
        tracing::warn!(%error, "failed to write TTL cache");
    }
    *state.graph.write().await = graph.clone();

    let _ = send_event(&tx, "graph_complete", json!({"graph": graph, "cached": false, "edge_threshold": edge_threshold}));
}

fn send_event(tx: &mpsc::UnboundedSender<SseMessage>, event: &str, data: Value) -> bool { tx.send(sse_event(event, data)).is_ok() }
fn sse_event(event: &str, data: Value) -> Event {
    Event::default().event(event).json_data(data).unwrap_or_else(|_| Event::default().event("error").data("Failed to serialize SSE event"))
}
fn cache_key(query: &str, global: bool, custom_sources: &[String]) -> String {
    let mut source_part = custom_sources.to_vec(); source_part.sort_unstable();
    blake3::hash(format!("{query}\n{global}\n{}", source_part.join("\n")).as_bytes()).to_hex().to_string()
}
fn parse_json_or_string(payload: &str) -> Value { serde_json::from_str(payload).unwrap_or_else(|_| Value::String(payload.to_string())) }

async fn cancel_search(State(state): State<AppState>, Json(req): Json<CancelRequest>) -> Response {
    (StatusCode::OK, Json(json!({"cancelled": false}))).into_response()
}

async fn get_logs(State(state): State<AppState>) -> impl IntoResponse {
    let logs = state.logs.lock().await;
    (StatusCode::OK, Json(LogsResponse { logs: logs.iter().cloned().collect(), count: logs.len() }))
}
async fn delete_logs(State(state): State<AppState>) -> Response { state.clear_logs().await; (StatusCode::OK, Json(json!({"cleared": true}))).into_response() }

async fn calibrate(
    State(state): State<AppState>,
    Json(request): Json<CalibrationRequest>,
) -> Response {
    let corrected = request.corrected_stance.trim().to_ascii_uppercase();
    if !matches!(corrected.as_str(), "CONTRIBUTION" | "CONFLICT" | "NEUTRAL") {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "corrected_stance must be CONTRIBUTION, CONFLICT, or NEUTRAL"}))).into_response();
    }

    let article = state.db.lock().await.get_article(&request.news_id).unwrap_or(None);
    let (term, ideal) = match article {
        Some(a) => (a.title, serde_json::from_str::<Value>(&a.slm_json).unwrap_or(Value::Null)),
        None => {
            let ideal = request.ideal_json.unwrap_or(Value::Null);
            let term = ideal.get("term").and_then(Value::as_str).unwrap_or(&request.news_id).to_string();
            (term, ideal)
        }
    };

    if let Err(error) = state.db.lock().await.insert_calibration_rule(&term, &corrected, 0) {
        tracing::error!(%error, "failed to store calibration rule");
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "failed to store calibration rule"}))).into_response();
    }

    let replay = json!({"news_id": request.news_id, "corrected_stance": corrected, "ideal_json": ideal, "term": term, "timestamp": chrono::Utc::now().timestamp()});
    if let Err(error) = append_replay(&state.cfg.replay_buffer_path, &replay).await {
        tracing::error!(%error, "failed to append replay buffer");
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "failed to append replay buffer"}))).into_response();
    }

    Json(state::CalibrationResponse { ok: true, news_id: request.news_id, corrected_stance: corrected }).into_response()
}

async fn append_replay(path: &str, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = FsPath::new(path).parent() { tokio::fs::create_dir_all(parent).await?; }
    let mut file = OpenOptions::new().create(true).append(true).open(path).await?;
    let mut line = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    line.push(b'\n');
    file.write_all(&line).await
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let (sqlite, articles) = match state.db.lock().await.count_articles() { Ok(count) => (true, count), Err(error) => { tracing::warn!(%error, "SQLite health check failed"); (false, 0) } };
    let server = state.slm.check_health().await;
    let status = if sqlite { "ok" } else { "degraded" };
    (StatusCode::OK, Json(HealthResponse { status, sqlite, llama_server: server, articles }))
}