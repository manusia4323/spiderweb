# SpiderWeb OSINT

**SpiderWeb** adalah sebuah sistem OSINT (Open Source Intelligence) berbasis Rust yang dirancang untuk:
- **Crawling** berita dari berbagai sumber RSS
- **Ekspansi query** untuk menemukan berita terkait
- **Ekstraksi graf berita** untuk analisis konten

## Gambaran Umum

SpiderWeb adalah pipeline OSINT modular yang terdiri dari 6 komponen utama:

```
Query → [SLM Query Expansion] → [RSS Crawl] → [Article Extraction] → Hasil
```

### Komponen Utama

| File | Fungsi |
|------|--------|
| `src/main.rs` | Titik masuk utama, mengkoordinasi seluruh pipeline |
| `src/config.rs` | Konfigurasi aplikasi, fallback lexicon, dan konstanta |
| `src/crawler.rs` | RSS crawler dengan deduplikasi SimHash, canonicalization, SSRF protection |
| `src/db.rs` | Database SQLite untuk penyimpanan artikel dan cache |
| `src/slm_client.rs` | Client untuk mengkomunikasikan dengan Small Language Model |
| `src/llm_http.rs` | HTTP client untuk LLM provider (dengan cascade fallback) |
| `src/trace.rs` | Sistem tracing untuk dokumentasi proses crawling |

## Fitur Utama

### 1. Query Expansion
- Menggunakan SLM (Small Language Model) untuk memperluas query pencarian
- Fallback ke pendekatan konvensional bila SLM tidak tersedia
- Output: `primary_keywords`, `contextual_queries`, `negative_keywords`

### 2. RSS Crawler
- **Multiple RSS Sources**: Google News, Tempo, Antara, CNN Indonesia, BBC, Al Jazeera
- **SSRF Protection**: Validasi URL untuk mencegah akses ke jaringan internal
- **URL Canonicalization**: Menghilangkan tracking parameters (utm_*, fbclid, dsb)
- **Deduplication**: Menggunakan SimHash + Blake3 untuk mendeteksi artikel duplikat
- **Temporal Filtering**: Memfilter artikel berdasarkan umur (default: 14 hari)

### 3. News Graph Extraction
- Ekstraksi entitas (Entity) dari judul dan snippet artikel
- Identifikasi afiliasi/relation antar-entitas
- Klasifikasi sektor: E (Economy), P (Politics), L (Law/Environment), T (Technology)
- Analisis nada: KONTRIBUSI, KONFLIK, atau NETRAL
- Skor kontribusi vs konflik berbasis keyword

### 4. AI Cascade System (AI-3)
Sistem cascade memilih sumber AI dalam urutan:

| Langkah | Sumber | Keterangan |
|---------|--------|------------|
| 1 | External | Profil aktif via `build_transport_from_config` |
| 2 | Local | `slm_local_fallback_url` + model `slm_model` |
| 3 | Vocab DB | `data/expansion_vocab.json` (hanya untuk query expansion) |
| 4 | Fallback | `fallback_query_expansion` / `fallback_news_graph_extract` |

Setiap layer mencatat `source` di `SlmTrace`: `"external"`, `"local"`, `"vocab_db"`, atau `"fallback"`.

### 5. Fallback System
Sistem memiliki fallback comprehensif:

| Komponen | Fallback |
|----------|----------|
| Query Expansion | Query asli sebagai primary keyword |
| News Graph Extract | Keyword matching + sector classification |

## Struktur Direktori

```
spiderweb/
├── Cargo.toml              # Dependensi Rust
├── Cargo.lock              # Lock file dependencies
├── src/
│   ├── main.rs           # Entry point
│   ├── config.rs         # Konfigurasi
│   ├── crawler.rs        # RSS crawler
│   ├── db.rs             # Database layer
│   ├── slm_client.rs     # SLM client
│   ├── llm_http.rs       # HTTP client untuk LLM
│   ├── graph_engine.rs   # Engine graf berita
│   ├── state.rs          # State management
│   ├── trace.rs          # Tracing system
│   └── crawler.rs        # RSS crawler
├── data/
│   ├── fallback_lexicon.json  # Lexikon fallback untuk KONFLIK/KONTRIBUSI
│   ├── expansion_vocab.json   # Vocab untuk query expansion lookup (AI-3)
│   ├── source/           # Direktori trace sumber per run
│   ├── result/           # Direktori hasil per run
│   └── replay_buffer.jsonl   # Buffer untuk replay
├── start.sh              # Script penyalaan (llama-server + app)
├── start.txt             # Dokumentasi penggunaan start.sh
└── static/               # Frontend static files
    ├── index.html
    ├── app.js
    ├── style.css
    └── vendor/vis-network.min.js  # Network visualization library
```

