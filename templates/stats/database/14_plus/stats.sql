{# Statistiques d'une base de données (PG 14+, adapté de pgAdmin4 databases/stats.sql). #}
SELECT
    pg_catalog.pg_size_pretty(pg_catalog.pg_database_size(db.datid)) AS "Taille",
    db.numbackends AS "Connexions actives",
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
    round(db.blk_read_time::numeric, 2) AS "Temps lecture blocs (ms)",
    round(db.blk_write_time::numeric, 2) AS "Temps écriture blocs (ms)",
    db.sessions AS "Sessions totales",
    db.sessions_abandoned AS "Sessions abandonnées",
    db.sessions_fatal AS "Sessions fatales",
    db.sessions_killed AS "Sessions terminées",
    round(db.active_time::numeric, 2) AS "Temps actif (ms)",
    round(db.idle_in_transaction_time::numeric, 2) AS "Temps inactif en transaction (ms)",
    db.stats_reset AS "Dernière réinitialisation"
FROM pg_catalog.pg_stat_database db
WHERE db.datid = {{ oid }}::oid;
