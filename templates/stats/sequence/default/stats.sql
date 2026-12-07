{# Statistiques d'une séquence (adapté de pgAdmin4 sequences/default/stats.sql). #}
SELECT
    pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(cl.oid)) AS "Taille",
    statio.blks_read AS "Blocs lus (disque)",
    statio.blks_hit AS "Blocs touchés (cache)",
    CASE WHEN COALESCE(statio.blks_hit, 0) + COALESCE(statio.blks_read, 0) > 0
         THEN round(100.0 * statio.blks_hit / (statio.blks_hit + statio.blks_read), 2) || ' %'
         ELSE NULL
    END AS "Ratio de cache"
FROM pg_catalog.pg_class cl
LEFT JOIN pg_catalog.pg_statio_all_sequences statio ON statio.relid = cl.oid
WHERE cl.oid = {{ oid }}::oid;
