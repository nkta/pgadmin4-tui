{# Propriétés d'une table étrangère. #}
SELECT c.relname AS "Nom",
       c.oid AS "OID",
       pg_catalog.pg_get_userbyid(c.relowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       fs.srvname AS "Serveur étranger",
       fdw.fdwname AS "Wrapper FDW",
       (
           SELECT count(*)
           FROM pg_catalog.pg_attribute a
           WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
       ) AS "Colonnes",
       pg_catalog.array_to_string(ft.ftoptions, ', ') AS "Options",
       (
           SELECT pg_catalog.string_agg(
               con.conname || ' ' || pg_catalog.pg_get_constraintdef(con.oid),
               '; ' ORDER BY con.conname
           )
           FROM pg_catalog.pg_constraint con
           WHERE con.conrelid = c.oid
       ) AS "Contraintes",
       pg_catalog.array_to_string(c.relacl::text[], ', ') AS "Privilèges",
       pg_catalog.obj_description(c.oid, 'pg_class') AS "Commentaire"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_foreign_table ft ON ft.ftrelid = c.oid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_foreign_server fs ON fs.oid = ft.ftserver
LEFT JOIN pg_catalog.pg_foreign_data_wrapper fdw ON fdw.oid = fs.srvfdw
WHERE c.oid = {{ oid }}::oid
  AND c.relkind = 'f';
