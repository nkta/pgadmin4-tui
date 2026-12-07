{# Renommage d'une colonne (inspiré de pgAdmin columns/sql/default/update.sql). #}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    RENAME COLUMN {{ conn|qtIdent(old_name) }} TO {{ conn|qtIdent(new_name) }};