## Konfigurasi Lingkungan

| Environment Variable | Default | Deskripsi |
|---------------------|---------|-----------|
| `SPIDERWEB_BIND_ADDR` | `0.0.0.0:3000` | Alamat server HTTP |
| `SPIDERWEB_SQLITE_PATH` | `data/spiderweb.db` | Path database SQLite |
| `SPIDERWEB_SOURCE_DIR` | `data/source` | Direktori trace sumber |
| `SPIDERWEB_RESULT_DIR` | `data/result` | Direktori hasil |
| `SPIDERWEB_SLM_BASE_URL` | `http://127.0.0.1:8080` | URL SLM (llama-server) |
| `SPIDERWEB_FALLBACK_LEXICON_PATH` | `data/fallback_lexicon.json` | Path file fallback lexicon |
| `SPIDERWEB_SLM_TIMEOUT_SECS` | `60` | Timeout request SLM |
| `SPIDERWEB_CRAWL_TIMEOUT_SECS` | `5` | Timeout fetch RSS feed |
| `SPIDERWEB_MAX_ARTICLES_PER_QUERY` | `35` | Batas maksimal artikel |
| `SPIDERWEB_SIMHASH_MAX_HAMMING` | `9` | Threshold deduplikasi SimHash |
| `SPIDERWEB_PROVIDERS_PATH` | `data/providers.json` | Path file profil LLM provider |
| `SPIDERWEB_SLM_PROFILE` | `local` | Nama profil aktif (override) |
| `SPIDERWEB_SLM_API_KEY` | - | API key override |
| `SPIDERWEB_SLM_LOCAL_FALLBACK_URL` | `http://127.0.0.1:8080/v1` | URL local fallback |
| `SPIDERWEB_VOCAB_PATH` | `data/expansion_vocab.json` | Path vocab file (AI-3) |
| `SPIDERWEB_SLM_MODEL` | `qwen2.5-1.5b-instruct` | Model default local |
| `SPIDERWEB_AUTO_APPROVE` | `false` | Auto-approve mode |
| `SPIDERWEB_ALWAYS_ASK` | `true` | Always ask konfirmasi |

## Penggunaan

### Persiapan

1. **Bangun aplikasi:**
```bash
cargo build --release
```

2. **Pastikan llama-server terpasang:**
```bash
# Pastikan model tersedia
ls spiderweb-qwen2.5-0.5b.Q8_0.gguf
```

### Menyalakan Layanan

```bash
# Menyalakan LLM saja
./start.sh llm

# Menyalakan app saja (butuh LLM)
./start.sh app

# Menyalakan keduanya
./start.sh all

# Mengecek status
./start.sh status

# Melihat log
./start.sh logs

# Menghentikan semua
./start.sh stop
```

### Menjalankan dari Command Line

```bash
# Dengan query default
./target/release/spiderweb-osint

# Dengan query kustom
./target/release/spiderweb-osint "korupsi Indonesia politik"
```

### Test Transport

Untuk debug transport LLM:
```bash
./target/release/spiderweb-osint --test-transport
```

## Output Trace

Setiap run menghasilkan struktur direktori:

```
data/
├── source/<run_id>/
│   ├── run.log                    # Log kronologis
│   ├── expansion.json             # Hasil query expansion
│   ├── expansion.prompt.txt       # Prompt SLM
│   ├── expansion.raw.txt          # Respon mentah SLM
│   ├── crawl_feeds.json           # Status tiap feed RSS
│   ├── articles_raw.json          # Artikel mentah
│   └── per_article/
│       ├── N-001.prompt.txt       # Prompt extraction
│       ├── N-001.raw.txt          # Respon mentah
│       └── N-001.json             # Hasil extraction
└── result/<run_id>/
    ├── articles.json              # Artikel hasil akhir
    └── summary.json               # Ringkasan run
```

## Struktur Data Utama

### QueryExpansion
```json
{
  "primary_keywords": ["string"],
  "contextual_queries": ["string"],
  "negative_keywords": ["string"]
}
```

