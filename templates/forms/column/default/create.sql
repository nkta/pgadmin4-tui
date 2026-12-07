{# Ajout d'une colonne (inspiré de pgAdmin columns/sql/default/create.sql). #}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    ADD COLUMN {{ conn|qtIdent(name) }} {{ data_type }}{% if not_null %} NOT NULL{% endif %}{% if default_expr %} DEFAULT {{ default_expr }}{% endif %};
{% if comment %}

COMMENT ON COLUMN {{ conn|qtIdent(schema, table, name) }}
    IS {{ comment|qtLiteral(conn) }};
{% endif %}
