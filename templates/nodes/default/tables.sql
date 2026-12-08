{# Tables d'un schéma (PG < 10). #}
SELECT c.relname, c.oid, c.relkind::text
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind = 'r'
ORDER BY c.relname;
