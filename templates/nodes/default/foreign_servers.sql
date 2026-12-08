{# Serveurs étrangers rattachés à un wrapper FDW. #}
SELECT srv.srvname, srv.oid
FROM pg_catalog.pg_foreign_server srv
JOIN pg_catalog.pg_foreign_data_wrapper fdw ON fdw.oid = srv.srvfdw
WHERE fdw.fdwname = {{ table|qtLiteral(conn) }}
ORDER BY srv.srvname;
