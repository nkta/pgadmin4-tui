{# Propriétés d'un domaine. #}
SELECT d.typname AS "Nom",
       d.oid AS "OID",
       pg_catalog.pg_get_userbyid(d.typowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       pg_catalog.format_type(d.typbasetype, d.typtypmod) AS "Type de base",
       CASE WHEN c.collname IS NOT NULL THEN cn.nspname || '.' || c.collname END AS "Collation",
       CASE WHEN d.typnotnull THEN 'oui' ELSE 'non' END AS "NOT NULL",
       d.typdefault AS "Valeur par défaut",
       (
           SELECT pg_catalog.string_agg(
               con.conname || ' ' || pg_catalog.pg_get_constraintdef(con.oid),
               '; ' ORDER BY con.conname
           )
           FROM pg_catalog.pg_constraint con
           WHERE con.contypid = d.oid
       ) AS "Contraintes",
       pg_catalog.array_to_string(d.typacl::text[], ', ') AS "Privilèges",
       pg_catalog.obj_description(d.oid, 'pg_type') AS "Commentaire"
FROM pg_catalog.pg_type d
JOIN pg_catalog.pg_namespace n ON n.oid = d.typnamespace
LEFT JOIN pg_catalog.pg_collation c ON c.oid = d.typcollation
LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid = c.collnamespace
WHERE d.oid = {{ oid }}::oid
  AND d.typtype = 'd';
