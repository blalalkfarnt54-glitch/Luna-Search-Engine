// Luna Search API — Cloudflare Worker
//
// Required bindings (Worker > Settings > Bindings):
//   DB : D1 database  -> luna-search-db
//   AI : Workers AI   (used by /ask only)
//
// Endpoints:
//   GET /?q=word     -> { results: [{ url, title, text_preview }] }
//   GET /ask?q=word  -> { answer, sources }  (429 when asked too often)

const CORS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type",
};
const JSON_HEADERS = { ...CORS, "Content-Type": "application/json; charset=utf-8" };
const SEARCH_LIMIT = 20;
const ASK_SOURCES = 5;
const ASK_COOLDOWN_MS = 60000;
const ASK_MODEL = "@cf/meta/llama-3.1-8b-instruct";

// Best-effort per-isolate rate limit for /ask.
const askHits = new Map();

function json(data, status = 200) {
  return new Response(JSON.stringify(data), { status, headers: JSON_HEADERS });
}

// Quote each term so FTS5 treats it literally; trailing * enables prefix match.
function ftsQuery(q) {
  return q
    .split(/\s+/)
    .filter(Boolean)
    .map((t) => '"' + t.replace(/"/g, '""') + '"*')
    .join(" ");
}

async function searchPages(env, q, limit) {
  const { results } = await env.DB.prepare(
    `SELECT p.url, p.title, p.text_preview
       FROM pages_fts JOIN pages p ON p.id = pages_fts.rowid
      WHERE pages_fts MATCH ?1
      ORDER BY bm25(pages_fts)
      LIMIT ?2`
  )
    .bind(ftsQuery(q), limit)
    .all();
  return results || [];
}

async function handleAsk(request, env, q) {
  const ip = request.headers.get("CF-Connecting-IP") || "unknown";
  const now = Date.now();
  if (now - (askHits.get(ip) || 0) < ASK_COOLDOWN_MS) {
    return json({ error: "rate limited" }, 429);
  }
  askHits.set(ip, now);
  if (askHits.size > 5000) askHits.clear();

  const pages = await searchPages(env, q, ASK_SOURCES);
  if (!pages.length) {
    return json({ answer: "ما لقيت صفحات مناسبة في الفهرس لهالسؤال.", sources: [] });
  }

  const context = pages
    .map((p, i) => `[${i + 1}] ${p.title}\n${(p.text_preview || "").slice(0, 800)}`)
    .join("\n\n");

  const ai = await env.AI.run(ASK_MODEL, {
    messages: [
      {
        role: "system",
        content:
          "أنت مساعد بحث اسمه Luna. أجب بالعربية بإيجاز اعتمادًا على المقتطفات المعطاة فقط، " +
          "واستشهد بأرقام المصادر مثل [1]. إذا لم يوجد الجواب في المقتطفات فقل إنك لا تعرف.",
      },
      { role: "user", content: `المقتطفات:\n${context}\n\nالسؤال: ${q}` },
    ],
    max_tokens: 512,
  });

  return json({
    answer: ai.response || "",
    sources: pages.map((p) => ({ url: p.url, title: p.title })),
  });
}

export default {
  async fetch(request, env) {
    if (request.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: CORS });
    }
    const url = new URL(request.url);
    const q = (url.searchParams.get("q") || "").trim();
    if (!q) return json({ error: "missing q parameter" }, 400);

    try {
      if (url.pathname === "/ask") return await handleAsk(request, env, q);
      if (url.pathname === "/" || url.pathname === "") {
        return json({ results: await searchPages(env, q, SEARCH_LIMIT) });
      }
      return json({ error: "not found" }, 404);
    } catch (err) {
      return json({ error: String(err && err.message ? err.message : err) }, 500);
    }
  },
};
