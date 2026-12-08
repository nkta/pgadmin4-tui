{# Domaines d'un schéma. #}
SELECT d.typname, d.oid
FROM pg_catalog.pg_type d
JOIN pg_catalog.pg_namespace n ON n.oid = d.typnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND d.typtype = 'd'
ORDER BY d.typname;
