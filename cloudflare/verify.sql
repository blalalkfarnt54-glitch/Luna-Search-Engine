-- Luna Search: فحوصات اختيارية لقاعدة luna-search-db
-- نفّذ كل أمر على حدة في تبويب Console داخل قاعدة D1.

-- 1) عدد الصفحات المخزنة
SELECT COUNT(*) AS pages_count FROM pages;

-- 2) عرض الزنادات (triggers) التي تبقي فهرس البحث متزامنًا
--    المفروض تشوف 3 زنادات: INSERT / UPDATE / DELETE على جدول pages
SELECT name FROM sqlite_master WHERE type = 'trigger';

-- 3) إعادة بناء فهرس البحث كاملًا (آمن في أي وقت، نفّذه إذا كانت نتائج البحث ناقصة)
INSERT INTO pages_fts(pages_fts) VALUES('rebuild');

-- 4) تجربة البحث مباشرة من القاعدة
SELECT p.url, p.title
  FROM pages_fts JOIN pages p ON p.id = pages_fts.rowid
 WHERE pages_fts MATCH 'example'
 ORDER BY bm25(pages_fts)
 LIMIT 10;

-- ============================================================
-- 5) فقط إذا كان الأمر (2) لم يرجّع أي زنادات، نفّذ هذه الأوامر
--    لإنشاء المزامنة. إذا كانت الزنادات موجودة فلا تعِد إنشاءها
--    حتى لا تتضاعف الإدخالات في الفهرس.
-- ============================================================
-- CREATE TRIGGER IF NOT EXISTS pages_ai AFTER INSERT ON pages BEGIN
--   INSERT INTO pages_fts(rowid, title, text_preview)
--   VALUES (new.id, new.title, new.text_preview);
-- END;
-- CREATE TRIGGER IF NOT EXISTS pages_ad AFTER DELETE ON pages BEGIN
--   INSERT INTO pages_fts(pages_fts, rowid, title, text_preview)
--   VALUES ('delete', old.id, old.title, old.text_preview);
-- END;
-- CREATE TRIGGER IF NOT EXISTS pages_au AFTER UPDATE ON pages BEGIN
--   INSERT INTO pages_fts(pages_fts, rowid, title, text_preview)
--   VALUES ('delete', old.id, old.title, old.text_preview);
--   INSERT INTO pages_fts(rowid, title, text_preview)
--   VALUES (new.id, new.title, new.text_preview);
-- END;
