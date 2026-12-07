{# Index d'une table, hors index liés aux contraintes (PK, UNIQUE, EXCLUDE). #}
SELECT ci.relname AS name,
       pg_catalog.pg_get_indexdef(ci.oid) AS definition,
       pg_catalog.obj_description(ci.oid, 'pg_class') AS comment
FROM pg_catalog.pg_index i
JOIN pg_catalog.pg_class ci ON ci.oid = i.indexrelid
WHERE i.indrelid = {{ oid }}::oid
  AND NOT EXISTS (
      SELECT 1
      FROM pg_catalog.pg_constraint con
      WHERE con.conrelid = i.indrelid
        AND con.conindid = i.indexrelid
        AND con.contype IN ('p', 'u', 'x')
  )
ORDER BY ci.relname;
