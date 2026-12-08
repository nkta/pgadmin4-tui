{# Tables d'une publication (PostgreSQL 10-14). #}
SELECT n.nspname AS schema,
       c.relname AS name,
       '[]'::text AS columns_json,
       NULL::text AS where_clause
FROM pg_catalog.pg_publication_rel pr
JOIN pg_catalog.pg_class c ON c.oid = pr.prrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE pr.prpubid = {{ oid }}::oid
ORDER BY n.nspname, c.relname;
