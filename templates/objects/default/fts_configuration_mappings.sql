{# Mappages jeton -> dictionnaires d'une configuration FTS. #}
SELECT t.alias AS token_alias,
       dn.nspname AS dict_schema,
       d.dictname AS dict_name
FROM pg_catalog.pg_ts_config cfg
JOIN pg_catalog.pg_ts_config_map map ON map.mapcfg = cfg.oid
JOIN pg_catalog.ts_token_type(cfg.cfgparser) t ON t.tokid = map.maptokentype
JOIN pg_catalog.pg_ts_dict d ON d.oid = map.mapdict
JOIN pg_catalog.pg_namespace dn ON dn.oid = d.dictnamespace
WHERE cfg.oid = {{ oid }}::oid
ORDER BY t.alias, map.mapseqno;
