name: Run Luna Crawler

on:
  workflow_dispatch: # يسمحلك تشغله يدوي بضغطة زر
  push:
    branches: [main]

permissions:
  contents: write

jobs:
  build-and-run:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable

      - name: Check code
        run: cargo check

      - name: Run crawler on example.com
        run: cargo run -- https://example.com

      - name: Build results.json for search.html
        run: |
          python3 - <<'EOF'
          import json, pathlib
          p = pathlib.Path("crawl_results.jsonl")
          items = []
          if p.exists():
              for line in p.read_text(encoding="utf-8").splitlines():
                  line = line.strip()
                  if line:
                      items.append(json.loads(line))
          pathlib.Path("results.json").write_text(
              json.dumps(items, ensure_ascii=False, indent=2),
              encoding="utf-8"
          )
          print(f"Wrote {len(items)} items to results.json")
          EOF

      - name: Commit results.json
        run: |
          git config user.name "github-actions[bot]"
          git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
          git add results.json
          git diff --cached --quiet || git commit -m "Update search results.json"
          git push
