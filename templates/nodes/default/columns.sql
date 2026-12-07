{# Colonnes d'une table, pour l'onglet Propriétés. #}
SELECT a.attnum AS "#",
       a.attname AS "colonne",
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS "type",
       CASE WHEN a.attnotnull THEN 'oui' ELSE '' END AS "not null",
       pg_catalog.pg_get_expr(d.adbin, d.adrelid) AS "défaut"
FROM pg_catalog.pg_attribute a
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE a.attrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
  AND a.attnum > 0 AND NOT a.attisdropped
ORDER BY a.attnum;
