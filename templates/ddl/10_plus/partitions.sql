{# Partitions (et sous-partitions) d'une table partitionnée (PG 10+). #}
WITH RECURSIVE parts AS (
    SELECT c.oid,
           n.nspname AS schema,
           c.relname AS name,
           pn.nspname AS parent_schema,
           pc.relname AS parent_name,
           pg_catalog.pg_get_expr(c.relpartbound, c.oid) AS bound,
           CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END AS partition_def,
           CASE WHEN c.relpersistence = 'u' THEN 't' ELSE 'f' END AS unlogged,
           t.spcname AS tablespace,
           pg_catalog.pg_get_userbyid(c.relowner) AS owner,
           pg_catalog.obj_description(c.oid, 'pg_class') AS comment,
           1 AS level
    FROM pg_catalog.pg_inherits i
    JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
    JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
    LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = c.reltablespace
    WHERE i.inhparent = {{ oid }}::oid
      AND c.relispartition
    UNION ALL
    SELECT c.oid,
           n.nspname,
           c.relname,
           pn.nspname,
           pc.relname,
           pg_catalog.pg_get_expr(c.relpartbound, c.oid),
           CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END,
           CASE WHEN c.relpersistence = 'u' THEN 't' ELSE 'f' END,
           t.spcname,
           pg_catalog.pg_get_userbyid(c.relowner),
           pg_catalog.obj_description(c.oid, 'pg_class'),
           p.level + 1
    FROM parts p
    JOIN pg_catalog.pg_inherits i ON i.inhparent = p.oid
    JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
    JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
    LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = c.reltablespace
    WHERE c.relispartition
)
SELECT schema,
       name,
       parent_schema,
       parent_name,
       bound,
       partition_def,
       unlogged,
       tablespace,
       owner,
       comment
FROM parts
ORDER BY level, schema, name;
