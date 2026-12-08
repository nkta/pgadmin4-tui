{# Tables étrangères d'un schéma. #}
SELECT c.relname, c.oid
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind = 'f'
ORDER BY c.relname;
