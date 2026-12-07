{# Propriétés d'un index. #}
SELECT ci.relname AS "Nom",
       ci.oid AS "OID",
       i.indrelid::regclass::text AS "Table",
       am.amname AS "Méthode",
       CASE WHEN i.indisunique THEN 'oui' ELSE 'non' END AS "Unique",
       CASE WHEN i.indisprimary THEN 'oui' ELSE 'non' END AS "Clé primaire",
       CASE WHEN i.indisvalid THEN 'oui' ELSE 'non' END AS "Valide",
       CASE WHEN i.indisclustered THEN 'oui' ELSE 'non' END AS "Cluster",
       pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(ci.oid)) AS "Taille",
       s.idx_scan AS "Utilisations",
       pg_catalog.pg_get_expr(i.indpred, i.indrelid) AS "Condition (index partiel)",
       COALESCE(t.spcname, 'pg_default') AS "Tablespace",
       pg_catalog.pg_get_indexdef(ci.oid) AS "Définition",
       pg_catalog.obj_description(ci.oid, 'pg_class') AS "Commentaire"
FROM pg_catalog.pg_index i
JOIN pg_catalog.pg_class ci ON ci.oid = i.indexrelid
JOIN pg_catalog.pg_am am ON am.oid = ci.relam
LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = ci.reltablespace
LEFT JOIN pg_catalog.pg_stat_all_indexes s ON s.indexrelid = ci.oid
WHERE ci.oid = {{ oid }}::oid;
