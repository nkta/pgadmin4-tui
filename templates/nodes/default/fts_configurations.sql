{# Configurations de recherche plein texte (FTS) d'un schéma. #}
SELECT cfg.cfgname, cfg.oid
FROM pg_catalog.pg_ts_config cfg
JOIN pg_catalog.pg_namespace n ON n.oid = cfg.cfgnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
ORDER BY cfg.cfgname;
