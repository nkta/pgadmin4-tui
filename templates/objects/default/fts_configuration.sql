{# Métadonnées d'une configuration FTS pour le DDL. #}
SELECT n.nspname AS schema,
       cfg.cfgname AS name,
       pg_catalog.pg_get_userbyid(cfg.cfgowner) AS owner,
       np.nspname AS parser_schema,
       p.prsname AS parser_name,
       pg_catalog.obj_description(cfg.oid, 'pg_ts_config') AS comment
FROM pg_catalog.pg_ts_config cfg
JOIN pg_catalog.pg_namespace n ON n.oid = cfg.cfgnamespace
JOIN pg_catalog.pg_ts_parser p ON p.oid = cfg.cfgparser
JOIN pg_catalog.pg_namespace np ON np.oid = p.prsnamespace
WHERE cfg.oid = {{ oid }}::oid;
