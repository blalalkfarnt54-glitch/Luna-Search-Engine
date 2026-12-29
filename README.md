# Luna Search Engine

A standalone web crawler and search engine foundation for Luna AI.

## Current Status

This is the working MVP of Luna Search Engine (v0.5). It can:

- Crawl pages recursively using BFS with max_depth, max_pages, and same_host_only limits.
- Enforce SSRF protection (is_public_ip, DNS lookup, and pinned socket addresses) and strict redirect/size limits.
- Respect basic robots.txt rules with per-host caching and request politeness delays.
- Extract titles, clean body text (skipping script, style, and noscript), and normalized links.
- Save crawled records to crawl_results.jsonl and export results.json for the web UI.
- Search saved results from the CLI (cargo run -- search "query") and via search.html.

## Requirements

- Rust stable
- Cargo
- Python 3 (used in CI to export results.json from crawl_results.jsonl)

## Run

Crawl a starting URL:
cargo run -- [https://example.com](https://example.com)

Search crawled results from the CLI:
cargo run -- search "example"

## Project Structure

Luna-Search-Engine/
├── .github/
│   └── workflows/
│       └── ci.yml
├── src/
│   └── main.rs
├── Cargo.toml
├── config.toml
├── README.md
├── LICENSE
├── search.html
└── results.json

## Future Development

1. Local Search Index (e.g., SQLite FTS5)
2. Hosted Search API
3. Direct Integration Inside the Luna App
4. Scheduled Multi-Source Crawls & Ranking Improvements

## Responsible Crawling

The crawler must respect robots.txt, website terms, rate limits, and access restrictions. It must also block requests to private and internal network addresses.

## License

MIT
