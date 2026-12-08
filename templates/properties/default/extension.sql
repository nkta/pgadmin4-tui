{# Propriétés d'une extension installée. #}
SELECT x.extname AS "Nom",
       x.oid AS "OID",
       pg_catalog.pg_get_userbyid(x.extowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       x.extversion AS "Version",
       e.default_version AS "Version par défaut",
       CASE WHEN x.extrelocatable THEN 'oui' ELSE 'non' END AS "Déplaçable",
       COALESCE(pg_catalog.obj_description(x.oid, 'pg_extension'), e.comment) AS "Commentaire"
FROM pg_catalog.pg_extension x
LEFT JOIN pg_catalog.pg_namespace n ON n.oid = x.extnamespace
LEFT JOIN pg_catalog.pg_available_extensions e ON e.name = x.extname
WHERE x.oid = {{ oid }}::oid;
