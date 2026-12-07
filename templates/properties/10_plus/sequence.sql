{# Propriétés d'une séquence (PG 10+). #}
SELECT c.relname AS "Nom",
       c.oid AS "OID",
       pg_catalog.pg_get_userbyid(c.relowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       pg_catalog.format_type(s.seqtypid, NULL) AS "Type",
       ps.last_value AS "Dernière valeur",
       s.seqstart AS "Début",
       s.seqincrement AS "Incrément",
       s.seqmin AS "Minimum",
       s.seqmax AS "Maximum",
       s.seqcache AS "Cache",
       CASE WHEN s.seqcycle THEN 'oui' ELSE 'non' END AS "Cyclique",
       c.relacl::text AS "Privilèges",
       pg_catalog.obj_description(c.oid, 'pg_class') AS "Commentaire"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_sequence s ON s.seqrelid = c.oid
LEFT JOIN pg_catalog.pg_sequences ps ON ps.schemaname = n.nspname AND ps.sequencename = c.relname
WHERE c.oid = {{ oid }}::oid;
