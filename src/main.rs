use anyhow::{bail, Context, Result};
use reqwest::{header, Client};
use scraper::{Html, Selector};
use std::collections::HashSet;
use std::time::Duration;
use url::Url;

const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_LINKS: usize = 20;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("info")
        .with_target(false)
        .init();

    let input = std::env::args()
        .nth(1)
        .context("Usage: cargo run -- https://example.com")?;

    let start_url = Url::parse(&input).context("The supplied URL is invalid")?;
    if !matches!(start_url.scheme(), "http" | "https") {
        bail!("Only http:// and https:// URLs are supported");
    }

    let client = Client::builder()
        .user_agent("LunaSearchBot/0.1 (+crawler; contact: add-your-contact)")
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .context("Could not create HTTP client")?;

    println!("Luna Crawler v0.1");
    println!("Fetching: {start_url}\n");

    let response = client
        .get(start_url.clone())
        .send()
        .await
        .context("Request failed")?;

    let status = response.status();
    println!("HTTP status: {status}");

    if !status.is_success() {
        bail!("The website returned an unsuccessful HTTP status: {status}");
    }

    if let Some(content_type) = response.headers().get(header::CONTENT_TYPE) {
        let content_type = content_type.to_str().unwrap_or("");
        if !content_type.contains("text/html") && !content_type.contains("application/xhtml+xml") {
            bail!("The URL did not return an HTML page (Content-Type: {content_type})");
        }
    }

    if let Some(length) = response.content_length() {
        if length as usize > MAX_HTML_BYTES {
            bail!("Page is larger than the 2 MB safety limit");
        }
    }

    let mut response = response;
    let mut html_bytes = Vec::new();

    while let Some(chunk) = response.chunk().await.context("Could not read response body")? {
        if html_bytes.len() + chunk.len() > MAX_HTML_BYTES {
            bail!("Page exceeded the 2 MB safety limit while downloading");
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

    let text_selector = Selector::parse("body").expect("valid body selector");
    let page_text = document
        .select(&text_selector)
        .next()
        .map(|element| {
            element
                .text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();

    println!("\nTitle: {title}");
    println!("Extracted text: {} characters", page_text.chars().count());
    println!("\nText preview:");
    let preview: String = page_text.chars().take(700).collect();
    println!("{}", if preview.is_empty() { "(No body text found)" } else { &preview });

    let link_selector = Selector::parse("a[href]").expect("valid link selector");
    let mut links = HashSet::new();

    for element in document.select(&link_selector) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };

        let Ok(mut absolute_url) = start_url.join(href) else {
            continue;
        };

        absolute_url.set_fragment(None);

        if matches!(absolute_url.scheme(), "http" | "https")
            && links.len() < MAX_LINKS
        {
            links.insert(absolute_url.to_string());
        }
    }

    let mut links: Vec<String> = links.into_iter().collect();
    links.sort();

    println!("\nDiscovered links (up to {MAX_LINKS}):");
    if links.is_empty() {
        println!("No valid links found.");
    } else {
        for (index, link) in links.iter().enumerate() {
            println!("{}. {}", index + 1, link);
        }
    }

    println!("\nDone. This first version fetches one page; it does not yet crawl links recursively.");
    Ok(())
}
