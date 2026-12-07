{# Paramètres ALTER ROLE ... [IN DATABASE ...] SET ... (inspiré de pgAdmin4 variables.sql). #}
SELECT pg_catalog.split_part(cfg, '=', 1) AS name,
       pg_catalog.substr(cfg, pg_catalog.strpos(cfg, '=') + 1) AS value,
       NULL::text AS database
FROM (
    SELECT pg_catalog.unnest(r.rolconfig) AS cfg
    FROM pg_catalog.pg_roles r
    WHERE r.oid = {{ oid }}::oid
) g
UNION ALL
SELECT pg_catalog.split_part(cfg, '=', 1) AS name,
       pg_catalog.substr(cfg, pg_catalog.strpos(cfg, '=') + 1) AS value,
       datname AS database
FROM (
    SELECT d.datname,
           pg_catalog.unnest(dr.setconfig) AS cfg
    FROM pg_catalog.pg_db_role_setting dr
    JOIN pg_catalog.pg_database d ON d.oid = dr.setdatabase
    WHERE dr.setrole = {{ oid }}::oid
      AND dr.setdatabase != 0
) db
ORDER BY database NULLS FIRST, name;
