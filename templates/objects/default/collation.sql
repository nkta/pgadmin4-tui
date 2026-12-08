{# Métadonnées d'une collation pour le DDL (PostgreSQL < 10). #}
SELECT n.nspname AS schema,
       c.collname AS name,
       pg_catalog.pg_get_userbyid(c.collowner) AS owner,
       NULL::text AS provider,
       NULL::text AS locale,
       c.collcollate AS lc_collate,
       c.collctype AS lc_ctype,
       'true'::text AS is_deterministic,
       NULL::text AS rules,
       NULL::text AS version,
       pg_catalog.obj_description(c.oid, 'pg_collation') AS comment
FROM pg_catalog.pg_collation c
JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
WHERE c.oid = {{ oid }}::oid;
