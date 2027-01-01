# Spiderweb OSINT

> **README sementara — dibuat pada 2026-12-31**
>
> Dokumen ini adalah handoff untuk AI/developer berikutnya yang memulai dari nol. Baca seluruh bagian ini sebelum mengubah kode.

## 1. Ringkasan proyek

`spiderweb-osint` adalah fondasi aplikasi OSINT berbasis Rust. Target akhirnya adalah mengumpulkan berita dari beberapa sumber, mengekstrak informasi dengan SLM, menyimpan data ke SQLite, lalu membangun graph berita dan antarmuka web.

**Status saat ini:** fondasi sampai Pondasi 5 sudah dibuat, tetapi graph engine, HTTP server aplikasi, dan frontend belum dibuat.

Komponen yang sudah tersedia:

- konfigurasi melalui environment variable;
- SQLite dengan WAL, schema, source-tier, artikel, cache TTL, dan calibration rules;
- HTTP client untuk `llama-server`/SLM;
- fallback rule-based jika SLM tidak tersedia atau mengembalikan JSON cacat;
- RSS/Atom crawler tanpa mengambil HTML artikel;
- URL canonicalization;
- deduplikasi URL dengan BLAKE3;
- deduplikasi konten dengan SimHash;
- validasi dasar SSRF untuk URL feed;
- smoke test di `main.rs`.

Komponen yang **belum** ada:

- `graph_engine.rs`;
- frontend;
- route Axum dan WebSocket aplikasi;
- pipeline penuh crawler → SLM → database → graph;
- unit/integration test yang sebenarnya; saat ini `cargo test` menjalankan 0 test.

---

## 2. Struktur folder dan file

Struktur yang relevan saat ini:

```text
spiderweb/
├── Cargo.toml
├── Cargo.lock
├── README.md
├── data/
│   └── spiderweb.db
└── src/
    ├── main.rs
    ├── config.rs
    ├── db.rs
    ├── slm_client.rs
    └── crawler.rs
```

Selain itu, `target/` akan dibuat Cargo ketika melakukan build. Folder tersebut berisi artefak kompilasi dan tidak boleh dimasukkan ke commit fitur.

### `Cargo.toml`

Manifest package Rust.

- Nama package: `spiderweb-osint`.
- Versi: `0.1.0`.
- Edition: Rust 2021.
- Binary utama bernama `spiderweb-osint`, dengan entry point `src/main.rs`.

Dependency utama:

| Dependency | Peran |
|---|---|
| `tokio` | runtime async |
| `axum`, `tower`, `tower-http` | fondasi HTTP server dan WebSocket untuk tahap berikutnya |
| `reqwest` + Rustls | HTTP client untuk SLM dan RSS feed |
| `serde`, `serde_json` | serialisasi/deserialisasi JSON |
| `quick-xml` | parsing RSS/Atom |
| `url` | parsing dan canonicalization URL |
| `blake3` | hash URL canonical |
| `simhash` | dependency SimHash yang tersedia, walaupun implementasi crawler saat ini manual |
| `strsim` | fondasi similarity tahap berikutnya |
| `petgraph` | fondasi graph engine tahap berikutnya |
| `rusqlite` dengan fitur `bundled` | SQLite tanpa dependency SQLite sistem |
| `tracing`, `tracing-subscriber` | logging |
| `rust-embed`, `mime_guess` | fondasi asset/frontend tahap berikutnya |
| `futures` | `join_all` untuk fetch feed paralel |
| `chrono` | parsing timestamp RSS/Atom |
| `regex` | tersedia untuk ekstraksi tahap berikutnya |
| `dotenvy` | membaca file `.env` bila ada |

Dev dependency `wiremock` dan `tokio-test` tersedia untuk test HTTP/async yang akan ditambahkan berikutnya.

`Cargo.lock` mengunci versi dependency. File ini harus dipertahankan dan diperbarui oleh Cargo jika dependency berubah.

### `src/config.rs`

Mendefinisikan konfigurasi aplikasi dan data fallback bersama.

#### `AppConfig`

`AppConfig::from_env()` membaca environment variable dan memakai default berikut:

