# Feuille de route : finir pgadmin4-tui

État au 19 décembre 2026 (après le lot 27, version 0.1.0 publiée).
Feuille de route terminée : ~95 % de l'usage courant de pgAdmin4, ~90 % du total.

Historique : au 9 décembre (lot 12), ~65 % de l'usage courant, ~45 % du total.
Chaque lot = 3 tâches indépendantes, puis fusion, clippy, tests, test TUI.

## Lot 13 : création de tous les objets d'un schéma (`n`) — fait

Fait : `n` crée aussi vues, vues mat., fonctions et procédures, séquences, index, contraintes, triggers, types, domaines et extensions (src/create_objects.rs).

| Tâche | Contenu |
|---|---|
| A. Vues et routines | `n` sur Vues / Vues mat. / Fonctions / Procédures / Séquences : formulaire + aperçu `CREATE …` |
| B. Index, contraintes, triggers | `n` sur Index / Contraintes (PK, FK, UNIQUE, CHECK, EXCLUDE) / Triggers d'une table ; choix de colonnes, actions FK |
| C. Types et extensions | `n` sur Types (composite, enum, range) / Domaines / Extensions (liste `pg_available_extensions`) |

## Lot 14 : `F4` et `Suppr` sur les objets restants — fait

Fait : `F4` et `Suppr` sur les 20 types d'objets restants (src/alter_misc.rs) ; nœuds Règles et Politiques ajoutés sous chaque table ; `n` crée aussi règles et politiques.

| Tâche | Contenu |
|---|---|
| A. Objets de table | Trigger, contrainte, règle, politique RLS : modifier (`F4`), supprimer |
| B. Objets de schéma | Domaine, type, collation, configurations/dictionnaires FTS, table étrangère |
| C. Objets de base et serveur | Extension (version, schéma), tablespace, FDW, serveur étranger, mappage, publication, abonnement, trigger d'événement |

## Lot 15 : éditeur de requêtes et grille — fait

Fait : EXPLAIN (colonne « Part », onglet statistiques par nœud/table), chercher/remplacer/aller à la ligne/commenter, favoris `Ctrl+B`, copie `C`, collage de lignes, géométrie EWKB→WKT, mode lot `L` + `Ctrl+S`.

