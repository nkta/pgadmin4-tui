{# Propriétés d'une fonction ou procédure (PG 11+). #}
SELECT p.proname AS "Nom",
       p.oid AS "OID",
       pg_catalog.pg_get_userbyid(p.proowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       CASE p.prokind WHEN 'p' THEN 'procédure' WHEN 'w' THEN 'fonction fenêtre' WHEN 'a' THEN 'agrégat' ELSE 'fonction' END AS "Type",
       CASE p.proparallel WHEN 's' THEN 'safe' WHEN 'r' THEN 'restricted' ELSE 'unsafe' END AS "Parallélisme",
       l.lanname AS "Langage",
       pg_catalog.pg_get_function_arguments(p.oid) AS "Arguments",
       pg_catalog.pg_get_function_result(p.oid) AS "Retour",
       CASE p.provolatile WHEN 'i' THEN 'immutable' WHEN 's' THEN 'stable' ELSE 'volatile' END AS "Volatilité",
       CASE WHEN p.proisstrict THEN 'oui' ELSE 'non' END AS "Stricte (NULL si argument NULL)",
       CASE WHEN p.prosecdef THEN 'oui' ELSE 'non' END AS "Security definer",
       CASE WHEN p.proretset THEN 'oui' ELSE 'non' END AS "Renvoie un ensemble",
       p.procost AS "Coût estimé",
       p.proconfig::text AS "Paramètres",
       p.proacl::text AS "Privilèges",
       pg_catalog.obj_description(p.oid, 'pg_proc') AS "Commentaire"
FROM pg_catalog.pg_proc p
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
JOIN pg_catalog.pg_language l ON l.oid = p.prolang
WHERE p.oid = {{ oid }}::oid;
