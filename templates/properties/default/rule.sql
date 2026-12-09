{# Propriétés d'une règle. #}
SELECT r.rulename AS "Nom",
       r.oid AS "OID",
       r.ev_class::regclass::text AS "Table",
       CASE r.ev_type WHEN '1' THEN 'SELECT' WHEN '2' THEN 'UPDATE' WHEN '3' THEN 'INSERT' WHEN '4' THEN 'DELETE' END AS "Événement",
       CASE WHEN r.is_instead THEN 'oui' ELSE 'non' END AS "INSTEAD",
       CASE r.ev_enabled WHEN 'O' THEN 'activée' WHEN 'D' THEN 'désactivée'
                         WHEN 'R' THEN 'activée (réplica)' WHEN 'A' THEN 'toujours activée' END AS "État",
       pg_catalog.pg_get_ruledef(r.oid, true) AS "Définition",
       pg_catalog.obj_description(r.oid, 'pg_rewrite') AS "Commentaire"
FROM pg_catalog.pg_rewrite r
WHERE r.oid = {{ oid }}::oid;
