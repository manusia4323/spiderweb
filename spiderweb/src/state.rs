use std::{collections::{HashMap, VecDeque}, fs::OpenOptions, io::Write, sync::Arc};
use tokio::sync::{Mutex, RwLock, Semaphore};
use serde::Serialize;

use crate::config::AppConfig;
use crate::db::Db;
use crate::graph_engine::GraphState;
use crate::slm_client::SlmClient;

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: String,
    pub module: String,
    pub code: String,
    pub message: String,
}

impl LogEntry { pub fn line(&self) -> String { format!("[{}] [{}] [{}] [{}] {}", self.timestamp, self.level, self.module, self.code, self.message) } }

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<AppConfig>,
    pub db: Arc<tokio::sync::Mutex<Db>>,
    pub slm: Arc<SlmClient>,
    pub graph: Arc<RwLock<GraphState>>,
    pub search_semaphore: Arc<Semaphore>,
    pub logs: Arc<tokio::sync::Mutex<VecDeque<LogEntry>>>,
    pub search_handles: Arc<tokio::sync::Mutex<HashMap<String, tokio::sync::futures::AbortHandle>>>,
}

impl AppState {
    pub fn new(cfg: AppConfig, db: Db, slm: SlmClient) -> Self {
        Self { cfg: Arc::new(cfg), db: Arc::new(tokio::sync::Mutex::new(db)), slm: Arc::new(slm), graph: Arc::new(RwLock::new(GraphState::default())), search_semaphore: Arc::new(Semaphore::new(10)), logs: Arc::new(tokio::sync::Mutex::new(VecDeque::with_capacity(200))), search_handles: Arc::new(tokio::sync::Mutex::new(HashMap::new())) }
    }

    pub async fn log(&self, level: &str, module: &str, code: &str, message: impl Into<String>) {
        let entry = LogEntry { timestamp: chrono::Local::now().format("%H:%M:%S").to_string(), level: level.into(), module: module.into(), code: code.into(), message: message.into() };
        if level == "ERROR" {
            if let Some(parent) = std::path::Path::new(&self.cfg.errors_log_path).parent() { let _ = std::fs::create_dir_all(parent); }
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.cfg.errors_log_path) { let _ = writeln!(file, "{}", entry.line()); }
        }
        let mut logs = self.logs.lock().await;
        if logs.len() == 200 { logs.pop_front(); }
        logs.push_back(entry);
    }

    pub async fn clear_logs(&self) { self.logs.lock().await.clear(); }
}