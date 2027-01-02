use crate::config::{AppConfig, TIER1_DOMAINS, TIER2_DOMAINS};
use chrono::{DateTime, NaiveDateTime, Utc};
use futures::future::join_all;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashSet;
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone)]
pub struct RawArticle {
    pub title: String,
    pub snippet: String,
    pub link: String,
    pub published_at: i64,
    pub source_domain: String,
    pub categories: Vec<String>,
    pub media_count: i64,
}

#[derive(Debug, Clone)]
pub struct CrawlResult {
    pub articles: Vec<RawArticle>,
    pub total_fetched: usize,
    pub total_unique: usize,
    pub feeds_succeeded: usize,
    pub feeds_failed: usize,
    pub feed_status: Vec<FeedStatus>, 
}

#[derive(Debug, Clone)]
pub struct FeedStatus {
    pub url: String,
    pub ok: bool,
    pub error: Option<String>,
    pub duration_ms: u128,
    pub articles_count: usize,
}

#[derive(Debug, Clone)]
struct DedupArticle {
    url_hash: String,
    simhash: u64,
    canonical_url: String,
    source_domain: String,
    title: String,
    snippet: String,
    published_at: i64,
    media_count: i64,
    categories: Vec<String>,
}

/// Build the feed list for a query. The two direct global feeds keep the
/// complete national + global + one-custom set at the documented eight URLs.
pub fn build_rss_urls(query: &str, global_sources: bool, custom_sources: &[String]) -> Vec<String> {
    let encoded_query = form_urlencoded(query);
    let mut urls = vec![
        format!("https://news.google.com/rss/search?q={encoded_query}&hl=id&gl=ID&ceid=ID:id"),
        "https://rss.tempo.co/nasional".to_string(),
        "https://rss.tempo.co/bisnis".to_string(),
        "https://www.antaranews.com/rss/top-news.xml".to_string(),
        "https://www.cnbcindonesia.com/news/rss".to_string(),
    ];

    if global_sources {
        urls.extend([
            "https://feeds.bbci.co.uk/news/world/rss.xml".to_string(),
            "https://www.aljazeera.com/xml/rss/all.xml".to_string(),
        ]);
    }

    for source in custom_sources {
        if source.starts_with("http://") || source.starts_with("https://") {
            if is_ssrf_safe(source) {
                urls.push(source.clone());
            } else {
                tracing::warn!(url = %source, "ignoring custom feed that failed SSRF validation");
            }
        } else if !source.trim().is_empty() {
            let site_query = format!("site:{}+{}", source.trim(), query);
            urls.push(format!(
                "https://news.google.com/rss/search?q={}&hl=id&gl=ID&ceid=ID:id",
                form_urlencoded(&site_query)
            ));
        }
    }

    urls
}

fn form_urlencoded(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

pub fn is_ssrf_safe(raw_url: &str) -> bool {
    let Ok(url) = Url::parse(raw_url) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }

    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return false;
    }

    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            !(ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
        }
        Ok(IpAddr::V6(ip)) => {
            let first_segment = ip.segments()[0];
            let mapped_v4 = ip.to_ipv4_mapped();
            !(ip.is_loopback()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
                || (first_segment & 0xfe00) == 0xfc00
                || mapped_v4.is_some_and(|mapped| {
                    mapped.is_loopback() || mapped.is_private() || mapped.is_link_local()
                }))
        }
        Err(_) => true,
    }
}

pub fn canonicalize_url(raw_url: &str) -> String {
    let Ok(mut url) = Url::parse(raw_url) else {
        return raw_url.to_string();
    };

    let tracking = |key: &str| {
        let lower = key.to_ascii_lowercase();
        lower.starts_with("utm_")
            || matches!(
                lower.as_str(),
                "fbclid" | "gclid" | "ref" | "source" | "campaign"
            )
    };

    let mut query: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| !tracking(key))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    query.sort();
    url.set_query(None);
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(&key, &value);
        }
    }
    url.to_string()
}

pub fn compute_simhash(title: &str, snippet: &str) -> u64 {
    let text = format!("{} {}", title, snippet).to_lowercase();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return 0;
    }

    let mut weights = [0i32; 64];
    for token in tokens {
        let digest = blake3::hash(token.as_bytes());
        let bytes = digest.as_bytes();
        for bit in 0..64 {
            if (bytes[bit / 8] >> (bit % 8)) & 1 == 1 {
                weights[bit] += 1;
            } else {
                weights[bit] -= 1;
            }
        }
    }

    weights
        .iter()
        .enumerate()
        .fold(0u64, |hash, (bit, weight)| {
            if *weight >= 0 {
                hash | (1u64 << bit)
            } else {
                hash
            }
        })
}

pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

