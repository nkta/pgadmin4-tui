{# Statistiques agrégées du serveur (avant PG 17 : checkpoints dans pg_stat_bgwriter). #}
SELECT
    pg_catalog.pg_size_pretty(
        COALESCE((SELECT SUM(pg_catalog.pg_database_size(d.oid))::bigint
                  FROM pg_catalog.pg_database d WHERE d.datallowconn), 0)
    ) AS "Taille totale des bases",
    (SELECT count(*) FROM pg_catalog.pg_database WHERE NOT datistemplate AND datallowconn) AS "Bases de données",
    (SELECT count(*) FROM pg_catalog.pg_stat_activity) AS "Connexions totales",
    (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE state = 'active') AS "Connexions actives",
    (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE state = 'idle') AS "Connexions inactives",
    pg_catalog.current_setting('max_connections') AS "Connexions max",
    (SELECT count(*) FROM pg_catalog.pg_stat_replication) AS "Réplicas en réplication",
    db.xact_commit AS "Transactions validées (commits)",
    db.xact_rollback AS "Transactions annulées (rollbacks)",
    db.blks_read AS "Blocs lus (disque)",
    db.blks_hit AS "Blocs touchés (cache)",
    CASE WHEN (db.blks_hit + db.blks_read) > 0
         THEN round(100.0 * db.blks_hit / (db.blks_hit + db.blks_read), 2) || ' %'
         ELSE NULL
    END AS "Ratio de cache",
    db.tup_returned AS "Tuples retournés",
    db.tup_fetched AS "Tuples récupérés",
    db.tup_inserted AS "Tuples insérés",
    db.tup_updated AS "Tuples mis à jour",
    db.tup_deleted AS "Tuples supprimés",
    db.conflicts AS "Conflits",
    db.deadlocks AS "Interblocages (deadlocks)",
    db.temp_files AS "Fichiers temporaires",
    pg_catalog.pg_size_pretty(db.temp_bytes) AS "Taille fichiers temporaires",
    bg.checkpoints_timed AS "Checkpoints planifiés",
    bg.checkpoints_req AS "Checkpoints demandés",
    round(bg.checkpoint_write_time::numeric, 2) AS "Temps écriture checkpoints (ms)",
    round(bg.checkpoint_sync_time::numeric, 2) AS "Temps sync checkpoints (ms)",
    bg.buffers_checkpoint AS "Tampons écrits (checkpoints)",
    bg.buffers_clean AS "Tampons nettoyés (bgwriter)",
    bg.maxwritten_clean AS "Arrêts bgwriter (maxwritten)",
    bg.buffers_backend AS "Tampons écrits (backends)",
    bg.buffers_alloc AS "Tampons alloués",
    date_trunc('second', now() - pg_catalog.pg_postmaster_start_time()) AS "Temps de fonctionnement"
FROM (
    SELECT
        COALESCE(SUM(xact_commit)::bigint, 0) AS xact_commit,
        COALESCE(SUM(xact_rollback)::bigint, 0) AS xact_rollback,
        COALESCE(SUM(blks_read)::bigint, 0) AS blks_read,
        COALESCE(SUM(blks_hit)::bigint, 0) AS blks_hit,
        COALESCE(SUM(tup_returned)::bigint, 0) AS tup_returned,
        COALESCE(SUM(tup_fetched)::bigint, 0) AS tup_fetched,
        COALESCE(SUM(tup_inserted)::bigint, 0) AS tup_inserted,
        COALESCE(SUM(tup_updated)::bigint, 0) AS tup_updated,
        COALESCE(SUM(tup_deleted)::bigint, 0) AS tup_deleted,
        COALESCE(SUM(conflicts)::bigint, 0) AS conflicts,
        COALESCE(SUM(deadlocks)::bigint, 0) AS deadlocks,
        COALESCE(SUM(temp_files)::bigint, 0) AS temp_files,
        COALESCE(SUM(temp_bytes)::bigint, 0) AS temp_bytes
    FROM pg_catalog.pg_stat_database
) db
CROSS JOIN pg_catalog.pg_stat_bgwriter bg;
