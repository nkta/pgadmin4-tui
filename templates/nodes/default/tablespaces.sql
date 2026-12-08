{# Tablespaces du serveur. #}
SELECT spcname, oid
FROM pg_catalog.pg_tablespace
ORDER BY spcname;
