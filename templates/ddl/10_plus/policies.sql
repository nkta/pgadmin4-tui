{# Politiques de sécurité au niveau des lignes (RLS) d'une table (PG 10+, avec PERMISSIVE / RESTRICTIVE). #}
SELECT p.polname AS name,
       CASE WHEN p.polpermissive THEN 't' ELSE 'f' END AS permissive,
       CASE p.polcmd
           WHEN 'r' THEN 'SELECT'
           WHEN 'a' THEN 'INSERT'
           WHEN 'w' THEN 'UPDATE'
           WHEN 'd' THEN 'DELETE'
           WHEN '*' THEN 'ALL'
           ELSE 'ALL'
       END AS command,
       CASE WHEN p.polroles = '{0}'::oid[] THEN '[]'
            ELSE COALESCE(
                (SELECT pg_catalog.array_to_json(ARRAY(
                    SELECT pg_catalog.pg_get_userbyid(r)
                    FROM pg_catalog.unnest(p.polroles) AS r
                    WHERE r <> 0
                    ORDER BY pg_catalog.pg_get_userbyid(r)
                )))::text,
                '[]'
            )
       END AS roles,
       pg_catalog.pg_get_expr(p.polqual, p.polrelid) AS using_expr,
       pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) AS with_check_expr,
       pg_catalog.obj_description(p.oid, 'pg_policy') AS comment
FROM pg_catalog.pg_policy p
WHERE p.polrelid = {{ oid }}::oid
ORDER BY p.polname;
