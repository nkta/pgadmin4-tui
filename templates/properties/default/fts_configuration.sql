{# Propriétés d'une configuration de recherche plein texte (FTS). #}
SELECT cfg.cfgname AS "Nom",
       cfg.oid AS "OID",
       pg_catalog.pg_get_userbyid(cfg.cfgowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       CASE WHEN np.nspname IS NOT NULL THEN np.nspname || '.' || p.prsname END AS "Analyseur (PARSER)",
       (
           SELECT pg_catalog.string_agg(m.alias || ' → ' || m.dicts, '; ' ORDER BY m.alias)
           FROM (
               SELECT t.alias,
                      pg_catalog.string_agg(
                          CASE WHEN dn.nspname = 'pg_catalog' THEN d.dictname
                               ELSE dn.nspname || '.' || d.dictname END,
                          ', ' ORDER BY map.mapseqno
                      ) AS dicts
               FROM pg_catalog.pg_ts_config_map map
               JOIN pg_catalog.ts_token_type(cfg.cfgparser) t ON t.tokid = map.maptokentype
               JOIN pg_catalog.pg_ts_dict d ON d.oid = map.mapdict
               JOIN pg_catalog.pg_namespace dn ON dn.oid = d.dictnamespace
               WHERE map.mapcfg = cfg.oid
               GROUP BY t.alias
           ) m
       ) AS "Mappages de jetons",
       pg_catalog.obj_description(cfg.oid, 'pg_ts_config') AS "Commentaire"
FROM pg_catalog.pg_ts_config cfg
JOIN pg_catalog.pg_namespace n ON n.oid = cfg.cfgnamespace
LEFT JOIN pg_catalog.pg_ts_parser p ON p.oid = cfg.cfgparser
LEFT JOIN pg_catalog.pg_namespace np ON np.oid = p.prsnamespace
WHERE cfg.oid = {{ oid }}::oid;
