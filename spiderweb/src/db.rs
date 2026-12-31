use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension};

use crate::config;

pub struct Db {
    pub conn: rusqlite::Connection,
}

#[derive(Debug, Clone)]
pub struct NewArticle {
    pub url_hash: String,
    pub simhash: i64,
    pub canonical_url: String,
    pub source_domain: String,
    pub title: String,
    pub snippet: String,
    pub published_at: i64,
    pub media_count: i64,
    pub slm_json: String,
}

#[derive(Debug, Clone)]
pub struct Article {
    pub url_hash: String,
    pub simhash: i64,
    pub canonical_url: String,
    pub source_domain: String,
    pub title: String,
    pub snippet: String,
    pub published_at: i64,
    pub media_count: i64,
    pub slm_json: String,
}

#[derive(Debug, Clone)]
pub struct CalibrationRule {
    pub term: String,
    pub polarity: String,
    pub weight_override: i64,
    pub updated_at: i64,
}

impl Db {
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        let conn = rusqlite::Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;",
        )?;

        let db = Self { conn };
        db.init_schema()?;
        db.seed_source_tiers()?;
        Ok(db)
    }

    pub fn init_schema(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS source_tiers (
                domain TEXT PRIMARY KEY,
                tier INTEGER NOT NULL,
                weight REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS articles (
                url_hash TEXT PRIMARY KEY,
                simhash INTEGER NOT NULL,
                canonical_url TEXT NOT NULL,
                source_domain TEXT NOT NULL,
                title TEXT NOT NULL,
                snippet TEXT NOT NULL,
                published_at INTEGER NOT NULL,
                media_count INTEGER DEFAULT 1,
                slm_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS ttl_cache (
                cache_key TEXT PRIMARY KEY,
                graph_payload TEXT NOT NULL,
                expires_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS calibration_rules (
                term TEXT PRIMARY KEY,
                polarity TEXT NOT NULL,
                weight_override INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
    }

    pub fn seed_source_tiers(&self) -> rusqlite::Result<()> {
        let mut statement = self.conn.prepare(
            "INSERT OR IGNORE INTO source_tiers (domain, tier, weight) VALUES (?, ?, ?)",
        )?;

        for domain in config::TIER1_DOMAINS {
            statement.execute(params![domain, 1, 1.5_f64])?;
        }
        for domain in config::TIER2_DOMAINS {
            statement.execute(params![domain, 2, 1.0_f64])?;
        }

        Ok(())
    }

    pub fn get_tier_weight(&self, domain: &str) -> rusqlite::Result<f64> {
        self.conn
            .query_row(
                "SELECT weight FROM source_tiers WHERE domain = ?",
                params![domain],
                |row| row.get(0),
            )
            .optional()
            .map(|weight| weight.unwrap_or(0.5))
    }

    pub fn insert_article(&self, article: &NewArticle) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO articles (
                url_hash, simhash, canonical_url, source_domain, title,
                snippet, published_at, media_count, slm_json
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                article.url_hash,
                article.simhash,
                article.canonical_url,
                article.source_domain,
                article.title,
                article.snippet,
                article.published_at,
                article.media_count,
                article.slm_json,
            ],
        )?;
        Ok(())
    }

    pub fn get_article(&self, url_hash: &str) -> rusqlite::Result<Option<Article>> {
        self.conn
            .query_row(
                "SELECT url_hash, simhash, canonical_url, source_domain, title,
                        snippet, published_at, media_count, slm_json
                 FROM articles WHERE url_hash = ?",
                params![url_hash],
                |row| {
                    Ok(Article {
                        url_hash: row.get(0)?,
                        simhash: row.get(1)?,
                        canonical_url: row.get(2)?,
                        source_domain: row.get(3)?,
                        title: row.get(4)?,
                        snippet: row.get(5)?,
                        published_at: row.get(6)?,
                        media_count: row.get(7)?,
                        slm_json: row.get(8)?,
                    })
                },
            )
            .optional()
    }

    pub fn get_ttl_cache(&self, cache_key: &str) -> rusqlite::Result<Option<String>> {
        let now = unix_timestamp();
        self.conn
            .query_row(
                "SELECT graph_payload FROM ttl_cache
                 WHERE cache_key = ? AND expires_at > ?",
                params![cache_key, now],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_ttl_cache(
        &self,
        cache_key: &str,
        payload: &str,
        ttl_secs: i64,
    ) -> rusqlite::Result<()> {
        let expires_at = unix_timestamp() + ttl_secs;
        self.conn.execute(
            "INSERT OR REPLACE INTO ttl_cache (cache_key, graph_payload, expires_at)
             VALUES (?, ?, ?)",
            params![cache_key, payload, expires_at],
        )?;
        Ok(())
    }

    pub fn insert_calibration_rule(
        &self,
        term: &str,
        polarity: &str,
        weight_override: i64,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO calibration_rules
             (term, polarity, weight_override, updated_at)
             VALUES (?, ?, ?, ?)",
            params![term, polarity, weight_override, unix_timestamp()],
        )?;
        Ok(())
    }

    pub fn get_calibration_rules(&self) -> rusqlite::Result<Vec<CalibrationRule>> {
        let mut statement = self.conn.prepare(
            "SELECT term, polarity, weight_override, updated_at
             FROM calibration_rules",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(CalibrationRule {
                term: row.get(0)?,
                polarity: row.get(1)?,
                weight_override: row.get(2)?,
                updated_at: row.get(3)?,
            })
        })?;

        rows.collect()
    }

    pub fn count_articles(&self) -> rusqlite::Result<usize> {
        self.conn
            .query_row("SELECT COUNT(*) FROM articles", [], |row| row.get(0))
    }
}

fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}
