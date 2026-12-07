{# Statistiques du dossier Séquences d'un schéma, triées par taille décroissante. #}
SELECT
    c.relname AS "Nom",
    pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(c.oid)) AS "Taille",
    stio.blks_read AS "Blocs lus",
    stio.blks_hit AS "Blocs touchés",
    CASE WHEN COALESCE(stio.blks_hit, 0) + COALESCE(stio.blks_read, 0) > 0
         THEN round(100.0 * stio.blks_hit / (stio.blks_hit + stio.blks_read), 2) || ' %'
         ELSE NULL
    END AS "Ratio de cache"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_statio_all_sequences stio ON stio.relid = c.oid
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind = 'S'
ORDER BY pg_catalog.pg_relation_size(c.oid) DESC NULLS LAST, c.relname;
