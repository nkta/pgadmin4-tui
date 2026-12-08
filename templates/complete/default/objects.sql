{# Catalogue d'autocomplétion SQL pour la base courante (schémas système exclus).
   Colonnes retournées : obj_type, schema_name, parent_name, obj_name, detail. #}
SELECT obj_type, schema_name, parent_name, obj_name, detail
FROM (
    {# Ordre du search_path actif (pour résoudre les tables non qualifiées) #}
    SELECT
        'search_path'::text AS obj_type,
        s.schema_name AS schema_name,
        NULL::text AS parent_name,
        s.schema_name AS obj_name,
        s.ord::text AS detail,
        s.ord::int AS sort_ord
    FROM pg_catalog.unnest(pg_catalog.current_schemas(false)) WITH ORDINALITY AS s(schema_name, ord)

    UNION ALL

    {# Schémas utilisateur #}
    SELECT
        'schema'::text AS obj_type,
        n.nspname AS schema_name,
        NULL::text AS parent_name,
        n.nspname AS obj_name,
        NULL::text AS detail,
        0 AS sort_ord
    FROM pg_catalog.pg_namespace n
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'

    UNION ALL

    {# Tables, tables étrangères, vues et vues matérialisées #}
    SELECT
        CASE c.relkind
            WHEN 'v' THEN 'view'
            WHEN 'm' THEN 'mview'
            ELSE 'table'
        END AS obj_type,
        n.nspname AS schema_name,
        NULL::text AS parent_name,
        c.relname AS obj_name,
        NULL::text AS detail,
        0 AS sort_ord
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
{% if version_num is defined and version_num < 100000 %}
      AND c.relkind IN ('r', 'f', 'v', 'm')
{% else %}
      AND c.relkind IN ('r', 'p', 'f', 'v', 'm')
      AND NOT c.relispartition
{% endif %}

    UNION ALL

    {# Colonnes des tables, vues et vues matérialisées #}
    SELECT
        'column'::text AS obj_type,
        n.nspname AS schema_name,
        c.relname AS parent_name,
        a.attname AS obj_name,
        pg_catalog.format_type(a.atttypid, a.atttypmod) AS detail,
        a.attnum::int AS sort_ord
    FROM pg_catalog.pg_attribute a
    JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
      AND a.attnum > 0
      AND NOT a.attisdropped
{% if version_num is defined and version_num < 100000 %}
      AND c.relkind IN ('r', 'f', 'v', 'm')
{% else %}
      AND c.relkind IN ('r', 'p', 'f', 'v', 'm')
      AND NOT c.relispartition
{% endif %}

    UNION ALL

    {# Fonctions et procédures utilisateur #}
    SELECT
        'function'::text AS obj_type,
        n.nspname AS schema_name,
        NULL::text AS parent_name,
        p.proname AS obj_name,
        '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')' AS detail,
        0 AS sort_ord
    FROM pg_catalog.pg_proc p
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
{% if version_num is defined and version_num < 110000 %}
      AND NOT p.proisagg
{% else %}
      AND p.prokind IN ('f', 'p')
{% endif %}
) objs
ORDER BY
    obj_type,
    schema_name,
    COALESCE(parent_name, ''),
    sort_ord,
    obj_name;
