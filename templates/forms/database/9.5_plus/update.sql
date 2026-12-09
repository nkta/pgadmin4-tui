{# Modification d'une base de données — diff uniquement (PostgreSQL >= 9.5, avec ALLOW_CONNECTIONS ; inspiré de pgAdmin databases/sql/default/alter_offline.sql et alter_online.sql). #}
{%- if renamed %}
ALTER DATABASE {{ conn|qtIdent(old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};
{%- endif %}
{%- if owner %}

ALTER DATABASE {{ conn|qtIdent(new_name) }}
    OWNER TO {{ conn|qtIdent(owner) }};
{%- endif %}
{%- if tablespace %}

ALTER DATABASE {{ conn|qtIdent(new_name) }}
    SET TABLESPACE {{ conn|qtIdent(tablespace) }};
{%- endif %}
{%- if conn_limit is not none %}

ALTER DATABASE {{ conn|qtIdent(new_name) }}
    WITH CONNECTION LIMIT = {{ conn_limit }};
{%- endif %}
{%- if allow_connections is not none %}

ALTER DATABASE {{ conn|qtIdent(new_name) }}
    WITH ALLOW_CONNECTIONS = {{ allow_connections|qtLiteral(conn) }};
{%- endif %}
{%- if is_template is not none %}

ALTER DATABASE {{ conn|qtIdent(new_name) }}
    WITH IS_TEMPLATE = {{ is_template|qtLiteral(conn) }};
{%- endif %}
{%- for name_sql in reset_settings %}

ALTER DATABASE {{ conn|qtIdent(new_name) }}
    RESET {{ name_sql }};
{%- endfor %}
{%- for s in set_settings %}

ALTER DATABASE {{ conn|qtIdent(new_name) }}
    SET {{ s.name_sql }} TO {{ s.value_sql }};
{%- endfor %}
{%- if comment_changed %}

COMMENT ON DATABASE {{ conn|qtIdent(new_name) }}
    IS {% if comment %}{{ comment|qtLiteral(conn) }}{% else %}NULL{% endif %};
{%- endif %}
