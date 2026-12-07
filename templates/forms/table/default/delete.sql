{# Suppression d'une table (inspiré de pgAdmin tables/sql/default/delete.sql). #}
DROP TABLE IF EXISTS {{ conn|qtIdent(schema, name) }}{% if cascade %} CASCADE{% endif %};
