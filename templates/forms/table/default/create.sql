{# Création d'une table (inspiré de pgAdmin tables/sql/default/create.sql). #}
CREATE TABLE {{ conn|qtIdent(schema, name) }}{% if columns|length == 0 %} ();{% else %} (
{% for c in columns %}
    {{ conn|qtIdent(c.name) }} {{ c.data_type }}{% if c.not_null %} NOT NULL{% endif %}{% if c.default_expr %} DEFAULT {{ c.default_expr }}{% endif %}{% if not loop.last or primary_key|length > 0 %},{% endif %}

{% endfor %}
{% if primary_key|length > 0 %}
    PRIMARY KEY ({% for pk in primary_key %}{{ conn|qtIdent(pk) }}{% if not loop.last %}, {% endif %}{% endfor %})
{% endif %}
);{% endif %}
{% if comment %}

COMMENT ON TABLE {{ conn|qtIdent(schema, name) }}
    IS {{ comment|qtLiteral(conn) }};
{% endif %}
