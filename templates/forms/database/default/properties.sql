{# Propriétés d'une base de données pour le formulaire F4 (inspiré de pgAdmin databases/sql/default/properties.sql). #}
SELECT
    db.oid::text AS oid,
    db.datname AS name,
    pg_catalog.pg_get_userbyid(db.datdba) AS owner,
    db.datconnlimit::text AS conn_limit,
    db.datallowconn AS allow_connections,
    db.datistemplate AS is_template,
    COALESCE(ts.spcname, '') AS tablespace,
    descr.description AS description
FROM pg_catalog.pg_database db
LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = db.dattablespace
LEFT JOIN pg_catalog.pg_shdescription descr
    ON descr.objoid = db.oid AND descr.classoid = 'pg_database'::regclass
WHERE {% if oid %}db.oid = {{ oid }}::oid{% else %}db.datname = {{ name|qtLiteral(conn) }}{% endif %};