| Field | Environment variable | Default |
|---|---|---|
| `bind_addr` | `SPIDERWEB_BIND_ADDR` | `0.0.0.0:3000` |
| `sqlite_path` | `SPIDERWEB_SQLITE_PATH` | `data/spiderweb.db` |
| `replay_buffer_path` | `SPIDERWEB_REPLAY_BUFFER_PATH` | `data/replay_buffer.jsonl` |
| `slm_base_url` | `SPIDERWEB_SLM_BASE_URL` | `http://127.0.0.1:8080` |
| `slm_max_concurrency` | `SPIDERWEB_SLM_MAX_CONCURRENCY` | `3` |
| `slm_timeout_secs` | `SPIDERWEB_SLM_TIMEOUT_SECS` | `15` |
| `crawl_timeout_secs` | `SPIDERWEB_CRAWL_TIMEOUT_SECS` | `5` |
| `max_articles_per_query` | `SPIDERWEB_MAX_ARTICLES_PER_QUERY` | `35` |
| `simhash_max_hamming` | `SPIDERWEB_SIMHASH_MAX_HAMMING` | `9` |
| `jaro_winkler_threshold` | `SPIDERWEB_JARO_WINKLER_THRESHOLD` | `0.88` |
| `temporal_decay_lambda` | `SPIDERWEB_TEMPORAL_DECAY_LAMBDA` | `0.15` |
| `temporal_max_days` | `SPIDERWEB_TEMPORAL_MAX_DAYS` | `14.0` |
| `default_edge_threshold` | `SPIDERWEB_DEFAULT_EDGE_THRESHOLD` | `0.55` |
| `top_k_edges_per_node` | `SPIDERWEB_TOP_K_EDGES_PER_NODE` | `3` |
| `ttl_cache_secs` | `SPIDERWEB_TTL_CACHE_SECS` | `1800` |

Parsing environment variable bersifat toleran: jika variable tidak ada atau gagal diparse, default digunakan.

#### Fallback data

- `FALLBACK_LEXICON`: 30 istilah konflik/kontribusi dengan skor.
- `FALLBACK_SECTORS`: keyword untuk empat sektor:
  - `E` — ekonomi;
  - `P` — politik/kebijakan;
  - `L` — lingkungan;
  - `T` — teknologi.
- `TIER1_DOMAINS`: sumber prioritas tinggi.
- `TIER2_DOMAINS`: sumber prioritas kedua.

File ini adalah fondasi konfigurasi bersama. Jangan mengubahnya hanya untuk menambahkan fitur crawler atau DB tanpa alasan yang jelas.

### `src/db.rs`

Lapisan SQLite.

`Db::open(path)`:

1. membuka database;
2. mengaktifkan WAL;
3. mengaktifkan foreign keys;
4. memakai `synchronous = NORMAL`;
5. membuat schema;
6. menanam source-tier awal.

Pembuatan parent directory dilakukan oleh `main.rs` sebelum `Db::open` dipanggil.

Schema yang dibuat:

```text
source_tiers
├── domain TEXT PRIMARY KEY
├── tier INTEGER NOT NULL
└── weight REAL NOT NULL

articles
├── url_hash TEXT PRIMARY KEY
├── simhash INTEGER NOT NULL
├── canonical_url TEXT NOT NULL
├── source_domain TEXT NOT NULL
├── title TEXT NOT NULL
├── snippet TEXT NOT NULL
├── published_at INTEGER NOT NULL
├── media_count INTEGER DEFAULT 1
└── slm_json TEXT NOT NULL

ttl_cache
├── cache_key TEXT PRIMARY KEY
├── graph_payload TEXT NOT NULL
└── expires_at INTEGER NOT NULL

calibration_rules
├── term TEXT PRIMARY KEY
├── polarity TEXT NOT NULL
├── weight_override INTEGER NOT NULL
└── updated_at INTEGER NOT NULL
```

API utama:

- `Db::open`
- `init_schema`
- `seed_source_tiers`
- `get_tier_weight`
- `insert_article`
- `get_article`
- `get_ttl_cache`
- `set_ttl_cache`
- `insert_calibration_rule`
- `get_calibration_rules`
- `count_articles`

Semua query memakai parameter binding `rusqlite::params!`; jangan menambahkan string interpolation untuk input user.

### `src/slm_client.rs`

Client async untuk SLM pada endpoint `llama-server`.

`SlmClient::new(base_url, timeout_secs)` membuat `reqwest::Client` dengan timeout konfigurasi.

API public:

- `check_health()` — GET `/health` dengan timeout khusus 2 detik;
- `query_expansion(query)` — POST `/completion` dengan schema query expansion;
- `news_graph_extract(title, snippet)` — POST `/completion` dengan schema ekstraksi graph;
- `query_expansion_or_fallback`;
- `news_graph_extract_or_fallback`.

