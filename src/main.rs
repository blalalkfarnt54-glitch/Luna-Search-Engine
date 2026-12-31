use anyhow::{bail, Context, Result};
use reqwest::{header, redirect::Policy, Client};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{net::lookup_host, time::sleep};
use tracing::{info, warn};
use url::Url;

#[derive(Debug, Deserialize)]
struct Config {
    crawler: CrawlerConfig,
    politeness: PolitenessConfig,
    safety: SafetyConfig,
    #[serde(default)]
    crawl: CrawlConfig,
    #[serde(default)]
    exclude: ExcludeConfig,
}

#[derive(Debug, Deserialize)]
struct CrawlerConfig {
    user_agent: String,
    request_timeout_seconds: u64,
    max_redirects: usize,
    max_page_size_mb: usize,
    max_links_per_page: usize,
}

#[derive(Debug, Deserialize)]
struct PolitenessConfig {
    max_concurrent_requests: usize,
    delay_between_requests_ms: u64,
    respect_robots_txt: bool,
}

#[derive(Debug, Deserialize)]
struct SafetyConfig {
    block_private_network_addresses: bool,
    allow_only_http_and_https: bool,
}

#[derive(Debug, Deserialize)]
struct CrawlConfig {
    #[serde(default = "default_max_depth")]
    max_depth: usize,
    #[serde(default = "default_max_pages")]
    max_pages: usize,
    #[serde(default = "default_true")]
    same_host_only: bool,
    #[serde(default = "default_output_file")]
    output_file: String,
}

impl Default for CrawlConfig {
    fn default() -> Self {
        Self {
            max_depth: default_max_depth(),
            max_pages: default_max_pages(),
            same_host_only: default_true(),
            output_file: default_output_file(),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct ExcludeConfig {
    #[serde(default)]
    path_patterns: Vec<String>,
    #[serde(default)]
    allowed_hosts: Vec<String>,
    #[serde(default)]
    min_text_chars: usize,
}

fn default_max_depth() -> usize {
    1
}
fn default_max_pages() -> usize {
    15
}
fn default_true() -> bool {
    true
}
fn default_output_file() -> String {
    "crawl_results.jsonl".to_string()
}

#[derive(Debug, Serialize, Deserialize)]
struct CrawledPage {
    url: String,
    final_url: String,
    depth: usize,
    title: String,
    text_length: usize,
    text_preview: String,
    links: Vec<String>,
}

fn load_config() -> Result<Config> {
    let raw = fs::read_to_string("config.toml")
        .context("Could not read config.toml. Run from the repository root.")?;
    toml::from_str(&raw).context("config.toml contains invalid TOML or missing settings")
}

// Conservative public-IP check. Special-purpose and non-public ranges are rejected.
fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();

            !(a == 0
                || a == 10
                || a == 127
                || (a == 100 && (64..=127).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 0 && c == 2)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
                || a >= 224
                || (a == 255 && b == 255 && c == 255 && d == 255))
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(mapped));
            }
            let segments = ip.segments();
            (segments[0] & 0xe000) == 0x2000
                && !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_multicast()
        }
    }
}

async fn checked_socket(url: &Url, block_private: bool) -> Result<Option<SocketAddr>> {
    let host = url.host_str().context("URL has no host")?;
    let port = url.port_or_known_default().context("URL has no valid port")?;

    if let Ok(ip) = host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        if block_private && !is_public_ip(ip) {
            bail!("Blocked non-public destination IP: {ip}");
        }
        return Ok(None);
    }

    let resolved: Vec<SocketAddr> = lookup_host((host, port))
        .await
        .with_context(|| format!("DNS lookup failed for {host}"))?
        .collect();

    if resolved.is_empty() {
        bail!("DNS returned no addresses for {host}");
    }

    if block_private && resolved.iter().any(|addr| !is_public_ip(addr.ip())) {
        bail!("Blocked {host}: DNS returned at least one non-public IP address");
    }

    Ok(resolved.first().copied())
}

fn validate_url(url: &Url, config: &Config) -> Result<()> {
    if config.safety.allow_only_http_and_https
        && !matches!(url.scheme(), "http" | "https")
    {
        bail!("Only http:// and https:// URLs are allowed");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("URLs containing username/password credentials are not allowed");
    }
    if url.host_str().is_none() {
        bail!("URL must contain a hostname");
    }
    Ok(())
}

