{# Modification d'un rôle — diff uniquement (PostgreSQL >= 9.5, avec BYPASSRLS ; inspiré de pgAdmin roles/sql/default/update.sql). #}
{%- if renamed %}
ALTER ROLE {{ conn|qtIdent(old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};
{%- endif %}
{%- if has_alter_options %}
{% if renamed %}

{% endif %}ALTER ROLE {{ conn|qtIdent(new_name) }} WITH
{%- if can_login is not none %}

    {{ "LOGIN" if can_login else "NOLOGIN" }}
{%- endif %}
{%- if superuser is not none %}

    {{ "SUPERUSER" if superuser else "NOSUPERUSER" }}
{%- endif %}
{%- if createdb is not none %}

    {{ "CREATEDB" if createdb else "NOCREATEDB" }}
{%- endif %}
{%- if createrole is not none %}

    {{ "CREATEROLE" if createrole else "NOCREATEROLE" }}
{%- endif %}
{%- if inherit is not none %}

    {{ "INHERIT" if inherit else "NOINHERIT" }}
{%- endif %}
{%- if replication is not none %}

    {{ "REPLICATION" if replication else "NOREPLICATION" }}
{%- endif %}
{%- if bypassrls is not none %}

    {{ "BYPASSRLS" if bypassrls else "NOBYPASSRLS" }}
{%- endif %}
{%- if conn_limit is not none %}

    CONNECTION LIMIT {{ conn_limit }}
{%- endif %}
{%- if valid_until_changed %}

    VALID UNTIL {% if valid_until %}{{ valid_until|qtLiteral(conn) }}{% else %}'infinity'{% endif %}
{%- endif %}
{%- if password_changed %}

    PASSWORD {% if password_sql %}{{ password_sql }}{% else %}NULL{% endif %}
{%- endif %};
{%- endif %}
{%- for r in revoked_memberships %}

REVOKE {{ conn|qtIdent(r) }} FROM {{ conn|qtIdent(new_name) }};
{%- endfor %}
{%- for r in revoked_admins %}

REVOKE ADMIN OPTION FOR {{ conn|qtIdent(r) }} FROM {{ conn|qtIdent(new_name) }};
{%- endfor %}
{%- for m in granted_memberships %}

GRANT {{ conn|qtIdent(m.role) }} TO {{ conn|qtIdent(new_name) }}{% if m.admin %} WITH ADMIN OPTION{% endif %};
{%- endfor %}
{%- for s in reset_settings %}

ALTER ROLE {{ conn|qtIdent(new_name) }}{% if s.database %} IN DATABASE {{ conn|qtIdent(s.database) }}{% endif %} RESET {{ s.name_sql }};
{%- endfor %}
{%- for s in set_settings %}

ALTER ROLE {{ conn|qtIdent(new_name) }}{% if s.database %} IN DATABASE {{ conn|qtIdent(s.database) }}{% endif %} SET {{ s.name_sql }} TO {{ s.value_sql }};
{%- endfor %}
{%- if comment_changed %}

COMMENT ON ROLE {{ conn|qtIdent(new_name) }}
    IS {% if comment %}{{ comment|qtLiteral(conn) }}{% else %}NULL{% endif %};
{%- endif %}
