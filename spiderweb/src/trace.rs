use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct RunTrace {
    pub run_id: String,
    pub source_dir: PathBuf,
    pub result_dir: PathBuf,
}

impl RunTrace {
    /// Buat run baru. run_id = <timestamp>_<slug>
    pub fn new(source_root: &str, result_root: &str, query: &str) -> Self {
        let run_id = new_run_id(query);
        let source_dir = Path::new(source_root).join(&run_id);
        let result_dir = Path::new(result_root).join(&run_id);

        let _ = fs::create_dir_all(&source_dir);
        let _ = fs::create_dir_all(result_dir.join("per_article"));
        let _ = fs::create_dir_all(&result_dir);

        Self {
            run_id,
            source_dir,
            result_dir,
        }
    }

    /// Tulis file mentah di source/<run_id>/<name>
    pub fn write_source(&self, name: &str, content: &str) {
        let path = self.source_dir.join(name);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, content);
    }

    /// Tulis file hasil di result/<run_id>/<name>
    pub fn write_result(&self, name: &str, content: &str) {
        let path = self.result_dir.join(name);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, content);
    }

    /// Tulis jejak per artikel di source/<run_id>/per_article/<article_id>.<kind>
    pub fn write_article_trace(&self, article_id: &str, kind: &str, content: &str) {
        let path = self
            .source_dir
            .join("per_article")
            .join(format!("{article_id}.{kind}"));
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, content);
    }

    /// Append log kronologis ke source/<run_id>/run.log
    pub fn log(&self, level: &str, message: &str) {
        let path = self.source_dir.join("run.log");
        let ts = utc_timestamp();
        let line = format!("{} [{}] {}\n", ts, level, message);
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

pub fn new_run_id(query: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // format sederhana: 20270101T120000Z
    let stamp = format_epoch(ts);
    let slug = slugify(query);
    if slug.is_empty() {
        format!("{}_{}", stamp, "query")
    } else {
        format!("{}_{}", stamp, slug)
    }
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('_');
            prev_dash = true;
        }
    }
    out.trim_matches('_').chars().take(40).collect()
}

fn format_epoch(epoch_secs: u64) -> String {
    // Konversi manual ke YYYYMMDDTHHMMSSZ tanpa crate chrono (agar minimal)
    // Cukup pendekatan: pakai detik UTC via algoritma hari.
    let secs_per_day = 86400u64;
    let days = epoch_secs / secs_per_day;
    let rem = epoch_secs % secs_per_day;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", y, m, d, hh, mm, ss)
}

/// Howard Hinnant's algorithm for converting days since epoch to Y/M/D
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_epoch(secs)
}