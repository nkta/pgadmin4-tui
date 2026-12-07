{# Statistiques d'une contrainte adossée à un index (PG 16+, adapté de pgAdmin4 index_constraint/16_plus/stats.sql). #}
SELECT
    cl.relname AS "Index associé",
    pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(cl.oid)) AS "Taille",
    stat.idx_scan AS "Parcours d'index (idx_scan)",
    stat.last_idx_scan AS "Dernier parcours d'index",
    stat.idx_tup_read AS "Tuples lus",
    stat.idx_tup_fetch AS "Tuples récupérés",
    statio.idx_blks_read AS "Blocs lus (disque)",
    statio.idx_blks_hit AS "Blocs touchés (cache)",
    CASE WHEN COALESCE(statio.idx_blks_hit, 0) + COALESCE(statio.idx_blks_read, 0) > 0
         THEN round(100.0 * statio.idx_blks_hit / (statio.idx_blks_hit + statio.idx_blks_read), 2) || ' %'
         ELSE NULL
    END AS "Ratio de cache"
FROM pg_catalog.pg_constraint con
JOIN pg_catalog.pg_class cl ON cl.oid = con.conindid
LEFT JOIN pg_catalog.pg_stat_all_indexes stat ON stat.indexrelid = cl.oid
LEFT JOIN pg_catalog.pg_statio_all_indexes statio ON statio.indexrelid = cl.oid
WHERE con.oid = {{ oid }}::oid
  AND con.conindid <> 0;