pub async fn fetch_feed(
    client: &reqwest::Client,
    raw_url: &str,
) -> Result<Vec<RawArticle>, String> {
    if !is_ssrf_safe(raw_url) {
        return Err("feed URL failed SSRF validation".to_string());
    }

    let response = client
        .get(raw_url)
        .send()
        .await
        .map_err(|error| format!("request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("feed returned an error status: {error}"))?;
    let body = response
        .bytes()
        .await
        .map_err(|error| format!("reading feed failed: {error}"))?;
    parse_feed(&body)
}

#[derive(Copy, Clone)]
enum Field {
    Title,
    Snippet,
    Link,
    Published,
    Category,
}

#[derive(Default)]
struct PendingArticle {
    title: String,
    snippet: String,
    link: String,
    published: String,
    categories: Vec<String>,
}

fn parse_feed(body: &[u8]) -> Result<Vec<RawArticle>, String> {
    let mut reader = Reader::from_reader(body);
    reader.config_mut().trim_text(true);
    let mut buffer = Vec::new();
    let mut current: Option<PendingArticle> = None;
    let mut field: Option<Field> = None;
    let mut field_text = String::new();
    let mut articles = Vec::new();

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(start)) => {
                let start_name = start.name();
                let name = local_name(start_name.as_ref());
                if name == "item" || name == "entry" {
                    if current.is_some() {
                        finish_article(&mut current, &mut articles)?;
                    }
                    current = Some(PendingArticle::default());
                    field = None;
                    field_text.clear();
                } else if current.is_some() {
                    if name == "link" {
                        if let Some(href) = attribute_value(&start, b"href", reader.decoder()) {
                            if !href.is_empty() {
                                current.as_mut().unwrap().link = href;
                            }
                            field = None;
                        } else {
                            begin_field(&mut field, &mut field_text, Field::Link);
                        }
                    } else if let Some(next_field) = field_for(name) {
                        begin_field(&mut field, &mut field_text, next_field);
                    }
                }
            }
            Ok(Event::Empty(empty)) => {
                let empty_name = empty.name();
                let name = local_name(empty_name.as_ref());
                if current.is_some() && name == "link" {
                    if let Some(href) = attribute_value(&empty, b"href", reader.decoder()) {
                        current.as_mut().unwrap().link = href;
                    }
                }
            }
            Ok(Event::Text(text)) => {
                if field.is_some() {
                    field_text.push_str(&text.unescape().map_err(|e| e.to_string())?);
                }
            }
            Ok(Event::CData(text)) => {
                if field.is_some() {
                    field_text.push_str(&String::from_utf8_lossy(text.as_ref()));
                }
            }
            Ok(Event::End(end)) => {
                let end_name = end.name();
                let name = local_name(end_name.as_ref());
                if name == "item" || name == "entry" {
                    finish_article(&mut current, &mut articles)?;
                    field = None;
                    field_text.clear();
                } else if field.is_some() {
                    if let Some(next_field) = field_for(name) {
                        if Some(next_field as u8) == field.map(|value| value as u8) {
                            apply_field(current.as_mut().unwrap(), next_field, &field_text);
                            field = None;
                            field_text.clear();
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("XML parse failed: {error}")),
            _ => {}
        }
        buffer.clear();
    }
    if current.is_some() {
        finish_article(&mut current, &mut articles)?;
    }
    Ok(articles)
}

fn local_name(name: &[u8]) -> &str {
    let name = name.rsplit(|byte| *byte == b':').next().unwrap_or(name);
    std::str::from_utf8(name).unwrap_or("")
}

fn field_for(name: &str) -> Option<Field> {
    match name {
        "title" => Some(Field::Title),
        "description" | "summary" | "content" => Some(Field::Snippet),
        "link" => Some(Field::Link),
        "pubDate" | "published" | "updated" => Some(Field::Published),
        "category" => Some(Field::Category),
        _ => None,
    }
}

fn begin_field(field: &mut Option<Field>, text: &mut String, next: Field) {
    *field = Some(next);
    text.clear();
}

fn apply_field(article: &mut PendingArticle, field: Field, text: &str) {
    let value = text.trim();
    if value.is_empty() {
        return;
    }
    match field {
        Field::Title => article.title = value.to_string(),
        Field::Snippet => article.snippet = value.to_string(),
        Field::Link => article.link = value.to_string(),
        Field::Published => article.published = value.to_string(),
        Field::Category => article.categories.push(value.to_string()),
    }
}

fn finish_article(
    current: &mut Option<PendingArticle>,
    articles: &mut Vec<RawArticle>,
) -> Result<(), String> {
    let Some(article) = current.take() else {
        return Ok(());
    };
    if article.title.trim().is_empty() || article.link.trim().is_empty() {
        return Ok(());
    }
    let link = canonicalize_url(&article.link);
    let source_domain = Url::parse(&link)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    articles.push(RawArticle {
        title: article.title,
        snippet: article.snippet,
        link,
        published_at: parse_timestamp(&article.published),
        source_domain,
        categories: article.categories,
        media_count: 1,
    });
    Ok(())
}

fn parse_timestamp(value: &str) -> i64 {
    let value = value.trim();
    DateTime::parse_from_rfc3339(value)
        .or_else(|_| DateTime::parse_from_rfc2822(value))
        .map(|date| date.timestamp())
        .or_else(|_| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
                .map(|date| DateTime::<Utc>::from_naive_utc_and_offset(date, Utc).timestamp())
        })
        .unwrap_or(0)
}

fn attribute_value(
    element: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
    decoder: quick_xml::encoding::Decoder,
) -> Option<String> {
    element
        .attributes()
        .flatten()
        .find(|attribute| attribute.key.as_ref() == key)
        .and_then(|attribute| attribute.decode_and_unescape_value(decoder).ok())
        .map(|value| value.into_owned())
}

/// Return the configured source-tier weight for callers that need to rank
/// crawled articles. Unknown sources intentionally receive the neutral weight.
pub fn source_tier_weight(domain: &str) -> f64 {
    let domain = domain.to_ascii_lowercase();
    if TIER1_DOMAINS.iter().any(|item| *item == domain) {
        1.0
    } else if TIER2_DOMAINS.iter().any(|item| *item == domain) {
        0.8
    } else {
        0.5
    }
}

pub async fn crawl(
    query: &str,
    global_sources: bool,
    custom_sources: &[String],
    cfg: &AppConfig,
) -> CrawlResult {
    let urls = build_rss_urls(query, global_sources, custom_sources);
    let timeout = Duration::from_secs(cfg.crawl_timeout_secs.max(1));
    let client = match reqwest::Client::builder().timeout(timeout).build() {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "failed to create crawler HTTP client");
            return CrawlResult {
                articles: Vec::new(),
                total_fetched: 0,
                total_unique: 0,
                feeds_succeeded: 0,
                feeds_failed: urls.len(),
                feed_status: Vec::new(),
            };
        }
    };

       let fetch_started = std::time::Instant::now();
    let results = join_all(urls.iter().map(|url| fetch_feed(&client, url))).await;
    let elapsed_total = fetch_started.elapsed().as_millis();

    let mut all_articles = Vec::new();
    let mut feeds_succeeded = 0;
    let mut feeds_failed = 0;
    let mut feed_status: Vec<FeedStatus> = Vec::new();

    for (url, result) in urls.iter().zip(results) {
        match result {
            Ok(articles) => {
                feeds_succeeded += 1;
                let count = articles.len();
                feed_status.push(FeedStatus {
                    url: url.clone(),
                    ok: true,
                    error: None,
                    duration_ms: elapsed_total / urls.len().max(1) as u128,
                    articles_count: count,
                });
                all_articles.extend(articles);
            }
            Err(error) => {
                feeds_failed += 1;
                tracing::warn!(url = %url, %error, "RSS feed fetch failed; continuing");
                feed_status.push(FeedStatus {
                    url: url.clone(),
                    ok: false,
                    error: Some(error),
                    duration_ms: elapsed_total / urls.len().max(1) as u128,
                    articles_count: 0,
                });
            }
        }
    }

    let total_fetched = all_articles.len();
    let mut seen_urls = HashSet::new();
    let mut deduped: Vec<DedupArticle> = Vec::new();
    for article in all_articles {
        if deduped.len() >= cfg.max_articles_per_query {
            break;
        }
        let canonical_url = canonicalize_url(&article.link);
        let url_hash = blake3::hash(canonical_url.as_bytes()).to_hex().to_string();
        if !seen_urls.insert(url_hash.clone()) {
            continue;
        }
        let simhash = compute_simhash(&article.title, &article.snippet);
        if let Some(existing) = deduped
            .iter_mut()
            .find(|existing| hamming_distance(existing.simhash, simhash) <= cfg.simhash_max_hamming)
        {
            existing.media_count += 1;
            continue;
        }
        deduped.push(DedupArticle {
            url_hash,
            simhash,
            canonical_url,
            source_domain: article.source_domain,
            title: article.title,
            snippet: article.snippet,
            published_at: article.published_at,
            media_count: article.media_count,
            categories: article.categories,
        });
    }

    let articles = deduped
        .into_iter()
        .map(|article| RawArticle {
            title: article.title,
            snippet: article.snippet,
            link: article.canonical_url,
            published_at: article.published_at,
            source_domain: article.source_domain,
            categories: article.categories,
            media_count: article.media_count,
        })
        .collect::<Vec<_>>();
    let total_unique = articles.len();

    CrawlResult {
        articles,
        total_fetched,
        total_unique,
        feeds_succeeded,
        feeds_failed,
        feed_status,
    }
}
