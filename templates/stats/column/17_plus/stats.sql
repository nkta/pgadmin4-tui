{# Statistiques d'une colonne (PG 17+, adapté de pgAdmin4 columns/17_plus/stats.sql). #}
SELECT
    s.null_frac AS "Fraction NULL",
    s.avg_width AS "Largeur moyenne (octets)",
    s.n_distinct AS "Valeurs distinctes",
    s.most_common_vals::text AS "Valeurs les plus fréquentes",
    s.most_common_freqs::text AS "Fréquences les plus courantes",
    s.histogram_bounds::text AS "Bornes d'histogramme",
    s.correlation AS "Corrélation",
    s.most_common_elems::text AS "Éléments les plus fréquents",
    s.most_common_elem_freqs::text AS "Fréquences d'éléments",
    s.elem_count_histogram::text AS "Histogramme nombre d'éléments",
    s.range_length_histogram::text AS "Histogramme longueurs d'intervalle",
    s.range_empty_frac AS "Fraction intervalles vides",
    s.range_bounds_histogram::text AS "Histogramme bornes d'intervalle"
FROM pg_catalog.pg_attribute a
JOIN pg_catalog.pg_stats s
  ON s.schemaname = {{ schema|qtLiteral(conn) }}
 AND s.tablename = {{ table|qtLiteral(conn) }}
 AND s.attname = a.attname
WHERE a.attrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
  AND a.attnum = {{ attnum }};
