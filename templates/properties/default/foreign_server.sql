{# Propriétés d'un serveur étranger. #}
SELECT srv.srvname AS "Nom",
       srv.oid AS "OID",
       pg_catalog.pg_get_userbyid(srv.srvowner) AS "Propriétaire",
       fdw.fdwname AS "Wrapper FDW",
       srv.srvtype AS "Type",
       srv.srvversion AS "Version",
       pg_catalog.array_to_string(srv.srvoptions, ', ') AS "Options",
       pg_catalog.array_to_string(srv.srvacl::text[], ', ') AS "Privilèges",
       pg_catalog.obj_description(srv.oid, 'pg_foreign_server') AS "Commentaire"
FROM pg_catalog.pg_foreign_server srv
JOIN pg_catalog.pg_foreign_data_wrapper fdw ON fdw.oid = srv.srvfdw
WHERE srv.oid = {{ oid }}::oid;
