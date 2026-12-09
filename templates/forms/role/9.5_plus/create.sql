{# Création d'un rôle (PostgreSQL >= 9.5, avec BYPASSRLS ; inspiré de pgAdmin roles/sql/default/create.sql). #}
CREATE ROLE {{ conn|qtIdent(name) }} WITH
    {{ "LOGIN" if can_login else "NOLOGIN" }}
    {{ "SUPERUSER" if superuser else "NOSUPERUSER" }}
    {{ "CREATEDB" if createdb else "NOCREATEDB" }}
    {{ "CREATEROLE" if createrole else "NOCREATEROLE" }}
    {{ "INHERIT" if inherit else "NOINHERIT" }}
    {{ "REPLICATION" if replication else "NOREPLICATION" }}
    {{ "BYPASSRLS" if bypassrls else "NOBYPASSRLS" }}
{%- if conn_limit != -1 %}

    CONNECTION LIMIT {{ conn_limit }}
{%- endif %}
{%- if valid_until %}

    VALID UNTIL {{ valid_until|qtLiteral(conn) }}
{%- endif %}
{%- if password_sql %}

    PASSWORD {{ password_sql }}
{%- endif %};
{%- for m in memberships %}

GRANT {{ conn|qtIdent(m.role) }} TO {{ conn|qtIdent(name) }}{% if m.admin %} WITH ADMIN OPTION{% endif %};
{%- endfor %}
{%- for s in settings %}

ALTER ROLE {{ conn|qtIdent(name) }}{% if s.database %} IN DATABASE {{ conn|qtIdent(s.database) }}{% endif %} SET {{ s.name_sql }} TO {{ s.value_sql }};
{%- endfor %}
{%- if comment %}

COMMENT ON ROLE {{ conn|qtIdent(name) }}
    IS {{ comment|qtLiteral(conn) }};
{%- endif %}
