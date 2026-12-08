{# Collations d'un schéma. #}
SELECT c.collname, c.oid
FROM pg_catalog.pg_collation c
JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
ORDER BY c.collname;
