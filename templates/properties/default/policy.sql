{# Propriétés d'une politique RLS. #}
SELECT p.polname AS "Nom",
       p.oid AS "OID",
       p.polrelid::regclass::text AS "Table",
       CASE p.polcmd WHEN 'r' THEN 'SELECT' WHEN 'a' THEN 'INSERT' WHEN 'w' THEN 'UPDATE'
                     WHEN 'd' THEN 'DELETE' ELSE 'ALL' END AS "Commande",
       CASE WHEN p.polpermissive THEN 'PERMISSIVE' ELSE 'RESTRICTIVE' END AS "Type",
       CASE WHEN p.polroles = '{0}' THEN 'PUBLIC'
            ELSE (SELECT pg_catalog.string_agg(rolname, ', ' ORDER BY rolname)
                  FROM pg_catalog.pg_roles WHERE oid = ANY (p.polroles)) END AS "Rôles",
       pg_catalog.pg_get_expr(p.polqual, p.polrelid) AS "USING",
       pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) AS "WITH CHECK",
       CASE WHEN c.relrowsecurity THEN 'activée' ELSE 'désactivée' END AS "RLS sur la table",
       pg_catalog.obj_description(p.oid, 'pg_policy') AS "Commentaire"
FROM pg_catalog.pg_policy p
JOIN pg_catalog.pg_class c ON c.oid = p.polrelid
WHERE p.oid = {{ oid }}::oid;
