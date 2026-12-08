{# Partitions directes d'une table partitionnée (PG 10+). #}
SELECT n.nspname AS schema,
       c.relname AS name,
       c.oid,
       pg_catalog.pg_get_expr(c.relpartbound, c.oid) AS bound,
       c.relkind::text AS relkind
FROM pg_catalog.pg_inherits i
JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
WHERE pn.nspname = {{ schema|qtLiteral(conn) }}
  AND pc.relname = {{ table|qtLiteral(conn) }}
  AND c.relispartition
ORDER BY c.relname;
