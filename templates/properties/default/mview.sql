{# Propriétés d'une vue matérialisée. #}
SELECT c.relname AS "Nom",
       c.oid AS "OID",
       pg_catalog.pg_get_userbyid(c.relowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       CASE WHEN c.relispopulated THEN 'oui' ELSE 'non' END AS "Remplie",
       c.reltuples::bigint AS "Lignes (estimation)",
       pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(c.oid)) AS "Taille totale",
       c.reloptions::text AS "Options",
       c.relacl::text AS "Privilèges",
       pg_catalog.obj_description(c.oid, 'pg_class') AS "Commentaire"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE c.oid = {{ oid }}::oid;
