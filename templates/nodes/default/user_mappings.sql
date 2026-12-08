{# Mappages utilisateurs rattachés à un serveur étranger. #}
SELECT COALESCE(u.usename, 'PUBLIC') AS name, u.umid AS oid
FROM pg_catalog.pg_user_mappings u
WHERE u.srvname = {{ table|qtLiteral(conn) }}
ORDER BY name;