Schema query expansion menghasilkan:

```json
{
  "primary_keywords": [],
  "contextual_queries": [],
  "negative_keywords": []
}
```

Schema news graph menghasilkan entities, affiliations, sectors, stance, scores, dan keyword evidence. Nilai stance yang diharapkan adalah `KONTRIBUSI`, `KONFLIK`, atau `NETRAL`; sektor adalah `E`, `P`, `L`, atau `T`.

Jika request gagal, status HTTP gagal, atau JSON tidak valid:

- error dicatat dengan `tracing::warn!` oleh wrapper fallback;
- parser mencoba mengambil substring dari `{` terluar sampai `}` terluar;
- jika tetap gagal, fallback rule-based dipakai.

Fallback memakai `FALLBACK_SECTORS` dan `FALLBACK_LEXICON` dari `config.rs`. Dengan demikian aplikasi tetap bisa berjalan tanpa `llama-server` di `127.0.0.1:8080`.

### `src/crawler.rs`

Crawler RSS/Atom yang tidak mengambil HTML halaman artikel.

#### Tipe data

`RawArticle`:

- `title`
- `snippet`
- `link`
- `published_at` sebagai Unix timestamp
- `source_domain`
- `categories`

`CrawlResult`:

- `articles`
- `total_fetched`
- `total_unique`
- `feeds_succeeded`
- `feeds_failed`

`DedupArticle` bersifat internal. Selain data artikel, ia menyimpan `url_hash`, SimHash, dan `media_count` selama proses dedup.

#### Daftar feed

`build_rss_urls(query, global_sources, custom_sources)`:

- selalu menambahkan lima feed nasional:
  1. Google News Indonesia query;
  2. Tempo nasional;
  3. Tempo bisnis;
  4. Antara top news;
  5. CNBC Indonesia news.
- jika `global_sources == true`, menambahkan BBC World dan Al Jazeera;
- custom source berupa URL HTTP/HTTPS aman ditambahkan langsung;
- custom source berupa domain biasa diubah menjadi Google News query `site:domain query`;
- custom URL yang gagal SSRF validation dilewati dan diberi warning.

Lima URL nasional dan dua URL global menghasilkan tujuh URL. Dengan satu custom source, smoke test menghasilkan delapan URL.

#### SSRF

`is_ssrf_safe` hanya menerima `http` dan `https`, menolak host kosong serta `localhost`, dan menolak alamat:

- IPv4 loopback;
- IPv4 private;
- IPv4 link-local;
- IPv4 unspecified;
- CGNAT `100.64.0.0/10`;
- IPv6 loopback;
- IPv6 link-local;
- IPv6 unspecified;
- IPv6 unique-local `fc00::/7`;
- IPv4-mapped IPv6 yang private, loopback, atau link-local.

**Catatan keamanan untuk tahap berikutnya:** hostname biasa belum di-resolve dan tidak dipin ke IP aman. Artinya validasi saat ini belum sepenuhnya melindungi dari DNS rebinding atau hostname publik yang kemudian resolve ke jaringan internal. Hardening berikutnya perlu DNS resolution terkontrol, validasi setiap alamat hasil resolve, dan proteksi redirect.

#### Canonical URL

`canonicalize_url`:

- mem-parse URL;
- membuang parameter tracking:
  - semua `utm_*`;
  - `fbclid`;
  - `gclid`;
  - `ref`;
  - `source`;
  - `campaign`;
- mengurutkan parameter query yang tersisa;
- mempertahankan URL asli jika parsing gagal.

Contoh:

```text
https://example.com/news?utm_source=fb&fbclid=abc&id=123
→ https://example.com/news?id=123
```

#### SimHash dan dedup

`compute_simhash(title, snippet)` menggabungkan title dan snippet, memecahnya menjadi token whitespace, lalu memakai digest BLAKE3 token untuk membentuk hash 64-bit.

`hamming_distance(a, b)` menghitung jumlah bit berbeda.

`crawl` melakukan dua lapis dedup:

1. URL canonical di-hash dengan BLAKE3;
2. artikel berbeda URL digabung jika Hamming distance SimHash `<= cfg.simhash_max_hamming`.

Saat artikel digabung, `media_count` internal dinaikkan. Saat ini `RawArticle` tidak mengekspos `media_count`, sehingga tahap persistence berikutnya perlu memutuskan bagaimana nilai tersebut disimpan ke tabel `articles`.

