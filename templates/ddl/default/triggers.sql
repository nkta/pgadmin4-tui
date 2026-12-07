{# Triggers d'une table, hors triggers internes. #}
SELECT t.tgname AS name,
       pg_catalog.pg_get_triggerdef(t.oid, true) AS definition,
       t.tgenabled::text AS enabled,
       pg_catalog.obj_description(t.oid, 'pg_trigger') AS comment
FROM pg_catalog.pg_trigger t
WHERE t.tgrelid = {{ oid }}::oid
  AND NOT t.tgisinternal
ORDER BY t.tgname;
