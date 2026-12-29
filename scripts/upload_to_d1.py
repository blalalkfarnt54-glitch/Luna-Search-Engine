#!/usr/bin/env python3
"""Upload crawl_results.jsonl to the Cloudflare D1 `pages` table.

Set these environment variables before running:
  CF_API_TOKEN   - Cloudflare API token with Account > D1 > Edit permission
  CF_ACCOUNT_ID  - your Cloudflare account id
Then run: python3 scripts/upload_to_d1.py [crawl_results.jsonl]

Optional:
  CF_D1_DATABASE_ID - target a different database
  UPLOAD_OFFSET     - start from a specific row index (default: 0)

Safe to re-run: duplicate URLs are ignored via INSERT OR IGNORE.
"""
import json
import os
import sys
import time
import urllib.error
import urllib.request

BATCH_SIZE = 30  # 30 rows x 3 params = 90 bound params (D1 limit is 100)
DEFAULT_DB_ID = "5d892ba1-4184-432f-9ef4-1d1baaa214dd"  # luna-search-db


def load_rows(path):
    rows = {}
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            if not line.strip():
                continue
            try:
                page = json.loads(line)
            except json.JSONDecodeError:
                continue
            url = page.get("final_url") or page.get("url")
            if url:
                rows[url] = [
                    url,
                    page.get("title") or "",
                    (page.get("text_preview") or "")[:2000],
                ]
    return list(rows.values())


def post_query(api, headers, sql, params):
    body = json.dumps({"sql": sql, "params": params}).encode()
    for attempt in range(5):
        try:
            req = urllib.request.Request(api, body, headers)
            with urllib.request.urlopen(req, timeout=60) as resp:
                payload = json.loads(resp.read().decode())
            if payload.get("success"):
                return
            errors = payload.get("errors") or []
            raise RuntimeError(f"D1 rejected the query: {errors}")
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode()[:500]
            if exc.code in (429, 500, 502, 503, 504) and attempt < 4:
                wait = 2 ** (attempt + 1)
                print(f"  HTTP {exc.code}, retrying in {wait}s ...", flush=True)
                time.sleep(wait)
                continue
            if exc.code == 429:
                sys.exit(
                    "D1 daily write limit reached. Re-run tomorrow with UPLOAD_OFFSET "
                    "set to the last uploaded count to resume faster."
                )
            sys.exit(f"D1 error {exc.code}: {detail}")
        except urllib.error.URLError as exc:
            if attempt < 4:
                time.sleep(2 ** (attempt + 1))
                continue
            sys.exit(f"Network error: {exc}")
    sys.exit("D1 upload failed after retries")


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else "crawl_results.jsonl"
    token = os.environ.get("CF_API_TOKEN", "").strip()
    account = os.environ.get("CF_ACCOUNT_ID", "").strip()
    db_id = os.environ.get("CF_D1_DATABASE_ID", DEFAULT_DB_ID).strip()
    if not token or not account:
        sys.exit("Set CF_API_TOKEN and CF_ACCOUNT_ID environment variables first.")

    try:
        offset = max(0, int(os.environ.get("UPLOAD_OFFSET", "0").strip()))
    except ValueError:
        sys.exit("UPLOAD_OFFSET must be an integer.")

    rows = load_rows(path)
    if not rows:
        sys.exit(f"No pages found in {path}. Run the crawler first.")

    if offset >= len(rows):
        print(f"Nothing to upload: offset ({offset}) >= total rows ({len(rows)}).")
        return

    api = f"https://api.cloudflare.com/client/v4/accounts/{account}/d1/database/{db_id}/query"
    headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json"}

    total = len(rows)
    uploaded_in_run = 0
    for start in range(offset, total, BATCH_SIZE):
        chunk = rows[start:start + BATCH_SIZE]
        sql = (
            "INSERT OR IGNORE INTO pages (url, title, text_preview) VALUES "
            + ",".join(["(?,?,?)"] * len(chunk))
        )
        post_query(api, headers, sql, [v for row in chunk for v in row])
        uploaded_in_run += len(chunk)
        print(f"Uploaded {min(start + BATCH_SIZE, total)}/{total}", flush=True)
        time.sleep(0.5)

    print(f"Done. {uploaded_in_run} row(s) processed (offset={offset}, total={total}).")


if __name__ == "__main__":
    main()
