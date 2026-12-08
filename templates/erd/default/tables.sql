{# Tables à inclure dans le diagramme ERD :
   - mode schéma : toutes les tables ordinaires du schéma ;
   - mode table : la table sélectionnée et ses voisines directes par clé étrangère. #}
{% if table_oid %}
WITH target_oids AS (
    SELECT {{ table_oid }}::oid AS oid
    UNION
    SELECT con.confrelid AS oid
    FROM pg_catalog.pg_constraint con
    WHERE con.contype = 'f'
      AND con.conrelid = {{ table_oid }}::oid
    UNION
    SELECT con.conrelid AS oid
    FROM pg_catalog.pg_constraint con
    WHERE con.contype = 'f'
      AND con.confrelid = {{ table_oid }}::oid
)
SELECT c.oid::text AS oid,
       n.nspname AS schema,
       c.relname AS name
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN target_oids t ON t.oid = c.oid
WHERE c.relkind = 'r'
ORDER BY n.nspname, c.relname;
{% else %}
SELECT c.oid::text AS oid,
       n.nspname AS schema,
       c.relname AS name
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relkind = 'r'
ORDER BY n.nspname, c.relname;
{% endif %}
