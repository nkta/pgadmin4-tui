{# Propriétés d'une séquence (avant PG 10 : valeurs lues dans la séquence elle-même). #}
SELECT c.relname AS "Nom",
       c.oid AS "OID",
       pg_catalog.pg_get_userbyid(c.relowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       s.last_value AS "Valeur courante",
       s.start_value AS "Début",
       s.increment_by AS "Incrément",
       s.min_value AS "Minimum",
       s.max_value AS "Maximum",
       s.cache_value AS "Cache",
       CASE WHEN s.is_cycled THEN 'oui' ELSE 'non' END AS "Cyclique",
       c.relacl::text AS "Privilèges",
       pg_catalog.obj_description(c.oid, 'pg_class') AS "Commentaire"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
CROSS JOIN {{ conn|qtIdent(schema, name) }} s
WHERE c.oid = {{ oid }}::oid;