### NewsGraphExtract
```json
{
  "entities": [{"display": "...", "canonical_id": "..."}],
  "affiliations": [{"from": "...", "to": "...", "relation": "..."}],
  "sectors": ["E", "P", "L", "T"],
  "stance": "KONTRIBUSI|KONFLIK|NETRAL",
  "scores": {"contribution_pct": 0, "conflict_pct": 0},
  "keyword_evidence": {
    "contribution_keywords": [{"term": "...", "score": 0}],
    "conflict_keywords": [{"term": "...", "score": 0}]
  }
}
```

## Keamanan

### SSRF Protection
- Blokir akses ke `localhost`, IP loopback, private, link-local
- Blokir skema selain `http` dan `https`
- Validasi host yang valid

### URL Canonicalization
- Menghilangkan parameter tracking: `utm_*`, `fbclid`, `gclid`, `ref`, `source`, `campaign`
- Normalisasi URL untuk deduplikasi

## Model LLM yang Digunakan

Proyek menggunakan model **Qwen2.5 0.5B Q8_0** (675MB) yang di-host melalui llama-server. Model ini menyediakan:

1. **Query Expansion** - Memahami konteks query untuk menemukan berita terkait
2. **News Graph Extraction** - Mengekstrak entitas, afiliasi, dan analisis nada

## Dependencies Utama

| Crate | Versi | Fungsi |
|-------|-------|--------|
| `tokio` | 1.x | Async runtime |
| `reqwest` | 0.12 | HTTP client |
| `serde`/`serde_json` | 1.x | Serialisasi JSON |
| `quick-xml` | 0.36 | Parser XML RSS |
| `rusqlite` | 0.32 | Database SQLite |
| `blake3` | 1.x | Hash kompresi |
| `chrono` | 0.4 | Parsing timestamp RSS |
| `tracing` | 0.1 | Logging |
| `wiremock` | 0.6 | HTTP mocking untuk test |

## Arsitektur Alur Kerja

```
┌─────────────────────────────────────────────────────────────────┐
│                        MAIN WORKFLOW                            │
├─────────────────────────────────────────────────────────────────┤
│ 1. LOAD CONFIG                                                │
│    └── AppConfig::from_env() - baca environment variables   │
│                                                                  │
│ 2. CHECK SLM HEALTH                                           │
│    └── /health endpoint llama-server                          │
│                                                                  │
│ 3. QUERY EXPANSION (CASCADE AI-3)                             │
│    └── 1. External (profile aktif)                            │
│    └── 2. Local fallback (`slm_local_fallback_url`)           │
│    └── 3. Vocab DB lookup (`expansion_vocab.json`)            │
│    └── 4. Fallback (query asli)                               │
│    └── Setiap layer catat `source` di `SlmTrace`              │
│                                                                  │
│ 4. RSS CRAWL                                                  │
│    └── fetch_feed() untuk tiap URL                            │
│    └── parse_feed() XML → Vec<RawArticle>                   │
│    └── Deduplikasi: URL hash + SimHash hamming distance     │
│                                                                  │
│ 5. ARTICLE EXTRACTION                                         │
│    └── SLM news_graph_extract() untuk tiap artikel          │
│    └── Validation: stance berdasarkan kontribusi/konflik      │
│                                                                  │
│ 6. WRITE RESULT                                               │
│    └── articles.json + summary.json di result/<run_id>/      │
└─────────────────────────────────────────────────────────────────┘
```

## Fallback Lexicon

Lexikon fallback mengklasifikasikan kata kunci ke dalam dua polaritas:

### KONFLIK (skor 70-95)
- korupsi, gugatan, tersangka, fraud, scandal, dll

### KONTRIBUSI (skor 70-85)
- investasi, pertumbuhan, inovasi, konservasi, sostainability

Skor akhir ditentukan perbandingan total kontribusi vs konflik. Jika salah satu lebih dari 55%, itu adalah nada artikel tersebut.

## Pengembangan

### Testing
```bash
cargo test
```

### Format Kode
```bash
cargo fmt
```

### Lint
```bash
cargo clippy --all-targets
```

## Catatan Penting

1. **.gitignore**: Menyertakan `*.gguf` karena file model besar
2. **Trace System**: Semua input/output SLM disimpan untuk debugging
3. **Concurrency**: SLM memakai max concurrency (default: 3) untuk menghindari timeout
4. **Database**: Menggunakan WAL mode untuk performa yang lebih baik

## Kontak

Silakan lihat commit history untuk detail perubahan terakhir.