{# Suppression d'un index (inspiré de pgAdmin indexes/sql/default/delete.sql). #}
DROP INDEX IF EXISTS {{ conn|qtIdent(schema, name) }}{% if cascade %} CASCADE{% endif %};
