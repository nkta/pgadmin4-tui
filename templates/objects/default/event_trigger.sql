{# Métadonnées d'un trigger d'événement pour la génération du DDL. #}
SELECT e.evtname AS name,
       pg_catalog.pg_get_userbyid(e.evtowner) AS owner,
       e.evtevent AS event,
       COALESCE(pg_catalog.array_to_json(e.evttags)::text, '[]') AS tags,
       pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname) AS func_name,
       e.evtenabled::text AS enabled,
       pg_catalog.obj_description(e.oid, 'pg_event_trigger') AS comment
FROM pg_catalog.pg_event_trigger e
JOIN pg_catalog.pg_proc p ON p.oid = e.evtfoid
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
WHERE e.oid = {{ oid }}::oid;