| Tâche | Contenu |
|---|---|
| A. Plan EXPLAIN visuel | Arbre des nœuds avec coûts relatifs, barres de temps, nœuds coûteux en couleur, détail du nœud (comme l'onglet « Explain » graphique) |
| B. Éditeur | Chercher / remplacer (regex), aller à la ligne, commenter/décommenter, requêtes favorites nommées |
| C. Grille | Copier avec en-têtes, coller des lignes (insert multiple), visionneuse JSON indentée, géométrie en WKT, sauvegarde des modifs en lot |

## Lot 16 — fait : ERD et Schema Diff complets

| Tâche | Contenu |
|---|---|
| A. ERD modifiable | Ajouter / modifier tables et relations dans le diagramme, puis générer le SQL |
| B. ERD export | Export SQL, Mermaid, Graphviz DOT ; ERD d'une sélection de tables |
| C. Schema Diff complet | Tous les types d'objets (fonctions, vues, index, triggers, types…), script de synchronisation ordonné par dépendances |

Fait : édition de l'ERD (`a` table, `c` colonne, `f` relation, `x` supprimer, `u` annuler, `g`/`s` SQL, `Espace`/`v`/`V` sélection) ; Schema Diff étendu aux types, domaines et politiques RLS, vues ordonnées par dépendances.

## Lot 17 — fait : débogueur, pgAgent, outils serveur

| Tâche | Contenu |
|---|---|
| A. Débogueur PL/pgSQL | Extension `pldbgapi` : points d'arrêt, pas à pas, variables, pile d'appels |
| B. pgAgent | Tâches, étapes, planifications : lister, créer, modifier, lancer, historique |
| C. Outils serveur | Groupes de serveurs dans l'arbre, sauvegarde des globals / du serveur entier (`pg_dumpall`), options avancées de restauration, écran de préférences |

## Lot 18 : finition et livraison

| Tâche | Contenu |
|---|---|
| A. Compatibilité — fait | Matrice Docker PG 12 à 18 (`scripts/pg-matrix.sh`), parcours complet de l'arbre sur chaque version ; minimum annoncé : PG 12 |
| B. Qualité — fait | Tests ajoutés à alter_table et alter_role ; 8 gros modules découpés en sous-modules ; 10 000 tables mesurées (bug de limite de lignes corrigé) ; `cargo fmt` appliqué |
| C. Livraison — fait | Templates intégrés au binaire, `--version`/`--help`, `scripts/release.sh`, `cargo install`, CI GitHub Actions (fmt, clippy, tests, PG 12 à 18) et release sur tag, section Installation |

## Lot 19 — fait : tests de bout en bout

| Tâche | Contenu |
|---|---|
| Harnais | `tests/tui/mod.rs` : vrai binaire dans un pseudo-terminal, écran lu par `vt100`, config isolée |
| Scénarios | 26 tests (dont `psql`, sauvegarde et restauration) dans `tests/e2e.rs`, joués sur PG 12 à 18 par la matrice et la CI |

## Lot 21 — souris, étape 1

| Tâche | Contenu |
|---|---|
| Fait | Clic panneaux, arbre (flèche, double-clic), onglets, cellules (double-clic = `v`), curseur de l'éditeur ; molette ; option `F11` / `mouse` ; 5 scénarios de bout en bout |
| Étape 2 (lot 22, fait) | Séparateurs glissables ; champs cliquables (préférences, création d'objets, formulaires table/colonne/schéma/base/suppression) ; listes cliquables (historique, favoris, recherche, macros) ; clic dehors ferme les fenêtres légères ; 3 scénarios de bout en bout |
| Fin de l'étape 2 (lot 23, fait) | Formulaires `F4` (table, colonne, vue, fonction, séquence, index, rôle, base, schéma), droits, maintenance, sauvegarde/restauration, import ; 5 scénarios de bout en bout |
| Étape 3 (lot 24, fait) | Menu clic droit (arbre, tableau de bord, ERD), Maj+F10 ; ERD et tableau de bord à la souris |
| Étape 4 (lot 25, fait) | Débogueur `B` et pgAgent `J` à la souris ; barres d'aide cliquables |

## Lot 26 — fait : AWS

| Tâche | Contenu |
|---|---|
| `password_command` | Mot de passe fourni par une commande (jeton IAM RDS, Secrets Manager), cache 10 min, oublié si refusé |
| `ssm_target` | Tunnel AWS SSM lancé et fermé par l'application (`ssm_region`, `ssm_profile`) |
| Tests | Unitaires (commande, tunnel factice) + 1 scénario de bout en bout avec un faux `aws` |

## Lot 27 — fait : import pgAdmin et publication

| Tâche | Contenu |
|---|---|
| Import | `pgadmin4-tui --import-servers servers.json` : serveurs d'un export pgAdmin 4 (groupes, TLS, SSH, couleur), doublons ignorés |
| Publication | Licence PostgreSQL (`LICENSE`), dépôt GitHub public `nkta/pgadmin4-tui`, release v0.1.0 via `dist` (binaires Linux et macOS, script d'installation), paquet crates.io |

## Lot 28 — fait : interface embellie

| Tâche | Contenu |
|---|---|
| Thème « moderne » (défaut) | Palette inspirée de bruno-tui : fond anthracite, accent doré, cadres arrondis, sélection en bandeau gris |
| Mise en page | En-tête (application · serveur › base · rappel F12/F1) et barre des touches du panneau actif |
| Compatibilité | Thèmes sombre / clair / contraste inchangés (`F12`) ; tests e2e adaptés aux deux aspects |

## Hors périmètre (pas de sens dans un terminal)

- Mode web multi-utilisateurs.
- Création d'instances cloud (BigAnimal, AWS RDS…) : la connexion à RDS, elle, est gérée (lot 26).
- Carte des données géographiques (remplacée par l'affichage WKT).

## Estimation après chaque lot

| Après | Usage courant | Total |
|---|---|---|
| Lot 13 | ~72 % | ~52 % |
| Lot 14 | ~80 % | ~62 % |
| Lot 15 | ~88 % | ~70 % |
| Lot 16 | ~92 % | ~78 % |
| Lot 17 | ~95 % | ~90 % |
| Lot 18 | ~95 % | ~90 %, stable et livrable |
