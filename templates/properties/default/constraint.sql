{# Propriétés d'une contrainte. #}
SELECT c.conname AS "Nom",
       c.oid AS "OID",
       CASE c.contype WHEN 'p' THEN 'clé primaire' WHEN 'f' THEN 'clé étrangère' WHEN 'u' THEN 'unique'
                      WHEN 'c' THEN 'check' WHEN 'x' THEN 'exclusion' WHEN 't' THEN 'trigger' ELSE c.contype::text END AS "Type",
       c.conrelid::regclass::text AS "Table",
       pg_catalog.pg_get_constraintdef(c.oid, true) AS "Définition",
       NULLIF(c.confrelid, 0)::regclass::text AS "Table référencée",
       CASE WHEN c.condeferrable THEN 'oui' ELSE 'non' END AS "Différable",
       CASE WHEN c.condeferred THEN 'oui' ELSE 'non' END AS "Différée par défaut",
       CASE WHEN c.convalidated THEN 'oui' ELSE 'non' END AS "Validée",
       pg_catalog.obj_description(c.oid, 'pg_constraint') AS "Commentaire"
FROM pg_catalog.pg_constraint c
WHERE c.oid = {{ oid }}::oid;
