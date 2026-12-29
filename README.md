# Luna Search Engine

A standalone web crawler and search engine foundation for Luna AI.

## Current Status

This is the working MVP of Luna Search Engine (v0.5). It can:

- Crawl pages recursively using BFS with max_depth, max_pages, and same_host_only limits.
- Resume interrupted crawls: saved pages in crawl_results.jsonl are skipped and their pending links are re-queued automatically.
- Enforce SSRF protection (is_public_ip, DNS lookup, and pinned socket addresses) and strict redirect/size limits.
- Respect basic robots.txt rules with per-host caching and request politeness delays.
- Extract titles, clean body text (skipping script, style, and noscript), and normalized links.
- Save crawled records to crawl_results.jsonl and upload them to Cloudflare D1 for the hosted search API.
- Search saved results from the CLI (cargo run -- search "query") and via the web UI (index.html on GitHub Pages).

## Architecture

Crawler (Rust) -> crawl_results.jsonl -> Cloudflare D1 (pages + pages_fts FTS5)
-> Cloudflare Worker (luna-search-api) -> index.html on GitHub Pages.

- cloudflare/worker.js: the Worker source (search /?q= and AI answers /ask?q=). Bindings: DB (D1 luna-search-db) and AI (Workers AI).
- cloudflare/verify.sql: optional D1 console checks (page count, triggers, index rebuild).
- scripts/upload_to_d1.py: uploads crawl_results.jsonl to D1 (idempotent upserts).
- .github/workflows/ci.yml: manual workflow that crawls a few seed sites in small batches and uploads to D1.

## Requirements

- Rust stable
- Cargo
- Python 3 (used to upload results to D1)

## Run

Crawl a starting URL:
cargo run -- [https://example.com](https://example.com)

Search crawled results from the CLI:
cargo run -- search "example"

Upload crawled pages to D1 (needs CF_API_TOKEN and CF_ACCOUNT_ID):
python3 scripts/upload_to_d1.py crawl_results.jsonl

## Large Crawls (200k pages)

config.toml targets max_pages = 200000 and max_depth = 4 for long local runs:

- A 200k-page crawl takes roughly 5-7 days of continuous runtime (about 2-3 seconds per page with the politeness delay). Run it on your own machine or a server, not in GitHub Actions (jobs are time-limited).
- If the run stops, just start it again with the same seed URL: it resumes from crawl_results.jsonl instead of starting over.
- Override the budget per run without editing config.toml:
  LUNA_MAX_PAGES=1000 LUNA_MAX_DEPTH=3 cargo run -- https://example.com
- The CI workflow uses these overrides to keep its runs short.
- Upload progress to D1 periodically with scripts/upload_to_d1.py; re-running it is safe.
- D1 free plan allows about 100k row writes per day, so spread large uploads across days.

## Project Structure

Luna-Search-Engine/
├── .github/
│   └── workflows/
│       └── ci.yml
├── cloudflare/
│   ├── worker.js
│   └── verify.sql
├── scripts/
│   └── upload_to_d1.py
├── src/
│   └── main.rs
├── Cargo.toml
├── config.toml
├── README.md
├── LICENSE
├── index.html
└── results.json

## Future Development

1. Ranking improvements and scheduled multi-source crawls
2. Direct Integration Inside the Luna App
3. Sharding across multiple D1 databases beyond 200k pages

## Responsible Crawling

The crawler must respect robots.txt, website terms, rate limits, and access restrictions. It must also block requests to private and internal network addresses.

## License
MIT
