{# Métadonnées d'une table pour la génération du DDL (PG 12+, méthode d'accès incluse). #}
SELECT n.nspname AS schema,
       c.relname AS name,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       CASE WHEN c.relpersistence = 'u' THEN 't' ELSE 'f' END AS unlogged,
       t.spcname AS tablespace,
       COALESCE(pg_catalog.array_to_json(c.reloptions)::text, '[]') AS reloptions,
       CASE WHEN c.relrowsecurity THEN 't' ELSE 'f' END AS rls_enabled,
       CASE WHEN c.relforcerowsecurity THEN 't' ELSE 'f' END AS rls_forced,
       pg_catalog.obj_description(c.oid, 'pg_class') AS description,
       CASE WHEN NOT c.relispartition THEN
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
           )
       ELSE '[]' END AS inherits,
       CASE WHEN c.relkind = 'p' THEN 't' ELSE 'f' END AS is_partitioned,
       CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END AS partition_def,
       CASE WHEN am.amname IS NOT NULL
                 AND am.amname <> current_setting('default_table_access_method')
            THEN am.amname END AS access_method
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = c.reltablespace
LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam
WHERE c.oid = {{ oid }}::oid
  AND c.relkind IN ('r', 'p');
