{# Suppression d'une séquence (inspiré de pgAdmin sequences/sql/default/delete.sql). #}
DROP SEQUENCE IF EXISTS {{ conn|qtIdent(schema, name) }}{% if cascade %} CASCADE{% endif %};
