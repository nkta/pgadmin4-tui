{# Paramètres ALTER DATABASE ... SET (inspiré de pgAdmin databases/sql/default/get_variables.sql). #}
SELECT
    pg_catalog.split_part(cfg, '=', 1) AS name,
    pg_catalog.substr(cfg, pg_catalog.strpos(cfg, '=') + 1) AS value
FROM (
    SELECT pg_catalog.unnest(s.setconfig) AS cfg
    FROM pg_catalog.pg_db_role_setting s
    WHERE s.setdatabase = {{ oid }}::oid
      AND s.setrole = 0
) v
ORDER BY 1;