#### Fetch dan crawl

`fetch_feed`:

- menolak URL yang gagal SSRF;
- melakukan GET dengan `reqwest`;
- memeriksa HTTP status;
- membaca body XML;
- parsing RSS 2.0 dan Atom.

Parser mengambil title, snippet/description/summary/content, link, tanggal publikasi, dan category. Tanggal mencoba RFC3339, RFC2822, dan format dasar `YYYY-MM-DD HH:MM:SS`.

`crawl`:

- memakai timeout per feed dari `cfg.crawl_timeout_secs`;
- menggunakan `futures::future::join_all`, jadi feed di-fetch paralel;
- menghitung feed berhasil/gagal;
- memberi `tracing::warn!` untuk feed yang gagal dan melanjutkan feed lain;
- membatasi hasil unique dengan `cfg.max_articles_per_query`.

#### Source tier

`source_tier_weight(domain)` memberi bobot helper:

- Tier 1: `1.0`;
- Tier 2: `0.8`;
- domain lain: `0.5`.

Helper ini belum dipakai oleh `crawl`, dan belum mengambil weight langsung dari SQLite. DB saat ini menyimpan weight Tier 1 `1.5` dan Tier 2 `1.0`, sehingga ada perbedaan konsep yang harus diselesaikan sebelum ranking produksi dibuat. Jangan menganggap helper crawler sebagai sumber kebenaran final.

### `src/main.rs`

Saat ini `main.rs` adalah executable smoke test, bukan server aplikasi.

Urutan kerjanya:

1. membaca `.env` jika tersedia;
2. menginisialisasi tracing;
3. membaca `AppConfig`;
4. membuat parent directory SQLite;
5. membuka DB dan mencetak verifikasi source tiers;
6. menjalankan health check SLM;
7. mencoba query expansion dan news graph extraction dengan fallback;
8. menguji daftar RSS, SSRF, canonicalization, dan SimHash;
9. menjalankan crawl query `epstein`;
10. mencetak hasil dan `Crawler test passed`.

`main` mengembalikan `Result`, sehingga error setup/database utama dipropagate dengan `?`. Network error SLM dan crawler ditangani oleh masing-masing fallback/isolasi.

### `data/`

Folder runtime untuk data lokal.

- `data/spiderweb.db` adalah SQLite database yang dibuat/diperbarui ketika binary berjalan.
- `data/replay_buffer.jsonl` adalah path konfigurasi untuk fitur replay buffer yang belum diimplementasikan.

Jangan menganggap database runtime sebagai source code. Saat debugging schema, gunakan SQLite read-only atau salin database terlebih dahulu.

### `target/`

Artefak hasil Cargo build. Isinya dapat berubah setiap kali `cargo build` atau `cargo test` dijalankan. Jangan commit folder ini.

---

## 3. Cara menjalankan dari nol

Pastikan Rust/Cargo tersedia, lalu dari root proyek:

```bash
cargo build --release
cargo test --release
cargo run --release
```

Binary hasil release:

```bash
./target/release/spiderweb-osint
```

Program membutuhkan akses jaringan untuk menguji RSS feed. Jika SLM tidak berjalan, itu bukan kegagalan fatal; `SlmClient` akan memakai fallback.

Output crawler yang sebelumnya berhasil:

```text
Crawler national URL count: 5
Crawler global + custom URL count: 8
SSRF loopback safe: false
SSRF Tempo safe: true
Canonical URL: https://example.com/news?id=123
SimHash: 18363665977970253277
Crawl result: total_fetched=330, total_unique=35, feeds_succeeded=5, feeds_failed=0
Crawler test passed
```

Jumlah artikel/fetch feed dapat berubah karena isi feed eksternal berubah, feed timeout, atau koneksi internet.

Untuk logging lebih detail:

```bash
RUST_LOG=debug cargo run --release
```

Contoh konfigurasi lokal:

```bash
SPIDERWEB_CRAWL_TIMEOUT_SECS=10 \
SPIDERWEB_MAX_ARTICLES_PER_QUERY=50 \
SPIDERWEB_SLM_BASE_URL=http://127.0.0.1:8080 \
cargo run --release
```

Boleh memakai file `.env`, tetapi jangan commit secret atau credential. Saat ini konfigurasi tidak memuat API key.

---

## 4. Riwayat pekerjaan yang sudah selesai

### Pondasi 2 — configuration foundation

