{# Propriétés d'un schéma pour le formulaire F4 (inspiré de pgAdmin schemas/pg/default/sql/properties.sql). #}
SELECT
    nsp.oid::text AS oid,
    nsp.nspname AS name,
    pg_catalog.pg_get_userbyid(nsp.nspowner) AS owner,
    des.description AS description
FROM pg_catalog.pg_namespace nsp
LEFT JOIN pg_catalog.pg_description des
    ON des.objoid = nsp.oid AND des.classoid = 'pg_namespace'::regclass
WHERE {% if oid %}nsp.oid = {{ oid }}::oid{% else %}nsp.nspname = {{ name|qtLiteral(conn) }}{% endif %};
