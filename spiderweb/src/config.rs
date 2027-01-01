use std::env;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub bind_addr: String,
    pub sqlite_path: String,
    pub replay_buffer_path: String,
    pub slm_base_url: String,
    pub slm_max_concurrency: usize,
    pub slm_timeout_secs: u64,
    pub crawl_timeout_secs: u64,
    pub max_articles_per_query: usize,
    pub simhash_max_hamming: u32,
    pub jaro_winkler_threshold: f64,
    pub temporal_decay_lambda: f64,
    pub temporal_max_days: f64,
    pub default_edge_threshold: f32,
    pub top_k_edges_per_node: usize,
    pub ttl_cache_secs: i64,
    pub source_dir: String,
    pub result_dir: String,
    pub errors_log_path: String,
}

impl AppConfig {
    pub fn from_env() -> Self {
        Self {
            bind_addr: env_or("SPIDERWEB_BIND_ADDR", "0.0.0.0:3000"),
            sqlite_path: env_or("SPIDERWEB_SQLITE_PATH", "data/spiderweb.db"),
            replay_buffer_path: env_or(
                "SPIDERWEB_REPLAY_BUFFER_PATH",
                "data/replay_buffer.jsonl",
            ),
            slm_base_url: env_or("SPIDERWEB_SLM_BASE_URL", "http://127.0.0.1:8080"),
            slm_max_concurrency: env_parse("SPIDERWEB_SLM_MAX_CONCURRENCY", 3),
            slm_timeout_secs: env_parse("SPIDERWEB_SLM_TIMEOUT_SECS", 15),
            crawl_timeout_secs: env_parse("SPIDERWEB_CRAWL_TIMEOUT_SECS", 5),
            max_articles_per_query: env_parse("SPIDERWEB_MAX_ARTICLES_PER_QUERY", 35),
            simhash_max_hamming: env_parse("SPIDERWEB_SIMHASH_MAX_HAMMING", 9),
            jaro_winkler_threshold: env_parse("SPIDERWEB_JARO_WINKLER_THRESHOLD", 0.88),
            temporal_decay_lambda: env_parse("SPIDERWEB_TEMPORAL_DECAY_LAMBDA", 0.15),
            temporal_max_days: env_parse("SPIDERWEB_TEMPORAL_MAX_DAYS", 14.0),
            default_edge_threshold: env_parse("SPIDERWEB_DEFAULT_EDGE_THRESHOLD", 0.55),
            top_k_edges_per_node: env_parse("SPIDERWEB_TOP_K_EDGES_PER_NODE", 3),
            ttl_cache_secs: env_parse("SPIDERWEB_TTL_CACHE_SECS", 1800),
            source_dir: env_or("SPIDERWEB_SOURCE_DIR", "data/source"),
            result_dir: env_or("SPIDERWEB_RESULT_DIR", "data/result"),
            errors_log_path: env_or("SPIDERWEB_ERRORS_LOG_PATH", "data/logs/errors.log"),
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

// ─── FALLBACK LEXICON (30 entri: 15 KONFLIK + 15 KONTRIBUSI) ───
// Format: (term, polarity, score)
pub const FALLBACK_LEXICON: &[(&str, &str, u8)] = &[
    // KONFLIK
    ("sengketa", "KONFLIK", 85),
    ("gugatan", "KONFLIK", 80),
    ("korupsi", "KONFLIK", 95),
    ("tersangka", "KONFLIK", 90),
    ("pencemaran", "KONFLIK", 85),
    ("konflik", "KONFLIK", 85),
    ("pelanggaran", "KONFLIK", 80),
    ("kerugian", "KONFLIK", 75),
    ("investigasi", "KONFLIK", 70),
    ("demonstrasi", "KONFLIK", 70),
    ("indictment", "KONFLIK", 90),
    ("lawsuit", "KONFLIK", 80),
    ("fraud", "KONFLIK", 90),
    ("dispute", "KONFLIK", 80),
    ("scandal", "KONFLIK", 85),
    // KONTRIBUSI
    ("investasi", "KONTRIBUSI", 80),
    ("penyerapan tenaga kerja", "KONTRIBUSI", 85),
    ("hilirisasi", "KONTRIBUSI", 80),
    ("penghargaan", "KONTRIBUSI", 80),
    ("reboisasi", "KONTRIBUSI", 85),
    ("konservasi", "KONTRIBUSI", 85),
    ("pertumbuhan", "KONTRIBUSI", 75),
    ("inovasi", "KONTRIBUSI", 80),
    ("csr", "KONTRIBUSI", 75),
    ("bantuan", "KONTRIBUSI", 75),
    ("investment", "KONTRIBUSI", 80),
    ("sustainability", "KONTRIBUSI", 80),
    ("conservation", "KONTRIBUSI", 85),
    ("growth", "KONTRIBUSI", 75),
];

// ─── FALLBACK SECTORS (4 sektor, 10 kata kunci masing-masing) ───
pub const FALLBACK_SECTORS: &[(&str, &[&str])] = &[
    (
        "E",
        &[
            "saham",
            "investasi",
            "ekonomi",
            "tambang",
            "bisnis",
            "perdagangan",
            "emiten",
            "market",
            "economy",
            "mining",
        ],
    ),
    (
        "P",
        &[
            "pemerintah",
            "kementerian",
            "regulasi",
            "kebijakan",
            "pengadilan",
            "hukum",
            "dpr",
            "court",
            "policy",
            "government",
        ],
    ),
    (
        "L",
        &[
            "hutan",
            "pesisir",
            "limbah",
            "iklim",
            "ekosistem",
            "lahan",
            "mangrove",
            "environment",
            "climate",
            "forest",
        ],
    ),
    (
        "T",
        &[
            "teknologi",
            "digital",
            "ai",
            "siber",
            "aplikasi",
            "data",
            "satelit",
            "technology",
            "cyber",
            "software",
        ],
    ),
];

// ─── SOURCE TIER SEED ───
pub const TIER1_DOMAINS: &[&str] = &[
    "kompas.com",
    "tempo.co",
    "antaranews.com",
    "reuters.com",
    "bloomberg.com",
    "bbc.com",
    "apnews.com",
    "aljazeera.com",
];

pub const TIER2_DOMAINS: &[&str] = &[
    "kontan.co.id",
    "bisnis.com",
    "cnnindonesia.com",
    "cnbcindonesia.com",
    "detik.com",
    "katadata.co.id",
];