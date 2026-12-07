{# Statistiques du dossier Vues matérialisées d'un schéma, triées par taille décroissante. #}
SELECT
    c.relname AS "Nom",
    pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(c.oid)) AS "Taille totale",
    pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(c.oid)) AS "Taille données",
    pg_catalog.pg_size_pretty(pg_catalog.pg_indexes_size(c.oid)) AS "Taille index",
    CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::bigint END AS "Lignes estimées",
    st.n_live_tup AS "Tuples vivants",
    st.n_dead_tup AS "Tuples morts",
    st.seq_scan AS "Seq scans",
    st.idx_scan AS "Idx scans"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_stat_all_tables st ON st.relid = c.oid
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind = 'm'
ORDER BY pg_catalog.pg_total_relation_size(c.oid) DESC NULLS LAST, c.relname;
