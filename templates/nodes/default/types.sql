{# Types utilisateur d'un schéma (composites, énumérations, intervalles, types de base). #}
SELECT t.typname, t.oid
FROM pg_catalog.pg_type t
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
LEFT JOIN pg_catalog.pg_class ct ON ct.oid = t.typrelid AND ct.relkind <> 'c'
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND t.typtype NOT IN ('d', 'm')
  AND NOT (t.typelem <> 0 AND t.typlen = -1 AND t.typname LIKE E'\\_%')
  AND ct.oid IS NULL
ORDER BY t.typname;
