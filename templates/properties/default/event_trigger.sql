{# Propriétés d'un trigger d'événement. #}
SELECT e.evtname AS "Nom",
       e.oid AS "OID",
       pg_catalog.pg_get_userbyid(e.evtowner) AS "Propriétaire",
       e.evtevent AS "Événement",
       n.nspname || '.' || p.proname || '()' AS "Fonction",
       CASE e.evtenabled
           WHEN 'O' THEN 'activé'
           WHEN 'D' THEN 'désactivé'
           WHEN 'R' THEN 'réplique'
           WHEN 'A' THEN 'toujours'
           ELSE e.evtenabled::text
       END AS "État",
       pg_catalog.array_to_string(e.evttags, ', ') AS "Balises (WHEN TAG)",
       pg_catalog.obj_description(e.oid, 'pg_event_trigger') AS "Commentaire"
FROM pg_catalog.pg_event_trigger e
LEFT JOIN pg_catalog.pg_proc p ON p.oid = e.evtfoid
LEFT JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
WHERE e.oid = {{ oid }}::oid;
