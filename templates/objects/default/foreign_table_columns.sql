{# Colonnes d'une table étrangère (y compris options FDW de colonne). #}
SELECT a.attname AS name,
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
       CASE WHEN col.collname IS NOT NULL AND col.oid <> t.typcollation
            THEN pg_catalog.quote_ident(coln.nspname) || '.' || pg_catalog.quote_ident(col.collname)
       END AS collation,
       CASE WHEN a.attnotnull THEN 't' ELSE 'f' END AS not_null,
       pg_catalog.pg_get_expr(d.adbin, d.adrelid) AS default_expr,
       COALESCE(pg_catalog.array_to_json(a.attfdwoptions)::text, '[]') AS options
FROM pg_catalog.pg_attribute a
JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_catalog.pg_collation col ON col.oid = a.attcollation
LEFT JOIN pg_catalog.pg_namespace coln ON coln.oid = col.collnamespace
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE a.attrelid = {{ oid }}::oid
  AND a.attnum > 0
  AND NOT a.attisdropped
  AND a.attislocal
ORDER BY a.attnum;
