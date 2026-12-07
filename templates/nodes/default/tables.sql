{# Tables d'un schéma (avant PG 10 : pas de tables partitionnées). Colonnes : libellé, oid. #}
SELECT c.relname, c.oid
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind = 'r'
ORDER BY c.relname;
