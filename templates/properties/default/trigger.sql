{# Propriétés d'un trigger. #}
SELECT t.tgname AS "Nom",
       t.oid AS "OID",
       t.tgrelid::regclass::text AS "Table",
       t.tgfoid::regprocedure::text AS "Fonction",
       CASE t.tgenabled WHEN 'O' THEN 'activé' WHEN 'D' THEN 'désactivé'
                        WHEN 'R' THEN 'activé (réplica)' WHEN 'A' THEN 'toujours activé' END AS "État",
       CASE WHEN t.tgconstraint <> 0 THEN 'oui' ELSE 'non' END AS "Trigger de contrainte",
       pg_catalog.pg_get_triggerdef(t.oid, true) AS "Définition",
       pg_catalog.obj_description(t.oid, 'pg_trigger') AS "Commentaire"
FROM pg_catalog.pg_trigger t
WHERE t.oid = {{ oid }}::oid;
