{# Métadonnées d'une partition de table (PG 10+) pour la génération du DDL. #}
SELECT n.nspname AS schema,
       c.relname AS name,
       pn.nspname AS parent_schema,
       pc.relname AS parent_name,
       pg_catalog.pg_get_expr(c.relpartbound, c.oid) AS bound,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       CASE WHEN c.relpersistence = 'u' THEN 't' ELSE 'f' END AS unlogged,
       CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END AS partition_def,
       t.spcname AS tablespace,
       COALESCE(pg_catalog.array_to_json(c.reloptions)::text, '[]') AS reloptions,
       pg_catalog.obj_description(c.oid, 'pg_class') AS comment
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_inherits i ON i.inhrelid = c.oid
JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = c.reltablespace
WHERE c.oid = {{ oid }}::oid
  AND c.relispartition
LIMIT 1;
