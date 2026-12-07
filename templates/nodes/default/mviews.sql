{# Vues matérialisées d'un schéma (PG 9.3+). #}
SELECT c.relname, c.oid
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind = 'm'
ORDER BY c.relname;
