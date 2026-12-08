{# Propriétés d'une table ou d'une partition (PG 10+), avec statistiques d'activité. #}
SELECT c.relname AS "Nom",
       c.oid AS "OID",
       pg_catalog.pg_get_userbyid(c.relowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       COALESCE(t.spcname, 'pg_default') AS "Tablespace",
       c.reltuples::bigint AS "Lignes (estimation)",
       s.n_live_tup AS "Lignes vivantes",
       s.n_dead_tup AS "Lignes mortes",
       pg_catalog.pg_size_pretty(pg_catalog.pg_table_size(c.oid)) AS "Taille (données)",
       pg_catalog.pg_size_pretty(pg_catalog.pg_indexes_size(c.oid)) AS "Taille (index)",
       pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(c.oid)) AS "Taille totale",
       CASE WHEN c.relpersistence = 'u' THEN 'oui' ELSE 'non' END AS "Non journalisée (unlogged)",
       CASE WHEN c.relrowsecurity THEN 'oui' ELSE 'non' END AS "Sécurité par ligne (RLS)",
       CASE WHEN c.relkind = 'p' THEN 'oui' ELSE 'non' END AS "Partitionnée",
       CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END AS "Clé de partition",
       CASE WHEN c.relispartition THEN (
           SELECT pn.nspname || '.' || pc.relname
           FROM pg_catalog.pg_inherits i
           JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
           JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
           WHERE i.inhrelid = c.oid
           LIMIT 1
       ) END AS "Partition de",
       CASE WHEN c.relispartition THEN pg_catalog.pg_get_expr(c.relpartbound, c.oid) END AS "Borne de partition",
       s.seq_scan AS "Parcours séquentiels",
       s.idx_scan AS "Parcours d'index",
       GREATEST(s.last_vacuum, s.last_autovacuum) AS "Dernier vacuum",
       GREATEST(s.last_analyze, s.last_autoanalyze) AS "Dernier analyze",
       c.reloptions::text AS "Options",
       c.relacl::text AS "Privilèges",
       pg_catalog.obj_description(c.oid, 'pg_class') AS "Commentaire"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = c.reltablespace
LEFT JOIN pg_catalog.pg_stat_all_tables s ON s.relid = c.oid
WHERE c.oid = {{ oid }}::oid;
