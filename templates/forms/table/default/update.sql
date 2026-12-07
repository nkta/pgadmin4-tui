{# Renommage d'une table (inspiré de pgAdmin tables/sql/default/update.sql). #}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};
