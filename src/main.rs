use anyhow::{bail, Context, Result};
use reqwest::{header, Client};
use scraper::{Html, Selector};
use std::collections::HashSet;
use std::time::Duration;
use tracing::{info, warn};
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
        .context("الاستخدام: cargo run -- https://example.com")?;

    let start_url = Url::parse(&input).context("الرابط المدخل غير صالح")?;
    if !matches!(start_url.scheme(), "http" | "https") {
        bail!("تُدعم روابط http:// و https:// فقط");
    }

    let client = Client::builder()
        .user_agent("LunaSearchBot/0.1 (+crawler; contact: add-your-contact)")
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .context("تعذّر إنشاء عميل HTTP")?;

    info!(url = %start_url, "جاري جلب الصفحة");

    let response = client
        .get(start_url.clone())
        .send()
        .await
        .context("فشل الطلب")?;

    let final_url = response.url().clone();
    let status = response.status();
    info!(%status, final_url = %final_url, "تم استلام الاستجابة");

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
        if length as usize > MAX_HTML_BYTES {
            bail!("حجم الصفحة يتجاوز حد الأمان البالغ 2 ميجابايت");
        }
    }

    let mut response = response;
    let mut html_bytes = Vec::new();

    while let Some(chunk) = response.chunk().await.context("تعذّر قراءة جسم الاستجابة")? {
        if html_bytes.len().saturating_add(chunk.len()) > MAX_HTML_BYTES {
            bail!("تجاوزت الصفحة حد الأمان (2 ميجابايت) أثناء التنزيل");
        }
        html_bytes.extend_from_slice(&chunk);
    }

    let html = String::from_utf8_lossy(&html_bytes);
    let document = Html::parse_document(&html);

    let title_selector = Selector::parse("title").expect("محدد title صالح");
    let title = document
        .select(&title_selector)
        .next()
        .map(|el| {
            el.text()
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "(بدون عنوان)".to_string());

    let skip_selector = Selector::parse("script, style, noscript").expect("محدد استبعاد صالح");
    let skipped_nodes: HashSet<_> = document.select(&skip_selector).map(|el| el.id()).collect();

    let text_selector = Selector::parse("body").expect("محدد body صالح");
    let page_text = document
        .select(&text_selector)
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
        .unwrap_or_default();

    println!("\nالعنوان: {title}");
    println!("النص المستخرج: {} حرفًا", page_text.chars().count());
    println!("\nمعاينة النص:");
    let preview: String = page_text.chars().take(700).collect();
    println!(
        "{}",
        if preview.is_empty() {
            "(لا يوجد نص في body)"
        } else {
            &preview
        }
    );

    let link_selector = Selector::parse("a[href]").expect("محدد الروابط صالح");
    let mut links = HashSet::new();

    for element in document.select(&link_selector) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };

        let Ok(mut absolute_url) = final_url.join(href) else {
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
    links.truncate(MAX_LINKS);

    println!("\nالروابط المكتشفة (حتى {MAX_LINKS}):");
    if links.is_empty() {
        println!("لم يتم العثور على روابط صالحة.");
    } else {
        for (index, link) in links.iter().enumerate() {
            println!("{}. {}", index + 1, link);
        }
    }

    println!("\nانتهى. هذه النسخة الأولى تجلب صفحة واحدة ولا تزحف للروابط بشكل تكراري.");
    Ok(())
}
