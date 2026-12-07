{# Renommage d'un schéma (inspiré de pgAdmin schemas/pg/default/sql/update.sql). #}
ALTER SCHEMA {{ conn|qtIdent(old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};
