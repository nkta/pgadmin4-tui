{# Statistiques du dossier Index d'une table (PG 16+, ajoute last_idx_scan), triées par taille décroissante. #}
SELECT
    ci.relname AS "Nom",
    pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(ci.oid)) AS "Taille",
    st.idx_scan AS "Scans",
    st.last_idx_scan AS "Dernier scan",
    st.idx_tup_read AS "Tuples lus",
    st.idx_tup_fetch AS "Tuples récupérés",
    stio.idx_blks_read AS "Blocs lus",
    stio.idx_blks_hit AS "Blocs touchés",
    CASE WHEN COALESCE(stio.idx_blks_hit, 0) + COALESCE(stio.idx_blks_read, 0) > 0
         THEN round(100.0 * stio.idx_blks_hit / (stio.idx_blks_hit + stio.idx_blks_read), 2) || ' %'
         ELSE NULL
    END AS "Ratio de cache"
FROM pg_catalog.pg_index i
JOIN pg_catalog.pg_class ci ON ci.oid = i.indexrelid
LEFT JOIN pg_catalog.pg_stat_all_indexes st ON st.indexrelid = ci.oid
LEFT JOIN pg_catalog.pg_statio_all_indexes stio ON stio.indexrelid = ci.oid
WHERE i.indrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
ORDER BY pg_catalog.pg_relation_size(ci.oid) DESC NULLS LAST, ci.relname;
