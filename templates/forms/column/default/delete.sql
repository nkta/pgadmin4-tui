{# Suppression d'une colonne (inspiré de pgAdmin columns/sql/default/delete.sql). #}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    DROP COLUMN IF EXISTS {{ conn|qtIdent(name) }}{% if cascade %} CASCADE{% endif %};