async fn fetch_safely(
    start_url: Url,
    config: &Config,
    max_bytes: usize,
) -> Result<(reqwest::Response, Url)> {
    let mut current = start_url;
    let mut redirects = 0usize;

    loop {
        validate_url(&current, config)?;

        let pinned = checked_socket(
            &current,
            config.safety.block_private_network_addresses,
        )
        .await?;

        let mut builder = Client::builder()
            .user_agent(&config.crawler.user_agent)
            .timeout(Duration::from_secs(config.crawler.request_timeout_seconds))
            .redirect(Policy::none());

        if let Some(socket) = pinned {
            let host = current.host_str().context("URL has no host")?;
            builder = builder.resolve(host, socket);
        }

        let client = builder.build().context("Could not create HTTP client")?;
        let response = client
            .get(current.clone())
            .send()
            .await
            .with_context(|| format!("Request failed for {current}"))?;

        let status = response.status();

        if status.is_redirection() {
            if redirects >= config.crawler.max_redirects {
                bail!("Maximum redirect count exceeded");
            }

            let location = response
                .headers()
                .get(header::LOCATION)
                .context("Redirect response did not include Location")?
                .to_str()
                .context("Redirect Location header is invalid")?;

            let next = current
                .join(location)
                .context("Could not resolve redirect destination")?;

            current = next;
            redirects += 1;
            continue;
        }

        if !status.is_success() {
            bail!("Website returned unsuccessful HTTP status: {status}");
        }

        if let Some(length) = response.content_length() {
            if length > max_bytes as u64 {
                bail!("Page is larger than the configured size limit");
            }
        }

        return Ok((response, current));
    }
}

async fn fetch_disallowed_prefixes(origin_url: &Url, config: &Config) -> Vec<String> {
    let Ok(mut robots_url) = origin_url.join("/robots.txt") else {
        return Vec::new();
    };
    robots_url.set_query(None);
    robots_url.set_fragment(None);

    let Ok((resp, _)) = fetch_safely(robots_url, config, 256 * 1024).await else {
        return Vec::new();
    };
    let Ok(text) = resp.text().await else {
        return Vec::new();
    };

    let mut applies_to_all = false;
    let mut disallowed = Vec::new();

    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "user-agent" {
                applies_to_all = val == "*";
            } else if key == "disallow" && applies_to_all && !val.is_empty() {
                disallowed.push(val.to_string());
            }
        }
    }

    disallowed
}

fn is_disallowed(url: &Url, prefixes: &[String]) -> bool {
    let path = url.path();
    prefixes.iter().any(|p| p == "/" || path.starts_with(p))
}

fn normalize_url(mut url: Url) -> String {
    url.set_fragment(None);
    url.to_string()
}

// Exclusion rules from config.toml [exclude]: allowed hosts and blocked path patterns.
fn is_allowed_url(url: &Url, ex: &ExcludeConfig) -> bool {
    let raw_host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let host = raw_host.strip_prefix("www.").unwrap_or(raw_host.as_str()).to_string();

    if !ex.allowed_hosts.is_empty()
        && !ex
            .allowed_hosts
            .iter()
            .any(|h| host == *h || host.ends_with(&format!(".{h}")))
    {
        return false;
    }

    let mut path = url.path().to_ascii_lowercase();
    if let Some(q) = url.query() {
        path.push('?');
        path.push_str(&q.to_ascii_lowercase());
    }

    !ex.path_patterns
        .iter()
        .any(|p| path.contains(&p.to_ascii_lowercase()))
}

