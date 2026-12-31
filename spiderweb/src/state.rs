use std::sync::Arc;

use tokio::sync::{RwLock, Semaphore};

use crate::config::AppConfig;
use crate::db::Db;
use crate::graph_engine::GraphState;
use crate::slm_client::SlmClient;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<AppConfig>,
    pub db: Arc<tokio::sync::Mutex<Db>>,
    pub slm: Arc<SlmClient>,
    pub graph: Arc<RwLock<GraphState>>,
    pub search_semaphore: Arc<Semaphore>,
}

impl AppState {
    pub fn new(cfg: AppConfig, db: Db, slm: SlmClient) -> Self {
        Self {
            cfg: Arc::new(cfg),
            db: Arc::new(tokio::sync::Mutex::new(db)),
            slm: Arc::new(slm),
            graph: Arc::new(RwLock::new(GraphState::default())),
            search_semaphore: Arc::new(Semaphore::new(10)),
        }
    }
}
