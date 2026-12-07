{# Statistiques étendues d'une table (PG 10-12, sans stxstattarget). #}
SELECT n.nspname AS schema,
       s.stxname AS name,
       pg_catalog.pg_get_userbyid(s.stxowner) AS owner,
       pg_catalog.pg_get_statisticsobjdef(s.oid) AS definition,
       NULL::text AS stat_target,
       pg_catalog.obj_description(s.oid, 'pg_statistic_ext') AS comment
FROM pg_catalog.pg_statistic_ext s
JOIN pg_catalog.pg_namespace n ON n.oid = s.stxnamespace
WHERE s.stxrelid = {{ oid }}::oid
ORDER BY n.nspname, s.stxname;
