{# Création d'un schéma (inspiré de pgAdmin schemas/pg/default/sql/create.sql). #}
CREATE SCHEMA {{ conn|qtIdent(name) }}{% if owner %}

    AUTHORIZATION {{ conn|qtIdent(owner) }}{% endif %};
{% if comment %}

COMMENT ON SCHEMA {{ conn|qtIdent(name) }}
    IS {{ comment|qtLiteral(conn) }};
{% endif %}
