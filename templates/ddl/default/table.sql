{# Métadonnées d'une table pour la génération du DDL (avant PG 10). #}
SELECT n.nspname AS schema,
       c.relname AS name,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       CASE WHEN c.relpersistence = 'u' THEN 't' ELSE 'f' END AS unlogged,
       t.spcname AS tablespace,
       COALESCE(pg_catalog.array_to_json(c.reloptions)::text, '[]') AS reloptions,
       CASE WHEN c.relrowsecurity THEN 't' ELSE 'f' END AS rls_enabled,
       CASE WHEN c.relforcerowsecurity THEN 't' ELSE 'f' END AS rls_forced,
       pg_catalog.obj_description(c.oid, 'pg_class') AS description,
       COALESCE(
           (SELECT pg_catalog.array_to_json(ARRAY(
               SELECT pg_catalog.quote_ident(pn.nspname) || '.' || pg_catalog.quote_ident(pc.relname)
               FROM pg_catalog.pg_inherits i
               JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
               JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
               WHERE i.inhrelid = c.oid
               ORDER BY i.inhseqno
           )))::text,
           '[]'
       ) AS inherits,
       'f' AS is_partitioned,
       NULL::text AS partition_def,
       NULL::text AS access_method
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = c.reltablespace
WHERE c.oid = {{ oid }}::oid
  AND c.relkind = 'r';