- package Rust dan dependency dasar disiapkan;
- `AppConfig` dengan 15 field dibuat;
- default runtime ditentukan;
- fallback lexicon, sektor, dan source tier dibuat;
- smoke test konfigurasi ditambahkan.

### Pondasi 3 — SQLite persistence

- `src/db.rs` dibuat;
- SQLite WAL diaktifkan;
- empat tabel dibuat;
- 14 source domain ditanam;
- helper artikel, TTL cache, calibration rule, dan tier weight dibuat;
- smoke test DB ditambahkan di `main.rs`.

### Pondasi 4 — SLM client

- `src/slm_client.rs` dibuat;
- health check `/health` dengan timeout 2 detik;
- query expansion dan news graph extraction dibuat;
- schema JSON disediakan;
- sanitasi JSON cacat ditambahkan;
- fallback rule-based dan warning logging dibuat;
- smoke test SLM ditambahkan.

### Pondasi 5 — RSS crawler

- `src/crawler.rs` dibuat;
- RSS 2.0 dan Atom parsing;
- feed paralel dengan `join_all`;
- timeout dan feed failure isolation;
- URL canonicalization;
- BLAKE3 URL dedup;
- SimHash content dedup;
- SSRF validation;
- maximum unique article limit;
- crawler smoke test ditambahkan.

---

## 5. Hal penting untuk AI/developer berikutnya

1. **Jangan membuat `graph_engine.rs` atau frontend secara prematur** kecuali task berikutnya memang memintanya.
2. Sebelum mengubah file, cek `git status` dan diff. Scope Pondasi 5 seharusnya hanya `src/crawler.rs` dan update `src/main.rs`; `config.rs`, `db.rs`, dan `slm_client.rs` adalah fondasi sebelumnya.
3. Jangan commit `target/` atau database runtime tanpa instruksi eksplisit.
4. `main.rs` sekarang adalah smoke test. Saat mulai membangun aplikasi sebenarnya, pertimbangkan memindahkan smoke test ke integration tests agar `main.rs` dapat menjadi server Axum.
5. Tambahkan unit test untuk canonicalizer, SSRF, SimHash, parser RSS, parser Atom, dan dedup sebelum refactor besar.
6. Tambahkan test HTTP dengan `wiremock` supaya test tidak bergantung pada internet/feed eksternal.
7. Putuskan kontrak `media_count`: crawler saat ini menghitungnya internal, tetapi `RawArticle` belum mengembalikannya.
8. Putuskan sumber kebenaran source-tier: `Db::get_tier_weight` memakai nilai database, sedangkan `crawler::source_tier_weight` memakai bobot helper berbeda.
9. Hardening SSRF perlu mencakup DNS resolution, redirect validation, dan pembatasan ukuran response/body.
10. Tambahkan batas ukuran XML dan validasi content type jika crawler akan dipakai di production.
11. Pertimbangkan dedup yang lebih kuat: SimHash token sederhana dapat menggabungkan artikel berbeda jika teksnya pendek atau generik.
12. Setelah pipeline stabil, sambungkan crawler ke SLM lalu simpan `NewArticle` ke `articles` memakai transaksi.

---

## 6. Checklist pekerjaan berikutnya

Urutan yang disarankan:

- [ ] cek `git status --short` dan pastikan artefak `target/` tidak akan di-commit;
- [ ] commit perubahan Pondasi 5 jika belum dilakukan;
- [ ] tambahkan test unit crawler;
- [ ] refactor smoke test dari `main.rs` ke test yang terisolasi;
- [ ] selesaikan kontrak source-tier dan `media_count`;
- [ ] implementasikan graph engine dengan memanfaatkan `petgraph`;
- [ ] implementasikan pipeline persistence crawler → SLM → SQLite;
- [ ] buat HTTP API dengan Axum;
- [ ] buat frontend setelah API dan model graph stabil;
- [ ] tambahkan CI untuk `cargo fmt --check`, `cargo clippy`, `cargo test`, dan build release.

## 7. Status verifikasi terakhir

Verifikasi yang pernah berhasil dijalankan:

```text
cargo build --release    # berhasil, dengan warning unused code/dependency
cargo test --release     # berhasil, 0 tests
cargo run --release      # berhasil dengan output crawler di atas
```

Warning compile saat ini terutama berasal dari helper/fondasi yang belum dipakai oleh pipeline final. Warning tersebut bukan alasan untuk menganggap build gagal, tetapi sebaiknya dibereskan saat fitur-fitur berikutnya mulai menggunakannya.
