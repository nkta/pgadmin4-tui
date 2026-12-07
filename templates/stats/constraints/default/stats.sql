{# Statistiques du dossier Contraintes d'une table (index associés), triées par taille décroissante. #}
SELECT
    con.conname AS "Contrainte",
    CASE con.contype
        WHEN 'p' THEN 'Clé primaire'
        WHEN 'u' THEN 'Unique'
        WHEN 'x' THEN 'Exclusion'
        WHEN 'f' THEN 'Clé étrangère'
        WHEN 'c' THEN 'Check'
        ELSE con.contype::text
    END AS "Type",
    ci.relname AS "Index associé",
    CASE WHEN con.conindid <> 0 THEN pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(con.conindid)) ELSE NULL END AS "Taille",
    st.idx_scan AS "Scans",
    st.idx_tup_read AS "Tuples lus",
    st.idx_tup_fetch AS "Tuples récupérés"
FROM pg_catalog.pg_constraint con
LEFT JOIN pg_catalog.pg_class ci ON ci.oid = NULLIF(con.conindid, 0)
LEFT JOIN pg_catalog.pg_stat_all_indexes st ON st.indexrelid = ci.oid
WHERE con.conrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
ORDER BY COALESCE(pg_catalog.pg_relation_size(NULLIF(con.conindid, 0)), -1) DESC, con.conname;
