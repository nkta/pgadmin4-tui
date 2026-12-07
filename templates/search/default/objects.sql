{# Recherche d'objets dans la base courante (insensible à la casse, schémas système exclus).
   Types : tables, vues, vues matérialisées, fonctions, séquences, colonnes, index, triggers.
   Colonnes retournées : obj_type, schema_name, parent_kind, parent_name, obj_name, node_label, oid. #}
SELECT obj_type, schema_name, parent_kind, parent_name, obj_name, node_label, oid
FROM (
    {# Tables, vues, vues matérialisées et séquences #}
    SELECT
        CASE c.relkind
            WHEN 'r' THEN 'table'
            WHEN 'p' THEN 'table'
            WHEN 'v' THEN 'view'
            WHEN 'm' THEN 'mview'
            WHEN 'S' THEN 'sequence'
        END AS obj_type,
        n.nspname AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        c.relname AS obj_name,
        c.relname AS node_label,
        c.oid::text AS oid
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
{% if version_num is defined and version_num < 100000 %}
      AND c.relkind IN ('r', 'v', 'm', 'S')
{% else %}
      AND c.relkind IN ('r', 'p', 'v', 'm', 'S')
      AND NOT c.relispartition
{% endif %}
      AND c.relname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Fonctions et procédures #}
    SELECT
        'function'::text AS obj_type,
        n.nspname AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        p.proname AS obj_name,
        p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')' AS node_label,
        p.oid::text AS oid
    FROM pg_catalog.pg_proc p
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
{% if version_num is defined and version_num < 110000 %}
      AND NOT p.proisagg
{% else %}
      AND p.prokind IN ('f', 'p')
{% endif %}
      AND p.proname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Colonnes de tables, vues et vues matérialisées #}
    SELECT
        'column'::text AS obj_type,
        n.nspname AS schema_name,
        CASE t.relkind
            WHEN 'v' THEN 'view'
            WHEN 'm' THEN 'mview'
            ELSE 'table'
        END AS parent_kind,
        t.relname AS parent_name,
        a.attname AS obj_name,
        a.attname || ' : ' || pg_catalog.format_type(a.atttypid, a.atttypmod) AS node_label,
        a.attnum::text AS oid
    FROM pg_catalog.pg_attribute a
    JOIN pg_catalog.pg_class t ON t.oid = a.attrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
      AND a.attnum > 0
      AND NOT a.attisdropped
{% if version_num is defined and version_num < 100000 %}
      AND t.relkind IN ('r', 'v', 'm')
{% else %}
      AND t.relkind IN ('r', 'p', 'v', 'm')
      AND NOT t.relispartition
{% endif %}
      AND a.attname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Index de tables #}
    SELECT
        'index'::text AS obj_type,
        n.nspname AS schema_name,
        'table'::text AS parent_kind,
        t.relname AS parent_name,
        ci.relname AS obj_name,
        ci.relname AS node_label,
        ci.oid::text AS oid
    FROM pg_catalog.pg_index i
    JOIN pg_catalog.pg_class ci ON ci.oid = i.indexrelid
    JOIN pg_catalog.pg_class t ON t.oid = i.indrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
{% if version_num is defined and version_num < 100000 %}
      AND t.relkind = 'r'
{% else %}
      AND t.relkind IN ('r', 'p')
      AND NOT t.relispartition
{% endif %}
      AND ci.relname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Triggers de tables (hors triggers internes) #}
    SELECT
        'trigger'::text AS obj_type,
        n.nspname AS schema_name,
        'table'::text AS parent_kind,
        t.relname AS parent_name,
        tr.tgname AS obj_name,
        tr.tgname AS node_label,
        tr.oid::text AS oid
    FROM pg_catalog.pg_trigger tr
    JOIN pg_catalog.pg_class t ON t.oid = tr.tgrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
      AND NOT tr.tgisinternal
{% if version_num is defined and version_num < 100000 %}
      AND t.relkind = 'r'
{% else %}
      AND t.relkind IN ('r', 'p')
      AND NOT t.relispartition
{% endif %}
      AND tr.tgname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'
) objs
ORDER BY
    CASE obj_type
        WHEN 'table' THEN 1
        WHEN 'view' THEN 2
        WHEN 'mview' THEN 3
        WHEN 'function' THEN 4
        WHEN 'sequence' THEN 5
        WHEN 'column' THEN 6
        WHEN 'index' THEN 7
        WHEN 'trigger' THEN 8
        ELSE 9
    END,
    schema_name,
    obj_name,
    COALESCE(parent_name, ''),
    node_label
{% if limit is defined %}
LIMIT {{ limit }}
{% endif %};
