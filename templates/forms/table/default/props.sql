{# Propriétés générales d'une table pour le formulaire d'édition (F4). #}
SELECT c.oid::text AS oid,
       n.nspname AS schema,
       c.relname AS name,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       COALESCE(t.spcname, '') AS tablespace,
       COALESCE(pg_catalog.obj_description(c.oid, 'pg_class'), '') AS comment,
       COALESCE(pg_catalog.array_to_json(c.reloptions)::text, '[]') AS reloptions
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = c.reltablespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relname = {{ table|qtLiteral(conn) }}
  AND c.relkind IN ('r', 'p');
