{# Statistiques d'une fonction (adapté de pgAdmin4 functions/pg/default/stats.sql). #}
SELECT
    pg_catalog.current_setting('track_functions') AS "Suivi (track_functions)",
    s.calls AS "Appels",
    round(s.total_time::numeric, 3) AS "Temps total (ms)",
    round(s.self_time::numeric, 3) AS "Temps propre (ms)",
    CASE WHEN s.calls > 0
         THEN round((s.total_time / s.calls)::numeric, 3)
         ELSE NULL
    END AS "Temps moyen / appel (ms)"
FROM pg_catalog.pg_proc p
LEFT JOIN pg_catalog.pg_stat_user_functions s ON s.funcid = p.oid
WHERE p.oid = {{ oid }}::oid;
