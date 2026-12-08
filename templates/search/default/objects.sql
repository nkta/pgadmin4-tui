{# Recherche d'objets dans la base courante (insensible à la casse, schémas système exclus).
   Types : tables, partitions, vues, vues matérialisées, tables étrangères, fonctions, séquences,
   types, domaines, extensions, triggers d'événement, wrappers FDW, tablespaces, colonnes, index, triggers.
   Colonnes retournées : obj_type, schema_name, parent_kind, parent_name, obj_name, node_label, oid. #}
SELECT obj_type, schema_name, parent_kind, parent_name, obj_name, node_label, oid
FROM (
    {# Tables, vues, vues matérialisées, tables étrangères et séquences #}
    SELECT
        CASE c.relkind
            WHEN 'r' THEN 'table'
            WHEN 'p' THEN 'table'
            WHEN 'v' THEN 'view'
            WHEN 'm' THEN 'mview'
            WHEN 'f' THEN 'foreign_table'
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
      AND c.relkind IN ('r', 'v', 'm', 'f', 'S')
{% else %}
      AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
      AND NOT c.relispartition
{% endif %}
      AND c.relname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

{% if version_num is not defined or version_num >= 100000 %}
    UNION ALL

    {# Partitions directes de tables partitionnées (PG 10+) #}
    SELECT
        'partition'::text AS obj_type,
        pn.nspname AS schema_name,
        'table'::text AS parent_kind,
        p.relname AS parent_name,
        c.relname AS obj_name,
        c.relname AS node_label,
        c.oid::text AS oid
    FROM pg_catalog.pg_inherits i
    JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
    JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
    JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace
    WHERE c.relispartition
      AND NOT p.relispartition
      AND pn.nspname NOT LIKE 'pg\_%'
      AND pn.nspname <> 'information_schema'
      AND c.relname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'
{% endif %}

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

    {# Colonnes de tables, vues, vues matérialisées et tables étrangères #}
    SELECT
        'column'::text AS obj_type,
        n.nspname AS schema_name,
        CASE t.relkind
            WHEN 'v' THEN 'view'
            WHEN 'm' THEN 'mview'
            WHEN 'f' THEN 'foreign_table'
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
      AND t.relkind IN ('r', 'v', 'm', 'f')
{% else %}
      AND t.relkind IN ('r', 'p', 'v', 'm', 'f')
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

    UNION ALL

    {# Types utilisateur (composite, enum, range, base) #}
    SELECT
        'type'::text AS obj_type,
        n.nspname AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        t.typname AS obj_name,
        t.typname AS node_label,
        t.oid::text AS oid
    FROM pg_catalog.pg_type t
    JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
    LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
    LEFT JOIN pg_catalog.pg_type e ON e.oid = t.typelem
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
      AND t.typtype IN ('b', 'c', 'e', 'r')
      AND (t.typrelid = 0 OR c.relkind = 'c')
      AND (t.typelem = 0 OR e.typarray <> t.oid)
      AND t.typname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Domaines #}
    SELECT
        'domain'::text AS obj_type,
        n.nspname AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        d.typname AS obj_name,
        d.typname AS node_label,
        d.oid::text AS oid
    FROM pg_catalog.pg_type d
    JOIN pg_catalog.pg_namespace n ON n.oid = d.typnamespace
    WHERE n.nspname NOT LIKE 'pg\_%'
      AND n.nspname <> 'information_schema'
      AND d.typtype = 'd'
      AND d.typname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Extensions de la base #}
    SELECT
        'extension'::text AS obj_type,
        ''::text AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        x.extname AS obj_name,
        x.extname AS node_label,
        x.oid::text AS oid
    FROM pg_catalog.pg_extension x
    WHERE x.extname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Triggers d'événement de la base #}
    SELECT
        'event_trigger'::text AS obj_type,
        ''::text AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        e.evtname AS obj_name,
        e.evtname AS node_label,
        e.oid::text AS oid
    FROM pg_catalog.pg_event_trigger e
    WHERE e.evtname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Wrappers de données étrangères (FDW) #}
    SELECT
        'fdw'::text AS obj_type,
        ''::text AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        f.fdwname AS obj_name,
        f.fdwname AS node_label,
        f.oid::text AS oid
    FROM pg_catalog.pg_foreign_data_wrapper f
    WHERE f.fdwname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'

    UNION ALL

    {# Tablespaces du serveur #}
    SELECT
        'tablespace'::text AS obj_type,
        ''::text AS schema_name,
        NULL::text AS parent_kind,
        NULL::text AS parent_name,
        ts.spcname AS obj_name,
        ts.spcname AS node_label,
        ts.oid::text AS oid
    FROM pg_catalog.pg_tablespace ts
    WHERE ts.spcname ILIKE {{ pattern|qtLiteral(conn) }} ESCAPE E'\\'
) objs
ORDER BY
    CASE obj_type
        WHEN 'table' THEN 1
        WHEN 'partition' THEN 2
        WHEN 'view' THEN 3
        WHEN 'mview' THEN 4
        WHEN 'foreign_table' THEN 5
        WHEN 'function' THEN 6
        WHEN 'sequence' THEN 7
        WHEN 'type' THEN 8
        WHEN 'domain' THEN 9
        WHEN 'extension' THEN 10
        WHEN 'event_trigger' THEN 11
        WHEN 'fdw' THEN 12
        WHEN 'tablespace' THEN 13
        WHEN 'column' THEN 14
        WHEN 'index' THEN 15
        WHEN 'trigger' THEN 16
        ELSE 17
    END,
    schema_name,
    obj_name,
    COALESCE(parent_name, ''),
    node_label
{% if limit is defined %}
LIMIT {{ limit }}
{% endif %};