fn extract_title(document: &Html) -> String {
    let selector = Selector::parse("title").expect("valid title selector");
    document
        .select(&selector)
        .next()
        .map(|element| {
            element
                .text()
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "(No page title)".to_string())
}

fn extract_clean_text(document: &Html) -> String {
    let skip_selector = Selector::parse("script, style, noscript").expect("valid skip selector");
    let skipped_nodes: HashSet<_> = document.select(&skip_selector).map(|el| el.id()).collect();

    let body_selector = Selector::parse("body").expect("valid body selector");
    document
        .select(&body_selector)
        .next()
        .map(|body| {
            body.descendants()
                .filter_map(|node| {
                    let mut curr = Some(node);
                    while let Some(n) = curr {
                        if skipped_nodes.contains(&n.id()) {
                            return None;
                        }
                        curr = n.parent();
                    }
                    node.value().as_text().map(|t| t.text.as_ref())
                })
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

fn extract_links(
    document: &Html,
    base_url: &Url,
    seed_host: Option<&str>,
    config: &Config,
) -> Vec<Url> {
    let link_selector = Selector::parse("a[href]").expect("valid link selector");
    let mut seen = HashSet::new();
    let mut links = Vec::new();

    for element in document.select(&link_selector) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };
        let Ok(mut absolute_url) = base_url.join(href) else {
            continue;
        };
        absolute_url.set_fragment(None);

        let scheme_ok = if config.safety.allow_only_http_and_https {
            matches!(absolute_url.scheme(), "http" | "https")
        } else {
            !absolute_url.cannot_be_a_base()
        };
        if !scheme_ok {
            continue;
        }

        if config.crawl.same_host_only {
            if let (Some(seed), Some(host)) = (seed_host, absolute_url.host_str()) {
                if !seed.eq_ignore_ascii_case(host) {
                    continue;
                }
            }
        }

        if !is_allowed_url(&absolute_url, &config.exclude) {
            continue;
        }

        let key = absolute_url.to_string();
        if seen.insert(key) {
            links.push(absolute_url);
            if links.len() >= config.crawler.max_links_per_page {
                break;
            }
        }
    }

    links
}

fn run_search(output_file: &str, query: &str) -> Result<()> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        bail!("Search query cannot be empty.");
    }

    let file = File::open(output_file)
        .with_context(|| format!("Could not open {output_file}. Run the crawler first."))?;
    let reader = BufReader::new(file);

    let terms: Vec<&str> = q.split_whitespace().collect();
    let mut results: Vec<(usize, CrawledPage)> = Vec::new();

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(page) = serde_json::from_str::<CrawledPage>(&line) else {
            continue;
        };

        let title_l = page.title.to_lowercase();
        let preview_l = page.text_preview.to_lowercase();
        let url_l = page.final_url.to_lowercase();

        let mut score = 0usize;
        for t in &terms {
            score += title_l.matches(t).count() * 5;
            score += url_l.matches(t).count() * 3;
            score += preview_l.matches(t).count();
        }

        if score > 0 {
            results.push((score, page));
        }
    }

    results.sort_by(|a, b| b.0.cmp(&a.0));

    println!("Search query: \"{query}\" | Matches: {}", results.len());
    for (i, (score, page)) in results.iter().take(10).enumerate() {
        let snippet: String = page.text_preview.chars().take(180).collect();
        println!(
            "{}. [score={score}] {}\n   URL: {}\n   Snippet: {snippet}",
            i + 1,
            page.title,
            page.final_url
        );
    }

    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("info")
        .with_target(false)
        .init();

    let config = load_config()?;
    let arg1 = std::env::args()
        .nth(1)
        .context("Usage: cargo run -- <URL>  OR  cargo run -- search \"query\"")?;

    if arg1 == "search" {
        let query = std::env::args()
            .skip(2)
            .collect::<Vec<_>>()
            .join(" ");
        return run_search(&config.crawl.output_file, &query);
    }

    let start_url = Url::parse(&arg1).context("The supplied URL is invalid")?;
    validate_url(&start_url, &config)?;

    if config.crawler.max_page_size_mb == 0 {
        bail!("crawler.max_page_size_mb must be greater than zero");
    }
    if config.crawl.max_pages == 0 {
        bail!("crawl.max_pages must be greater than zero");
    }

    let max_html_bytes = config
        .crawler
        .max_page_size_mb
        .saturating_mul(1024)
        .saturating_mul(1024);

    println!(
        "Luna Crawler v0.5 - destination safety enabled (max_depth={}, max_pages={}, output={})",
        config.crawl.max_depth, config.crawl.max_pages, config.crawl.output_file
    );

    if !config.safety.block_private_network_addresses {
        println!("WARNING: private-network blocking is disabled in config.toml");
    }

    let seed_host = start_url.host_str().map(|s| s.to_ascii_lowercase());
    let mut queue: VecDeque<(Url, usize)> = VecDeque::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut robots_cache: HashMap<String, Vec<String>> = HashMap::new();

    visited.insert(normalize_url(start_url.clone()));
    queue.push_back((start_url, 0));

    let mut out_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&config.crawl.output_file)
        .with_context(|| format!("Could not open output file {}", config.crawl.output_file))?;

    let mut fetched_count = 0usize;

    while let Some((url, depth)) = queue.pop_front() {
        if fetched_count >= config.crawl.max_pages {
            break;
        }

        let host_key = url.host_str().unwrap_or("").to_ascii_lowercase();
        if config.politeness.respect_robots_txt && !host_key.is_empty() {
            if !robots_cache.contains_key(&host_key) {
                let rules = fetch_disallowed_prefixes(&url, &config).await;
                robots_cache.insert(host_key.clone(), rules);
            }
            if let Some(rules) = robots_cache.get(&host_key) {
                if is_disallowed(&url, rules) {
                    warn!(%url, "Skipped due to robots.txt");
                    continue;
                }
            }
        }

        if fetched_count > 0 && config.politeness.delay_between_requests_ms > 0 {
            sleep(Duration::from_millis(config.politeness.delay_between_requests_ms)).await;
        }

        info!(%url, depth, "Fetching page");
        let (mut response, final_url) = match fetch_safely(url.clone(), &config, max_html_bytes).await {
            Ok(res) => res,
            Err(e) => {
                warn!(%url, error = %e, "Fetch failed");
                continue;
            }
        };

        // Check the final destination after redirects, not only the link we followed.
        if !is_allowed_url(&final_url, &config.exclude)
            || (config.crawl.same_host_only
                && final_url.host_str().map(|h| h.to_ascii_lowercase()) != seed_host)
        {
            warn!(%url, %final_url, "Redirected outside allowed hosts or excluded path");
            continue;
        }

        if let Some(content_type) = response.headers().get(header::CONTENT_TYPE) {
            let value = content_type.to_str().unwrap_or("").to_ascii_lowercase();
            if !value.contains("text/html") && !value.contains("application/xhtml+xml") {
                warn!(%url, "Skipped non-HTML Content-Type: {value}");
                continue;
            }
        }

        let mut html_bytes = Vec::new();
        let mut exceeded = false;
        while let Some(chunk) = response
            .chunk()
            .await
            .context("Could not read response body")?
        {
            if html_bytes.len().saturating_add(chunk.len()) > max_html_bytes {
                exceeded = true;
                break;
            }
            html_bytes.extend_from_slice(&chunk);
        }
        if exceeded {
            warn!(%url, "Page exceeded configured size limit while downloading");
            continue;
        }

        let html = String::from_utf8_lossy(&html_bytes);
        let document = Html::parse_document(&html);

        let title = extract_title(&document);
        let page_text = extract_clean_text(&document);
        let preview: String = page_text.chars().take(700).collect();

        let discovered = extract_links(&document, &final_url, seed_host.as_deref(), &config);

        // Short pages (like table-of-contents) are not saved, but their links are still followed.
        let keep = page_text.chars().count() >= config.exclude.min_text_chars;
        if keep {
            let record = CrawledPage {
                url: url.to_string(),
                final_url: final_url.to_string(),
                depth,
                title: title.clone(),
                text_length: page_text.chars().count(),
                text_preview: preview,
                links: discovered.iter().map(ToString::to_string).collect(),
            };

            let line = serde_json::to_string(&record)?;
            writeln!(out_file, "{line}")?;

            fetched_count += 1;
            println!(
                "[{fetched_count}/{}] depth={depth} | {title} | {final_url}",
                config.crawl.max_pages
            );
        } else {
            info!(%url, chars = page_text.chars().count(), "Page too short, not saved");
        }

        if depth < config.crawl.max_depth {
            for next_url in discovered {
                let key = normalize_url(next_url.clone());
                if visited.insert(key) {
                    queue.push_back((next_url, depth + 1));
                }
            }
        }
    }

    println!(
        "\nDone. Saved {fetched_count} page(s) to {}.",
        config.crawl.output_file
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_ipv4_addresses() {
        for value in ["10.0.0.1", "127.0.0.1", "192.168.1.1", "169.254.1.1", "172.20.1.1"] {
            let ip: IpAddr = value.parse().unwrap();
            assert!(!is_public_ip(ip), "{value} should be blocked");
        }
    }

    #[test]
    fn allows_public_ipv4_address() {
        let ip: IpAddr = "1.1.1.1".parse().unwrap();
        assert!(is_public_ip(ip));
    }

    #[test]
    fn blocks_non_global_ipv6_addresses() {
        for value in ["::1", "::", "fc00::1", "fe80::1", "ff02::1"] {
            let ip: IpAddr = value.parse().unwrap();
            assert!(!is_public_ip(ip), "{value} should be blocked");
        }
    }

    #[test]
    fn exclusion_rules_block_contact_and_allow_books() {
        let ex = ExcludeConfig {
            path_patterns: vec!["/contact".into(), "/faq".into()],
            allowed_hosts: vec!["openstax.org".into()],
            min_text_chars: 300,
        };
        let contact = Url::parse("https://openstax.org/contact").unwrap();
        let book = Url::parse("https://openstax.org/books/astronomy-2e/pages/1-1").unwrap();
        let rice = Url::parse("https://riceconnect.rice.edu/donation").unwrap();
        assert!(!is_allowed_url(&contact, &ex));
        assert!(is_allowed_url(&book, &ex));
        assert!(!is_allowed_url(&rice, &ex));
    }
}
