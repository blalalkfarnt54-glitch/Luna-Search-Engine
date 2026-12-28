use anyhow::{bail, Context, Result};
use reqwest::{header, redirect::Policy, Client, StatusCode};
use scraper::{Html, Selector};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::net::lookup_host;
use url::Url;

#[derive(Debug, Deserialize)]
struct Config {
    crawler: CrawlerConfig,
    politeness: PolitenessConfig,
    safety: SafetyConfig,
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
                || (a == 100 && (64..=127).contains(&b)) // carrier-grade NAT
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 0 && c == 2) // documentation
                || (a == 198 && (b == 18 || b == 19)) // benchmarking
                || (a == 198 && b == 51 && c == 100) // documentation
                || (a == 203 && b == 0 && c == 113) // documentation
                || a >= 224 // multicast, reserved, broadcast
                || (a == 255 && b == 255 && c == 255 && d == 255))
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(mapped));
            }
            let segments = ip.segments();
            // Permit ordinary global-unicast IPv6 only (2000::/3).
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
        return Ok(None); // IP literal: reqwest connects directly to this exact IP.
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

    // Pin the hostname to an address that was just checked.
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

            // The next loop validates the scheme, resolves DNS, and checks the new IP.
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

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("info")
        .with_target(false)
        .init();

    let config = load_config()?;
    let input = std::env::args()
        .nth(1)
        .context("Usage: cargo run -- https://example.com")?;

    let start_url = Url::parse(&input).context("The supplied URL is invalid")?;

    if config.crawler.max_page_size_mb == 0 {
        bail!("crawler.max_page_size_mb must be greater than zero");
    }

    let max_html_bytes = config.crawler.max_page_size_mb
        .saturating_mul(1024)
        .saturating_mul(1024);

    println!("Luna Crawler v0.3 - destination safety enabled");
    println!("Starting URL: {start_url}");
    println!("Config loaded successfully.");
    println!(
        "Politeness settings: max_concurrent_requests={}, delay={}ms, respect_robots_txt={}",
        config.politeness.max_concurrent_requests,
        config.politeness.delay_between_requests_ms,
        config.politeness.respect_robots_txt
    );

    if !config.safety.block_private_network_addresses {
        println!("WARNING: private-network blocking is disabled in config.toml");
    }

    let (mut response, final_url) =
        fetch_safely(start_url, &config, max_html_bytes).await?;

    println!("Final URL: {final_url}");
    println!("HTTP status: {}", response.status());

    if let Some(content_type) = response.headers().get(header::CONTENT_TYPE) {
        let value = content_type.to_str().unwrap_or("");
        if !value.contains("text/html") && !value.contains("application/xhtml+xml") {
            bail!("URL did not return HTML (Content-Type: {value})");
        }
    }

    let mut html_bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("Could not read response body")?
    {
        if html_bytes.len().saturating_add(chunk.len()) > max_html_bytes {
            bail!("Page exceeded the configured size limit while downloading");
        }
        html_bytes.extend_from_slice(&chunk);
    }

    let html = String::from_utf8_lossy(&html_bytes);
    let document = Html::parse_document(&html);

    let title_selector = Selector::parse("title").expect("valid title selector");
    let title = document
        .select(&title_selector)
        .next()
        .map(|element| element.text().collect::<String>().trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "(No page title)".to_string());

    let body_selector = Selector::parse("body").expect("valid body selector");
    let page_text = document
        .select(&body_selector)
        .next()
        .map(|element| {
            element.text().collect::<Vec<_>>().join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();

    println!("\nTitle: {title}");
    println!("Extracted text: {} characters", page_text.chars().count());
    let preview: String = page_text.chars().take(700).collect();
    println!("\nText preview:\n{}", if preview.is_empty() {
        "(No body text found)"
    } else {
        &preview
    });

    let link_selector = Selector::parse("a[href]").expect("valid link selector");
    let mut links = HashSet::new();

    for element in document.select(&link_selector) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };
        let Ok(mut absolute_url) = final_url.join(href) else {
            continue;
        };
        absolute_url.set_fragment(None);

        if matches!(absolute_url.scheme(), "http" | "https")
            && links.len() < config.crawler.max_links_per_page
        {
            links.insert(absolute_url.to_string());
        }
    }

    let mut links: Vec<String> = links.into_iter().collect();
    links.sort();

    println!("\nDiscovered links (up to {}):", config.crawler.max_links_per_page);
    if links.is_empty() {
        println!("No valid links found.");
    } else {
        for (index, link) in links.iter().enumerate() {
            println!("{}. {}", index + 1, link);
        }
    }

    println!("\nDone. This version fetches one page; recursive crawling and robots.txt are not implemented yet.");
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
}
