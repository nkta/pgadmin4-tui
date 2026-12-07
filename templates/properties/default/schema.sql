{# Propriétés d'un schéma. #}
SELECT n.nspname AS "Nom",
       n.oid AS "OID",
       pg_catalog.pg_get_userbyid(n.nspowner) AS "Propriétaire",
       (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = n.oid AND c.relkind IN ('r', 'p')) AS "Tables",
       (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = n.oid AND c.relkind = 'v') AS "Vues",
       (SELECT count(*) FROM pg_catalog.pg_proc p WHERE p.pronamespace = n.oid) AS "Fonctions",
       n.nspacl::text AS "Privilèges",
       pg_catalog.obj_description(n.oid, 'pg_namespace') AS "Commentaire"
FROM pg_catalog.pg_namespace n
WHERE n.oid = {{ oid }}::oid;
