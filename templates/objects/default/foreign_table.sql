{# Métadonnées d'une table étrangère pour la génération du DDL. #}
SELECT n.nspname AS schema,
       c.relname AS name,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       fs.srvname AS server,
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
       COALESCE(pg_catalog.array_to_json(ft.ftoptions)::text, '[]') AS options,
       pg_catalog.obj_description(c.oid, 'pg_class') AS comment
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_foreign_table ft ON ft.ftrelid = c.oid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_foreign_server fs ON fs.oid = ft.ftserver
WHERE c.oid = {{ oid }}::oid
  AND c.relkind = 'f';
