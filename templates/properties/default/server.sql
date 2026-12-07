{# Propriétés du serveur. Une ligne ; chaque colonne devient une propriété. #}
SELECT pg_catalog.version() AS "Version",
       pg_catalog.current_setting('server_version') AS "Version courte",
       current_user AS "Utilisateur connecté",
       pg_catalog.inet_server_addr()::text AS "Adresse",
       pg_catalog.inet_server_port() AS "Port",
       pg_catalog.pg_postmaster_start_time() AS "Démarré le",
       date_trunc('second', now() - pg_catalog.pg_postmaster_start_time()) AS "Depuis",
       CASE WHEN pg_catalog.pg_is_in_recovery() THEN 'oui' ELSE 'non' END AS "Serveur secondaire (standby)",
       pg_catalog.current_setting('max_connections') AS "Connexions max",
       (SELECT count(*) FROM pg_catalog.pg_stat_activity) AS "Connexions ouvertes",
       (SELECT CASE WHEN ssl THEN 'oui · ' || version || ' · ' || cipher ELSE 'non' END
          FROM pg_catalog.pg_stat_ssl WHERE pid = pg_catalog.pg_backend_pid()) AS "Connexion chiffrée (TLS)",
       pg_catalog.current_setting('server_encoding') AS "Encodage",
       pg_catalog.current_setting('TimeZone') AS "Fuseau horaire";
