use anyhow::{bail, Context, Result};
use reqwest::{header, Client};
use scraper::{Html, Selector};
use serde::Deserialize;
use std::{collections::HashSet, fs, time::Duration};
use tracing::{info, warn};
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
        .context("تعذّر قراءة config.toml. شغّل البرنامج من جذر المستودع.")?;
    let config: Config =
        toml::from_str(&raw).context("ملف config.toml يحتوي على TOML غير صالح أو إعدادات ناقصة")?;
    validate_config(&config)?;
    Ok(config)
}

fn validate_config(config: &Config) -> Result<()> {
    if config.crawler.user_agent.trim().is_empty() {
        bail!("crawler.user_agent لا يمكن أن يكون فارغًا");
    }
    if config.crawler.request_timeout_seconds == 0 {
        bail!("crawler.request_timeout_seconds يجب أن يكون أكبر من صفر");
    }
    if config.crawler.max_page_size_mb == 0 {
        bail!("crawler.max_page_size_mb يجب أن يكون أكبر من صفر");
    }
    if config.politeness.max_concurrent_requests == 0 {
        bail!("politeness.max_concurrent_requests يجب أن يكون أكبر من صفر");
    }
    Ok(())
}

fn extract_clean_text(document: &Html) -> String {
    let skip_selector = Selector::parse("script, style, noscript").expect("محدد استبعاد صالح");
    let skipped_nodes: HashSet<_> = document.select(&skip_selector).map(|el| el.id()).collect();

    let body_selector = Selector::parse("body").expect("محدد body صالح");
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

fn extract_links(document: &Html, base_url: &Url, max_links: usize) -> Vec<String> {
    let link_selector = Selector::parse("a[href]").expect("محدد الروابط صالح");
    let mut links = HashSet::new();

    for element in document.select(&link_selector) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };

        let Ok(mut absolute_url) = base_url.join(href) else {
            warn!(href, "تخطي رابط غير قابل للتحليل");
            continue;
        };

        absolute_url.set_fragment(None);

        if matches!(absolute_url.scheme(), "http" | "https") {
            links.insert(absolute_url.to_string());
        }
    }

    let mut links: Vec<String> = links.into_iter().collect();
    links.sort();
    links.truncate(max_links);
    links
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
        .context("الاستخدام: cargo run -- https://example.com")?;

    let start_url = Url::parse(&input).context("الرابط المدخل غير صالح")?;

    if config.safety.allow_only_http_and_https
        && !matches!(start_url.scheme(), "http" | "https")
    {
        bail!("تُدعم روابط http:// و https:// فقط حسب config.toml");
    }

    let max_html_bytes = config
        .crawler
        .max_page_size_mb
        .saturating_mul(1024)
        .saturating_mul(1024);

    let client = Client::builder()
        .user_agent(&config.crawler.user_agent)
        .timeout(Duration::from_secs(config.crawler.request_timeout_seconds))
        .redirect(reqwest::redirect::Policy::limited(config.crawler.max_redirects))
        .build()
        .context("تعذّر إنشاء عميل HTTP")?;

    println!("Luna Crawler v0.2");
    println!("Fetching: {start_url}");
    println!("Config loaded successfully.");
    println!(
        "Configured politeness: max_concurrent_requests={}, delay={}ms, respect_robots_txt={}",
        config.politeness.max_concurrent_requests,
        config.politeness.delay_between_requests_ms,
        config.politeness.respect_robots_txt
    );
    println!(
        "Configured safety: block_private_network_addresses={}",
        config.safety.block_private_network_addresses
    );
    println!("ملاحظة: فحص robots.txt وحظر الشبكات الخاصة ما زالا إعدادات فقط ولم يُفعّلا بعد.\n");

    info!(url = %start_url, "إرسال طلب HTTP");
    let response = client
        .get(start_url.clone())
        .send()
        .await
        .context("فشل الطلب")?;

    let final_url = response.url().clone();
    let status = response.status();
    println!("HTTP status: {status}");

    if !status.is_success() {
        bail!("أعاد الموقع حالة HTTP غير ناجحة: {status}");
    }

    if let Some(content_type) = response.headers().get(header::CONTENT_TYPE) {
        let content_type = content_type.to_str().unwrap_or("").to_ascii_lowercase();
        if !content_type.contains("text/html") && !content_type.contains("application/xhtml+xml") {
            bail!("الرابط لم يُعد صفحة HTML (Content-Type: {content_type})");
        }
    }

    if let Some(length) = response.content_length() {
        if (length as usize) > max_html_bytes {
            bail!("حجم الصفحة يتجاوز الحد المسموح في الإعدادات");
        }
    }

    let mut response = response;
    let mut html_bytes = Vec::new();

    while let Some(chunk) = response.chunk().await.context("تعذّر قراءة جسم الاستجابة")? {
        if html_bytes.len().saturating_add(chunk.len()) > max_html_bytes {
            bail!("تجاوزت الصفحة الحد المسموح في الإعدادات أثناء التنزيل");
        }
        html_bytes.extend_from_slice(&chunk);
    }

    let html = String::from_utf8_lossy(&html_bytes);
    let document = Html::parse_document(&html);

    let title_selector = Selector::parse("title").expect("محدد title صالح");
    let title = document
        .select(&title_selector)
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
        .unwrap_or_else(|| "(بدون عنوان)".to_string());

    let page_text = extract_clean_text(&document);

    println!("\nTitle: {title}");
    println!("Extracted text: {} characters", page_text.chars().count());
    println!("\nText preview:");
    let preview: String = page_text.chars().take(700).collect();
    println!(
        "{}",
        if preview.is_empty() {
            "(لا يوجد نص في body)"
        } else {
            &preview
        }
    );

    let links = extract_links(&document, &final_url, config.crawler.max_links_per_page);

    println!(
        "\nDiscovered links (up to {}):",
        config.crawler.max_links_per_page
    );
    if links.is_empty() {
        println!("لم يتم العثور على روابط صالحة.");
    } else {
        for (index, link) in links.iter().enumerate() {
            println!("{}. {}", index + 1, link);
        }
    }

    println!("\nانتهى. هذا النموذج يجلب صفحة واحدة ولا يزحف للروابط بشكل تكراري بعد.");
    Ok(())
}
