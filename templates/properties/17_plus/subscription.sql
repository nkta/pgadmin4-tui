{# Propriétés d'un abonnement (PostgreSQL 17+, mot de passe masqué). #}
SELECT sub.subname AS "Nom",
       sub.oid AS "OID",
       pg_catalog.pg_get_userbyid(sub.subowner) AS "Propriétaire",
       sub.subenabled AS "Activé",
       pg_catalog.array_to_string(sub.subpublications, ', ') AS "Publications",
       pg_catalog.regexp_replace(
           pg_catalog.regexp_replace(
               pg_catalog.regexp_replace(
                   sub.subconninfo,
                   '(^|[[:space:]])password[[:space:]]*=[[:space:]]*''([^''\\]|\\.|'''')*''',
                   '\1password=********',
                   'gi'
               ),
               '(^|[[:space:]])password[[:space:]]*=[[:space:]]*[^[:space:]'']+',
               '\1password=********',
               'gi'
           ),
           '(://[^:/@[:space:]]+:)[^/@[:space:]]+@',
           '\1********@',
           'g'
       ) AS "Connexion",
       sub.subslotname AS "Slot de réplication",
       sub.subsynccommit AS "synchronous_commit",
       sub.subbinary AS "Binaire",
       CASE sub.substream
           WHEN 'f' THEN 'off'
           WHEN 't' THEN 'on'
           WHEN 'p' THEN 'parallel'
           ELSE sub.substream::text
       END AS "Streaming",
       CASE sub.subtwophasestate
           WHEN 'd' THEN 'disabled'
           WHEN 'p' THEN 'pending'
           WHEN 'e' THEN 'enabled'
           ELSE sub.subtwophasestate::text
       END AS "Validation deux phases",
       sub.subdisableonerr AS "Désactiver si erreur",
       sub.subpasswordrequired AS "Mot de passe requis",
       sub.subrunasowner AS "Exécuter en propriétaire",
       sub.suborigin AS "Origine",
       sub.subfailover AS "Basculement (failover)",
       pg_catalog.obj_description(sub.oid, 'pg_subscription') AS "Commentaire"
FROM pg_catalog.pg_subscription sub
WHERE sub.oid = {{ oid }}::oid;
