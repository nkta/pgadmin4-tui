{# Création d'une base (inspiré de pgAdmin databases/sql/default/create.sql). #}
CREATE DATABASE {{ conn|qtIdent(name) }}{% if owner or encoding or template %}

    WITH{% if owner %}

    OWNER = {{ conn|qtIdent(owner) }}{% endif %}{% if encoding %}

    ENCODING = {{ encoding|qtLiteral(conn) }}{% endif %}{% if template %}

    TEMPLATE = {{ conn|qtIdent(template) }}{% endif %}{% endif %};
