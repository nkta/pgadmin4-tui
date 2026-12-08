{# Métadonnées d'un serveur étranger pour le DDL. #}
SELECT srv.srvname AS name,
       pg_catalog.pg_get_userbyid(srv.srvowner) AS owner,
       fdw.fdwname AS fdw_name,
       srv.srvtype AS srv_type,
       srv.srvversion AS srv_version,
       COALESCE(pg_catalog.array_to_json(srv.srvoptions)::text, '[]') AS options_json,
       pg_catalog.obj_description(srv.oid, 'pg_foreign_server') AS comment
FROM pg_catalog.pg_foreign_server srv
JOIN pg_catalog.pg_foreign_data_wrapper fdw ON fdw.oid = srv.srvfdw
WHERE srv.oid = {{ oid }}::oid;
