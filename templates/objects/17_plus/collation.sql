{# Métadonnées d'une collation pour le DDL (PostgreSQL 17+). #}
SELECT n.nspname AS schema,
       c.collname AS name,
       pg_catalog.pg_get_userbyid(c.collowner) AS owner,
       CASE c.collprovider WHEN 'i' THEN 'icu' WHEN 'b' THEN 'builtin' WHEN 'c' THEN 'libc' END AS provider,
       c.colllocale AS locale,
       c.collcollate AS lc_collate,
       c.collctype AS lc_ctype,
       c.collisdeterministic::text AS is_deterministic,
       c.collicurules AS rules,
       c.collversion AS version,
       pg_catalog.obj_description(c.oid, 'pg_collation') AS comment
FROM pg_catalog.pg_collation c
JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
WHERE c.oid = {{ oid }}::oid;
