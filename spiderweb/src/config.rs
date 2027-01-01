use std::env;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub bind_addr: String,
    pub sqlite_path: String,
    pub replay_buffer_path: String,
    pub errors_log_path: String,
    pub slm_base_url: String,
    pub slm_max_concurrency: usize,
    pub slm_timeout_secs: u64,
    pub crawl_timeout_secs: u64,
    pub max_articles_per_query: usize,
    pub simhash_max_hamming: u32,
    pub jaro_winkler_threshold: f64,
    pub default_edge_threshold: f32,
    pub top_k_edges_per_node: usize,
    pub ttl_cache_secs: i64,
}

impl AppConfig {
    pub fn from_env() -> Self {
        Self {
            bind_addr: env_or("SPIDERWEB_BIND_ADDR", "0.0.0.0:3000"),
            sqlite_path: env_or("SPIDERWEB_SQLITE_PATH", "data/db/spiderweb.db"),
            replay_buffer_path: env_or(
                "SPIDERWEB_REPLAY_BUFFER_PATH",
                "data/training/replay_buffer.jsonl",
            ),
            errors_log_path: env_or("SPIDERWEB_ERRORS_LOG_PATH", "data/logs/errors.log"),
            slm_base_url: env_or("SPIDERWEB_SLM_BASE_URL", "http://127.0.0.1:8080"),
            slm_max_concurrency: env_parse("SPIDERWEB_SLM_MAX_CONCURRENCY", 3),
            slm_timeout_secs: env_parse("SPIDERWEB_SLM_TIMEOUT_SECS", 15),
            crawl_timeout_secs: env_parse("SPIDERWEB_CRAWL_TIMEOUT_SECS", 5),
            max_articles_per_query: env_parse("SPIDERWEB_MAX_ARTICLES_PER_QUERY", 35),
            simhash_max_hamming: env_parse("SPIDERWEB_SIMHASH_MAX_HAMMING", 9),
            jaro_winkler_threshold: env_parse("SPIDERWEB_JARO_WINKLER_THRESHOLD", 0.88),
            default_edge_threshold: env_parse("SPIDERWEB_DEFAULT_EDGE_THRESHOLD", 0.55),
            top_k_edges_per_node: env_parse("SPIDERWEB_TOP_K_EDGES_PER_NODE", 3),
            ttl_cache_secs: env_parse("SPIDERWEB_TTL_CACHE_SECS", 1800),
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

pub const FALLBACK_LEXICON: &[(&str, &str, u8)] = &[
    ("sengketa", "CONFLICT", 85),
    ("gugatan", "CONFLICT", 80),
    ("korupsi", "CONFLICT", 95),
    ("tersangka", "CONFLICT", 90),
    ("pencemaran", "CONFLICT", 85),
    ("konflik", "CONFLICT", 85),
    ("pelanggaran", "CONFLICT", 80),
    ("kerugian", "CONFLICT", 75),
    ("investigasi", "CONFLICT", 70),
    ("demonstrasi", "CONFLICT", 70),
    ("indictment", "CONFLICT", 90),
    ("lawsuit", "CONFLICT", 80),
    ("fraud", "CONFLICT", 90),
    ("dispute", "CONFLICT", 80),
    ("scandal", "CONFLICT", 85),
    ("investasi", "CONTRIBUTION", 80),
    ("penyerapan tenaga kerja", "CONTRIBUTION", 85),
    ("hilirisasi", "CONTRIBUTION", 80),
    ("penghargaan", "CONTRIBUTION", 80),
    ("reboisasi", "CONTRIBUTION", 85),
    ("konservasi", "CONTRIBUTION", 85),
    ("pertumbuhan", "CONTRIBUTION", 75),
    ("inovasi", "CONTRIBUTION", 80),
    ("csr", "CONTRIBUTION", 75),
    ("bantuan", "CONTRIBUTION", 75),
    ("investment", "CONTRIBUTION", 80),
    ("sustainability", "CONTRIBUTION", 80),
    ("conservation", "CONTRIBUTION", 85),
    ("growth", "CONTRIBUTION", 75),
];

pub const FALLBACK_SECTORS: &[(&str, &[&str])] = &[
    ("E", &["saham", "investasi", "ekonomi", "tambang", "bisnis", "perdagangan", "emiten", "market", "economy", "mining"]),
    ("P", &["pemerintah", "kementerian", "regulasi", "kebijakan", "pengadilan", "hukum", "dpr", "court", "policy", "government"]),
    ("L", &["hutan", "pesisir", "limbah", "iklim", "ekosistem", "lahan", "mangrove", "environment", "climate", "forest"]),
    ("T", &["teknologi", "digital", "ai", "siber", "aplikasi", "data", "satelit", "technology", "cyber", "software"]),
];

pub const TIER1_DOMAINS: &[&str] = &[
    "kompas.com", "tempo.co", "antaranews.com", "reuters.com", "bloomberg.com", "bbc.com", "apnews.com", "aljazeera.com",
];
pub const TIER2_DOMAINS: &[&str] = &[
    "kontan.co.id", "bisnis.com", "cnnindonesia.com", "cnbcindonesia.com", "detik.com", "katadata.co.id",
];
