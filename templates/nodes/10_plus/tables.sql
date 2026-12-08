{# Tables d'un schéma, partitionnées incluses (PG 10+), partitions masquées. #}
SELECT c.relname, c.oid, c.relkind::text
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind IN ('r', 'p')
  AND NOT c.relispartition
ORDER BY c.relname;
