{# Propriétés d'un tablespace. #}
SELECT ts.spcname AS "Nom",
       ts.oid AS "OID",
       pg_catalog.pg_get_userbyid(ts.spcowner) AS "Propriétaire",
       pg_catalog.pg_tablespace_location(ts.oid) AS "Emplacement",
       pg_catalog.pg_size_pretty(pg_catalog.pg_tablespace_size(ts.oid)) AS "Taille",
       pg_catalog.array_to_string(ts.spcoptions, ', ') AS "Options",
       pg_catalog.array_to_string(ts.spcacl::text[], ', ') AS "Privilèges",
       pg_catalog.shobj_description(ts.oid, 'pg_tablespace') AS "Commentaire"
FROM pg_catalog.pg_tablespace ts
WHERE ts.oid = {{ oid }}::oid;
