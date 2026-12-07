{# Colonnes d'une table ou d'une vue, pour l'arbre. #}
SELECT a.attname || ' : ' || pg_catalog.format_type(a.atttypid, a.atttypmod), NULL
FROM pg_catalog.pg_attribute a
WHERE a.attrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
  AND a.attnum > 0 AND NOT a.attisdropped
ORDER BY a.attnum;
