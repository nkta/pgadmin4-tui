{# Statistiques du dossier Fonctions d'un schéma (avant PG 11). #}
SELECT
    p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')' AS "Nom",
    s.calls AS "Appels",
    round(s.total_time::numeric, 3) AS "Temps total (ms)",
    round(s.self_time::numeric, 3) AS "Temps propre (ms)",
    CASE WHEN s.calls > 0
         THEN round((s.total_time / s.calls)::numeric, 3)
         ELSE NULL
    END AS "Temps moyen (ms)"
FROM pg_catalog.pg_proc p
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
LEFT JOIN pg_catalog.pg_stat_user_functions s ON s.funcid = p.oid
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND NOT p.proisagg
  AND NOT p.proiswindow
ORDER BY COALESCE(s.total_time, 0) DESC, COALESCE(s.calls, 0) DESC, 1;
