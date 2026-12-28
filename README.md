
# Luna Search Engine

A standalone web crawler and search engine foundation for Luna AI.

## Current Status

This is the first crawler prototype. It can:

- Fetch one HTTP or HTTPS page.
- Extract the page title and body text.
- Discover up to 20 links from that page.
- Limit downloaded HTML to 2 MB.
- Apply request timeouts and redirect limits.

It does not yet crawl recursively, store pages, build a search index, or check robots.txt.

## Requirements

- Rust stable
- Cargo

## Run

```bash
cargo run -- https://example.com
```

## Project Structure

```text
Luna-Search-Engine/
├── Cargo.toml
├── README.md
└── src/
    └── main.rs
```

## Future Development

1. Recursive Web Crawler
2. Robots.txt Support
3. Content Extraction
4. Database Integration
5. Search Indexing
6. Search API
7. Automatic Page Updates

## Responsible Crawling

The crawler must respect robots.txt, website terms, rate limits, and access restrictions. It must also block requests to private and internal network addresses.

## License

MIT
