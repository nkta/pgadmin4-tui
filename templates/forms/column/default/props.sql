{# Propriétés actuelles d'une colonne pour le formulaire d'édition (F4). #}
SELECT a.attnum::text AS attnum,
       a.attname AS name,
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
       CASE WHEN a.attnotnull THEN 't' ELSE 'f' END AS not_null,
       COALESCE(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') AS default_expr,
       COALESCE(pg_catalog.col_description(a.attrelid, a.attnum), '') AS comment,
       CASE WHEN a.attstattarget = -1 THEN '' ELSE a.attstattarget::text END AS statistics
FROM pg_catalog.pg_attribute a
JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relname = {{ table|qtLiteral(conn) }}
  AND a.attname = {{ column|qtLiteral(conn) }}
  AND a.attnum > 0
  AND NOT a.attisdropped;
