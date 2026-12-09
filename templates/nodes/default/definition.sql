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
{% elif kind == 'rule' %}
SELECT pg_catalog.pg_get_ruledef({{ oid }}::oid, true);
{% elif kind == 'policy' %}
SELECT 'CREATE POLICY ' || pg_catalog.quote_ident(p.polname)
       || E'\n    ON ' || p.polrelid::regclass::text
       || CASE WHEN NOT p.polpermissive THEN E'\n    AS RESTRICTIVE' ELSE '' END
       || E'\n    FOR ' || CASE p.polcmd WHEN 'r' THEN 'SELECT' WHEN 'a' THEN 'INSERT'
                                  WHEN 'w' THEN 'UPDATE' WHEN 'd' THEN 'DELETE' ELSE 'ALL' END
       || E'\n    TO ' || CASE WHEN p.polroles = '{0}' THEN 'PUBLIC'
             ELSE (SELECT pg_catalog.string_agg(pg_catalog.quote_ident(rolname), ', ' ORDER BY rolname)
                   FROM pg_catalog.pg_roles WHERE oid = ANY (p.polroles)) END
       || COALESCE(E'\n    USING (' || pg_catalog.pg_get_expr(p.polqual, p.polrelid) || ')', '')
       || COALESCE(E'\n    WITH CHECK (' || pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) || ')', '')
       || ';'
FROM pg_catalog.pg_policy p
WHERE p.oid = {{ oid }}::oid;
{% endif %}
