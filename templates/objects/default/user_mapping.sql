{# Métadonnées d'un mappage utilisateur pour le DDL. #}
SELECT u.usename AS user_name,
       u.srvname AS server_name,
       COALESCE(pg_catalog.array_to_json(u.umoptions)::text, '[]') AS options_json
FROM pg_catalog.pg_user_mappings u
WHERE u.umid = {{ oid }}::oid;
