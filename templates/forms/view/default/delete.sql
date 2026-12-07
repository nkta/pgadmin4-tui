{# Suppression d'une vue (inspiré de pgAdmin views/pg/default/sql/delete.sql). #}
DROP VIEW IF EXISTS {{ conn|qtIdent(schema, name) }}{% if cascade %} CASCADE{% endif %};
