{# Règles de réécriture d'une table, hors règle système _RETURN. #}
SELECT r.rulename AS name,
       pg_catalog.pg_get_ruledef(r.oid, true) AS definition,
       r.ev_enabled::text AS enabled,
       pg_catalog.obj_description(r.oid, 'pg_rewrite') AS comment
FROM pg_catalog.pg_rewrite r
WHERE r.ev_class = {{ oid }}::oid
  AND r.rulename <> '_RETURN'
ORDER BY r.rulename;
