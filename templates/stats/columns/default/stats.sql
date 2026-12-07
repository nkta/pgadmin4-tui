{# Statistiques du dossier Colonnes d'une table ou vue matérialisée. #}
SELECT
    a.attname AS "Colonne",
    s.null_frac AS "Fraction NULL",
    s.avg_width AS "Largeur moy.",
    s.n_distinct AS "Valeurs distinctes",
    s.correlation AS "Corrélation",
    s.most_common_vals::text AS "Valeurs fréquentes"
FROM pg_catalog.pg_attribute a
LEFT JOIN pg_catalog.pg_stats s
  ON s.schemaname = {{ schema|qtLiteral(conn) }}
 AND s.tablename = {{ table|qtLiteral(conn) }}
 AND s.attname = a.attname
WHERE a.attrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
  AND a.attnum > 0
  AND NOT a.attisdropped
ORDER BY a.attnum;
