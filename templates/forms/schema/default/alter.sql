{# Modification d'un schéma — diff uniquement (inspiré de pgAdmin schemas/pg/default/sql/update.sql). #}
{%- if renamed %}
ALTER SCHEMA {{ conn|qtIdent(old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};
{%- endif %}
{%- if owner %}

ALTER SCHEMA {{ conn|qtIdent(new_name) }}
    OWNER TO {{ conn|qtIdent(owner) }};
{%- endif %}
{%- if comment_changed %}

COMMENT ON SCHEMA {{ conn|qtIdent(new_name) }}
    IS {% if comment %}{{ comment|qtLiteral(conn) }}{% else %}NULL{% endif %};
{%- endif %}
