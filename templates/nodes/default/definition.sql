{# Définition SQL d'un objet, à partir de son oid. #}
{% if kind == 'function' %}
SELECT pg_catalog.pg_get_functiondef({{ oid }}::oid);
{% elif kind == 'index' %}
SELECT pg_catalog.pg_get_indexdef({{ oid }}::oid) || ';';
{% elif kind == 'constraint' %}
SELECT 'ALTER TABLE ' || conrelid::regclass::text
       || E'\n    ADD CONSTRAINT ' || pg_catalog.quote_ident(conname)
       || ' ' || pg_catalog.pg_get_constraintdef(oid) || ';'
FROM pg_catalog.pg_constraint
WHERE oid = {{ oid }}::oid;
{% elif kind == 'trigger' %}
SELECT pg_catalog.pg_get_triggerdef({{ oid }}::oid, true) || ';';
{% elif kind == 'view' %}
SELECT 'CREATE OR REPLACE VIEW ' || {{ oid }}::oid::regclass::text || E' AS\n'
       || pg_catalog.pg_get_viewdef({{ oid }}::oid, true);
{% elif kind == 'mview' %}
SELECT 'CREATE MATERIALIZED VIEW ' || {{ oid }}::oid::regclass::text || E' AS\n'
       || pg_catalog.pg_get_viewdef({{ oid }}::oid, true);
{% endif %}
