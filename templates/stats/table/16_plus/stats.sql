{# Statistiques d'une table ou vue matérialisée (PG 16+, adapté de pgAdmin4 tables/16_plus/stats.sql). #}
SELECT
    pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(cl.oid)) AS "Taille (table)",
    pg_catalog.pg_size_pretty(pg_catalog.pg_indexes_size(cl.oid)) AS "Taille (index)",
    CASE WHEN cl.reltoastrelid = 0 THEN NULL
         ELSE pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(cl.reltoastrelid))
    END AS "Taille (TOAST)",
    pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(cl.oid)) AS "Taille totale",
    CASE WHEN cl.reltuples < 0 THEN NULL ELSE cl.reltuples::bigint END AS "Lignes estimées",
    stat.seq_scan AS "Parcours séquentiels (seq_scan)",
    stat.seq_tup_read AS "Tuples lus (seq)",
    stat.last_seq_scan AS "Dernier parcours séquentiel",
    stat.idx_scan AS "Parcours d'index (idx_scan)",
    stat.idx_tup_fetch AS "Tuples récupérés (index)",
    stat.last_idx_scan AS "Dernier parcours d'index",
    stat.n_tup_ins AS "Tuples insérés",
    stat.n_tup_upd AS "Tuples mis à jour",
    stat.n_tup_del AS "Tuples supprimés",
    stat.n_tup_hot_upd AS "Tuples mis à jour (HOT)",
    stat.n_tup_newpage_upd AS "Tuples mis à jour (nouvelle page)",
    stat.n_live_tup AS "Tuples vivants",
    stat.n_dead_tup AS "Tuples morts",
    stat.n_mod_since_analyze AS "Modifications depuis ANALYZE",
    stat.n_ins_since_vacuum AS "Insertions depuis VACUUM",
    stat.last_vacuum AS "Dernier VACUUM",
    stat.vacuum_count AS "Nombre de VACUUM",
    stat.last_autovacuum AS "Dernier AUTOVACUUM",
    stat.autovacuum_count AS "Nombre d'AUTOVACUUM",
    stat.last_analyze AS "Dernier ANALYZE",
    stat.analyze_count AS "Nombre d'ANALYZE",
    stat.last_autoanalyze AS "Dernier AUTOANALYZE",
    stat.autoanalyze_count AS "Nombre d'AUTOANALYZE",
    statio.heap_blks_read AS "Blocs table lus (disque)",
    statio.heap_blks_hit AS "Blocs table touchés (cache)",
    CASE WHEN COALESCE(statio.heap_blks_hit, 0) + COALESCE(statio.heap_blks_read, 0) > 0
         THEN round(100.0 * statio.heap_blks_hit / (statio.heap_blks_hit + statio.heap_blks_read), 2) || ' %'
         ELSE NULL
    END AS "Ratio de cache (table)",
    statio.idx_blks_read AS "Blocs index lus (disque)",
    statio.idx_blks_hit AS "Blocs index touchés (cache)",
    statio.toast_blks_read AS "Blocs TOAST lus (disque)",
    statio.toast_blks_hit AS "Blocs TOAST touchés (cache)",
    statio.tidx_blks_read AS "Blocs index TOAST lus (disque)",
    statio.tidx_blks_hit AS "Blocs index TOAST touchés (cache)"
FROM pg_catalog.pg_class cl
LEFT JOIN pg_catalog.pg_stat_all_tables stat ON stat.relid = cl.oid
LEFT JOIN pg_catalog.pg_statio_all_tables statio ON statio.relid = cl.oid
WHERE cl.oid = {{ oid }}::oid;
