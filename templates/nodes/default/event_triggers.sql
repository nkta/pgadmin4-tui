{# Triggers d'événement de la base courante. #}
SELECT evtname, oid
FROM pg_catalog.pg_event_trigger
ORDER BY evtname;
