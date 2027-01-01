# pgadmin4-tui

Client PostgreSQL en mode terminal (TUI), écrit en Rust, inspiré de pgAdmin4.

**Versions prises en charge : PostgreSQL 12 à 18.**
Chaque version est testée (voir « Tests » plus bas).
Les versions plus anciennes peuvent fonctionner en partie, sans garantie.

## Installation

| Méthode | Commande |
|---|---|
| Binaire précompilé (Linux, macOS) | `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/nkta/pgadmin4-tui/releases/latest/download/pgadmin4-tui-installer.sh \| sh` |
| crates.io | `cargo install pgadmin4-tui --locked` |
| Depuis les sources | `cargo install --git https://github.com/nkta/pgadmin4-tui --locked` |

- Binaires : Linux x86_64 et ARM, macOS x86_64 et ARM. Windows n'est pas pris en charge.
- Pour compiler (crates.io, sources) : Rust 1.88 ou plus récent, un compilateur C et `cmake`
  (bibliothèque TLS `aws-lc-rs`).
- Archive locale sans GitHub : `scripts/release.sh` (dans `dist/`).

Le binaire est autonome : les templates SQL sont intégrés.
Pour tester un template modifié sans recompiler : `PGADMIN4_TUI_TEMPLATES=/chemin/templates pgadmin4-tui`.

**Outils externes facultatifs**

| Outil | Utilisé pour |
|---|---|
| `pg_dump`, `pg_restore`, `pg_dumpall` | sauvegarde et restauration |
| `psql` | console `P` |
| `wl-copy` ou `xclip` | presse-papier (sinon séquence OSC 52 du terminal) |

## Lancer

```bash
pgadmin4-tui          # ou, depuis les sources : cargo run
```

**Venir de pgAdmin 4** : exporter les serveurs (« Outils › Importer/Exporter des serveurs »,
ou `python setup.py dump-servers servers.json`), puis :

```bash
pgadmin4-tui --import-servers servers.json
```

- Repris : nom, groupe, hôte, port, base, utilisateur, TLS (mode et certificats),
  tunnel SSH, couleur.
- Un serveur dont le nom existe déjà est ignoré : l'import peut être relancé.
- Les mots de passe ne sont pas exportés par pgAdmin : ils sont demandés à la connexion.
- Les options non reprises (`passfile`, `Service`, chemins `<STORAGE_DIR>`) sont signalées.
- La config est sauvegardée en `config.toml.bak` avant l'ajout.

Au premier lancement, un fichier de config d'exemple est créé :

- `~/.config/pgadmin4-tui/config.toml`

```toml
[[servers]]
name = "local"
host = "localhost"
port = 5432
user = "postgres"
# password = "postgres"   # facultatif : sinon ~/.pgpass, PGPASSWORD, ou demandé à la connexion
dbname = "postgres"
# pg_bin_dir = "/usr/lib/postgresql/17/bin" # optionnel : dossier de pg_dump / pg_restore / psql
# color = "red"                             # optionnel : couleur visuelle (nom ou #RRGGBB)
# read_only = false                         # optionnel : true pour protéger le serveur en lecture seule
# ssh_host = "bastion.exemple.com"          # optionnel : active un tunnel SSH pour ce serveur
# ssh_port = 22                             # optionnel : port SSH (22 par défaut)
# ssh_user = "alice"                        # optionnel : utilisateur SSH (sinon $USER)
# ssh_key = "~/.ssh/id_ed25519"             # optionnel : clé privée SSH (~ accepté)
# ssh_password = "..."                      # déconseillé : sinon agent SSH, clé ou modale
# ssh_key_passphrase = "..."                # déconseillé : sinon demandée via la modale
```

## Authentification et mot de passe

Il n'est pas nécessaire d'écrire les mots de passe en clair dans `config.toml`. Pour chaque connexion `(serveur, base)`, le mot de passe est recherché dans l'ordre suivant :

1. **Mot de passe de la session** (déjà saisi dans la fenêtre modale pour ce serveur) ;
2. **`password` dans `config.toml`** (conservé pour compatibilité) ;
3. **`password_command`** : commande shell dont la première ligne de sortie est le mot de passe (jeton IAM RDS, AWS Secrets Manager, `pass`, `op`…). Résultat gardé en mémoire 10 minutes (un jeton IAM vit 15 minutes), relancé si le serveur refuse le mot de passe ; délai maximal 30 s. En cas d'échec, le message s'affiche dans la fenêtre de mot de passe ;
4. **Fichier `~/.pgpass`** (ou chemin indiqué par la variable d'environnement `PGPASSFILE`), au format exact de libpq :
   - Format : `hostname:port:database:username:password` (première ligne correspondante retenue, commentaires `#`, jokers `*`, échappements `\:` et `\\` dans tous les champs).
   - Sécurité sous Unix : comme libpq, le fichier est **ignoré** s'il est accessible au groupe ou aux autres (droits `0600` ou `0400` requis).
5. **Variable d'environnement `PGPASSWORD`** ;
6. **Invite interactive** : si aucune source ne fournit de mot de passe (ou si l'authentification échoue avec un mot de passe invalide), une fenêtre modale « *Mot de passe pour user@host:port* » s'ouvre avec saisie masquée (`●`).
   - Le mot de passe saisi est conservé **uniquement en mémoire** pour toute la durée de la session (réutilisé pour les autres bases du même serveur) et n'est jamais écrit sur disque par défaut.
   - Une case optionnelle **`[ ] Enregistrer dans ~/.pgpass (0600)`** (`Tab` + `Espace` ou `Ctrl+S`), décochée par défaut, permet — uniquement si l'utilisateur la coche explicitement et une fois la connexion réussie — d'enregistrer l'entrée `host:port:*:user:password` dans `~/.pgpass` (ou `$PGPASSFILE`) avec les permissions Unix `0600`.

## Connexion chiffrée (TLS)

Mêmes réglages que libpq, dans chaque bloc `[[servers]]` :

| Clé | Rôle |
|---|---|
| `sslmode` | `disable`, `prefer` (défaut), `require`, `verify-ca`, `verify-full` |
| `sslrootcert` | CA de confiance (sinon `~/.postgresql/root.crt`, sinon celles du système) |
| `sslcert` / `sslkey` | Certificat client (sinon ceux de `~/.postgresql/`, s'ils existent) |

- `prefer` et `require` chiffrent sans vérifier le certificat, comme libpq.
- Pour un vrai serveur, préférer `verify-full`.
- Le titre de l'éditeur indique si la connexion est chiffrée.
- TLS assuré par rustls (pas d'OpenSSL).

## Tunnel SSH

Comme l'onglet « SSH Tunnel » de pgAdmin4, chaque bloc `[[servers]]` peut traverser un bastion SSH en Rust pur (`russh`) :

```toml
[[servers]]
name = "prod-tunnel"
host = "pg-interne.lan"   # hôte PostgreSQL vu depuis le bastion SSH
port = 5432
user = "app_ro"
dbname = "prod"
read_only = true
ssh_host = "bastion.exemple.com"
ssh_port = 22
ssh_user = "alice"
ssh_key = "~/.ssh/id_ed25519"
```

| Clé | Rôle |
|---|---|
| `ssh_host` | Hôte du bastion SSH (sa présence active le tunnel pour ce serveur) |
| `ssh_port` | Port SSH (défaut `22`) |
| `ssh_user` | Utilisateur SSH (défaut : `$USER` / `$USERNAME`) |
| `ssh_key` | Chemin vers une clé privée OpenSSH (`~` accepté) |
| `ssh_password` | Mot de passe SSH (déconseillé : préférer l'agent SSH, une clé ou la modale interactive) |
| `ssh_key_passphrase` | Phrase secrète de la clé privée (déconseillé : demandée via la modale si chiffrée) |

- **Ordre d'authentification** :
  1. **Agent SSH** (`SSH_AUTH_SOCK` sous Unix) ;
  2. **Clé privée** (`ssh_key`, ou clés par défaut `~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa` non chiffrées). Si la clé configurée est chiffrée et sans passphrase, la modale masquée (`●`) la demande et la garde uniquement en mémoire pour la session ;
  3. **Mot de passe** (`ssh_password`, sinon demandé via la même modale masquée et conservé en mémoire pour la session).
- **Vérification de la clé d'hôte (`~/.ssh/known_hosts`)** :
  - Hôte connu et clé identique : connexion acceptée (y compris entrées `[hôte]:port`, jokers et entrées hachées `|1|…`).
  - Clé différente (ou `@revoked`) : **refus explicite** avec affichage des deux empreintes SHA256.
  - Hôte inconnu : une fenêtre modale affiche le type de clé et l'empreinte `SHA256:…` ; valider (`o` / `Entrée`) enregistre l'hôte dans `~/.ssh/known_hosts` et poursuit la connexion, `n` / `Échap` l'annule.
- **Portée du tunnel** : un seul tunnel local (`127.0.0.1:<port éphémère>`) est ouvert par serveur et réutilisé par **toutes** ses connexions (onglets partagés et transactions dédiées, connexions utilitaires, annulation `Canceller`, tableau de bord, Schema Diff, ainsi que `pg_dump` / `pg_restore` / `psql` via `PGHOST`/`PGPORT` locaux).
- **Visibilité et cycle de vie** : le titre de l'éditeur affiche `via SSH utilisateur@hôte` ; le tunnel est fermé proprement sur déconnexion (`X` sur le serveur dans l'arbre), modification/suppression du serveur ou fermeture de l'application. Les champs SSH sont aussi éditables depuis les formulaires `A` / `E` (test `Ctrl+T` inclus).

## AWS : RDS, IAM et tunnel SSM

| Besoin | Réglage |
|---|---|
| TLS vérifié | `sslmode = "verify-full"`, `sslrootcert` = bundle CA RDS |
| Jeton IAM | `password_command = "aws rds generate-db-auth-token …"` |
| Secrets Manager | `password_command = "aws secretsmanager get-secret-value … --query SecretString --output text"` |
| Bastion EC2 en SSH | `ssh_host`, `ssh_user`, `ssh_key` (voir ci-dessus) |
| Tunnel SSM sans SSH | `ssm_target` (+ `ssm_region`, `ssm_profile`) |

```toml
[[servers]]
name = "rds-prod"
host = "mabase.xxxx.eu-west-3.rds.amazonaws.com"   # hôte vu depuis l'instance SSM
port = 5432
user = "app"
dbname = "app"
sslmode = "verify-full"
sslrootcert = "~/.aws/global-bundle.pem"
password_command = "aws rds generate-db-auth-token --hostname mabase.xxxx.eu-west-3.rds.amazonaws.com --port 5432 --username app --region eu-west-3"
ssm_target = "i-0123456789abcdef0"
ssm_region = "eu-west-3"
ssm_profile = "prod"
```

- Le tunnel SSM lance `aws ssm start-session --document-name AWS-StartPortForwardingSessionToRemoteHost` vers `host:port`, sur un port local libre. Il faut l'AWS CLI et le `session-manager-plugin`.
- Comme pour SSH, un seul tunnel par serveur, partagé par toutes ses connexions et par `pg_dump` / `pg_restore` / `psql`. Le titre de l'éditeur affiche `via SSM i-…`.
- TLS garde le vrai nom d'hôte : `verify-full` marche à travers le tunnel.
- Le tunnel se ferme avec `X`, à la modification du serveur ou à la sortie. Sous Linux, il s'arrête aussi si l'application est tuée.
- `ssh_host` et `ssm_target` ne vont pas ensemble.
- Ces champs sont dans les formulaires `A` / `E` (test `Ctrl+T` inclus).
- `PGTUI_AWS_BIN` remplace la commande `aws` (chemin non standard).

## Touches

| Touche | Action |
|---|---|
| `F1` | Ouvrir / fermer l'aide intégrée plein écran (positionnée sur le contexte courant, `/` pour filtrer) |
| `F11` | Préférences (thème, lignes max., délais, souris) |
| `F12` | Changer de thème de couleurs (moderne → sombre → clair → contraste) |
| `Tab` | Changer de zone (arbre → requête → résultats) |
| `→` / `←` | Déplier / replier un nœud (arbre) · déplacer le curseur de cellule (résultats) |
| `/` dans l'arbre | Rechercher des objets dans la base courante (`↑`/`↓` choisir, `Entrée` aller à l'objet, `Échap` fermer) |
| `A` dans l'arbre (serveur ou racine) | Ajouter un serveur dans `config.toml`, y compris le tunnel SSH (`Ctrl+T` tester, `Ctrl+S` enregistrer, `Ctrl+U` vider un champ, `Alt+←`/`Alt+→` couleur, `Espace` TLS / lecture seule, `Échap` annuler) |
| `E` dans l'arbre (sur un serveur) | Modifier les propriétés du serveur sélectionné, y compris le tunnel SSH (`Ctrl+T` tester, `Ctrl+S` enregistrer, `Ctrl+U` vider un champ) |
| `X` dans l'arbre (sur un serveur) | Déconnecter proprement le serveur sélectionné (connexions PostgreSQL et tunnel SSH) |
| `Suppr` dans l'arbre (sur un serveur) | Retirer le serveur sélectionné de `config.toml` après confirmation (`o` / `n`) |
| `n` dans l'arbre (serveur, base, schéma, Tables, Colonnes) | Créer un objet : nouvelle base, nouveau schéma, nouvelle table ou nouvelle colonne (avec aperçu SQL) |
| `n` sur un dossier Vues, Vues matérialisées, Fonctions, Séquences, Index, Contraintes, Triggers, Types, Domaines, Extensions | Formulaire de création avec aperçu SQL en direct ; `Ctrl+S` exécute (en transaction, sauf `CONCURRENTLY` et extensions) |
| `F2` dans l'arbre (table, colonne de table, schéma) | Renommer l'objet (`ALTER … RENAME`) avec aperçu SQL |
| `F4` dans l'arbre | Modifier les propriétés de l'objet (tous les objets de l'arbre, sauf les dossiers et le serveur) |
| `n` sur le dossier « Rôles » / `Suppr` sur un rôle | Nouveau rôle / supprimer le rôle |
| `Suppr` dans l'arbre (tout objet de base ou de serveur) | Supprimer l'objet (`DROP … [CASCADE]`) après confirmation du nom |
| `n` / `N` dans l'arbre (autres nœuds) | Résultat suivant / précédent de la dernière recherche |
| `v` dans les résultats | Ouvrir la visionneuse de cellule en grand (multi-ligne, JSON indenté, XML, `y` copier, `Échap` fermer) |
| `[` / `]` dans les résultats (ou `Alt+PageUp` / `Alt+PageDown`) | Passer au résultat précédent / suivant (et au panneau Messages) d'un script multi-instructions |
| `m` dans les résultats | Basculer entre la grille de résultats et le panneau **Messages** (`INSERT 0 3`, `CREATE TABLE`, `NOTICE`, erreurs) |
| `Entrée` dans les résultats (dépendances `D` / Schema Diff) | Sélectionner l'objet dans l'arbre (dépendances) · ouvrir le diff unifié DDL dans l'éditeur (Schema Diff) |
| `s` dans les résultats (Schema Diff) | Générer le script SQL de migration (`cible → source`) dans un nouvel onglet de requête (sans exécution automatique) |
| `o` dans les résultats | Trier par la colonne courante (croissant `▲` → décroissant `▼` → ordre d'origine ; numérique si possible, `NULL` en dernier) |
| `f` dans les résultats | Filtrer les résultats (`texte`, `col:texte`, `col=valeur`, `col:null` ; `Entrée` valide, `Échap` annule) |
| `F` dans les résultats | Effacer le filtre actif |
| `e` dans les résultats | Éditer la cellule sélectionnée (`Entrée` valide, `Ctrl+N` met `NULL`, `Échap` annule) |
| `D` dans les résultats | Supprimer la ligne sélectionnée après confirmation (`o` / `n`) |
| `a` / `i` dans les résultats | Insérer une ligne (`↑`/`↓`/`Tab` : champ, `Ctrl+N` : `NULL`, `Entrée`/`Ctrl+S` : insérer, `Échap` : annuler) |
| `x` dans les résultats | Exporter les lignes visibles (filtrées et/ou triées) vers un fichier (`.csv`, `.tsv`, `.json`, `.md`) |
| `Ctrl+End` dans les résultats | Charger toutes les lignes restantes du curseur serveur (jusqu'à `max_rows`) et aller à la dernière ligne |
| `y` / `Y` dans les résultats | Copier la cellule courante (`y`) ou la ligne courante en TSV (`Y`) dans le presse-papier |
| `Entrée` sur une table, partition, table étrangère, vue ou séquence | Aperçu des 100 premières lignes |
| `Entrée` sur une fonction, un index, une contrainte, un trigger, un type, un domaine, une collation, un objet FTS, une publication, un abonnement, un mappage utilisateur, une extension, un tablespace ou un trigger d'événement | Définition / DDL SQL dans l'éditeur |
| `s` sur un objet de l'arbre (table, partition, vue, rôle, extension, type, domaine, collation, FTS, publication, abonnement, tablespace, trigger d'événement, table étrangère, FDW, serveur étranger, mappage utilisateur) | DDL complet ou définition SQL dans l'éditeur (mots de passe masqués pour les abonnements et mappages) |
| `p` sur n'importe quel objet (y compris rôle, tablespace, extension, type, domaine, collation, FTS, publication, abonnement, partition, table étrangère, FDW, serveur étranger, mappage utilisateur) | Propriétés (liste « Propriété / Valeur ») |
| `S` sur un serveur, une base, un schéma, un dossier ou un objet | Statistiques détaillées (« Statistique / Valeur » ou vue par objet triée par taille) |
| `D` dans l'arbre (tout objet : table, partition, table étrangère, vue, vue matérialisée, fonction, séquence, type, domaine, collation, FTS, index, contrainte, trigger, schéma, colonne, base, extension, trigger d'événement, publication, abonnement, FDW, serveur étranger, mappage utilisateur, rôle, tablespace) | Dépendances (« Dépend de » et « Dépendants ») de l'objet sélectionné |
| `Ctrl+D` dans l'arbre (sur un schéma) | Ouvrir **Schema Diff** pour comparer le schéma sélectionné (source) avec un autre schéma cible (même base, autre base ou autre serveur) |
| `r` dans l'arbre (sur un schéma ou une table) | Ouvrir le **Diagramme ERD** (modifiable : tables du schéma, ou table et ses voisines directes par clé étrangère) |
| `g` sur une table, vue, séquence, fonction, schéma ou base | Droits (ACL décodés : bénéficiaire, privilèges, `GRANT OPTION`, accordé par) |
| `G` sur une table, vue, vue matérialisée, séquence, fonction, schéma ou base | Assistant `GRANT` / `REVOKE` (bénéficiaire filtrable ou `PUBLIC`, cases privilèges, `WITH GRANT OPTION`, `CASCADE`, aperçu SQL en direct) |
| `c` sur une table ou une vue | Colonnes en détail |
| `b` sur une base, un schéma ou une table | Sauvegarde (`pg_dump`) : chemin, format (`custom`, `plain`, `directory`, `tar`) et options |
| `R` sur une base | Restauration (`pg_restore` ou `psql -f`) depuis un fichier/dossier, avec confirmation explicite |
| `I` sur une table | Importer des données depuis un fichier CSV, TSV ou texte (`COPY … FROM STDIN` en streaming dans une transaction) |
| `P` dans l'arbre | Console `psql` sur la base sélectionnée (interface suspendue, `\q` ou `Ctrl+D` pour revenir) |
| `M` sur une base, un schéma, une table, une vue matérialisée ou un index | Outil « Maintenance » (`VACUUM`, `ANALYZE`, `REINDEX`, `CLUSTER`, `REFRESH MATERIALIZED VIEW`) avec options versionnées PG et aperçu SQL en direct |
| `d` | Ouvrir / fermer le tableau de bord (niveau serveur ou filtré sur la base sélectionnée) |
| `g` dans le tableau de bord | Masquer / afficher la bande de graphiques temporels |
| `1` à `5` | Onglet du tableau de bord (activité, verrous, tx préparées, configuration, réplication) |
| `Entrée` dans le tableau de bord (Activité / Verrous) | Afficher le détail complet de la session sélectionnée (requête complète, attente, `blocked_by`, horaires…) ; `Échap` ferme |
| `K` dans le tableau de bord (Activité / Verrous) | Annuler la requête de la session sélectionnée (`pg_cancel_backend`) après confirmation (`o` / `n`) |
| `X` dans le tableau de bord (Activité / Verrous) | Terminer la session sélectionnée (`pg_terminate_backend`) après confirmation (`o` / `n`) |
| `F5` | Exécuter tout le script ou la sélection active (éditeur / résultats, avec résultats multiples) · rafraîchir le nœud déplié et le catalogue d'autocomplétion (arbre) |
| `Ctrl+Entrée` / `Alt+Entrée` | Exécuter uniquement l'instruction sous le curseur (ou la sélection active) |
| `Ctrl+Espace` / `Ctrl+N` dans l'éditeur | Ouvrir l'autocomplétion SQL (`↑`/`↓` choisir, `Entrée`/`Tab` insérer, `Échap` fermer) |
| `Tab` dans l'éditeur | Compléter après un mot partiel ou un point (`alias.`), sinon passer à la zone Résultats |
| `Alt+F` | Formater le SQL de l'éditeur (ou uniquement la sélection active) : mots-clés en majuscules, indentation des clauses et sous-requêtes |
| `Alt+M` puis `1` à `9` (ou `Ctrl+Alt+1` à `Ctrl+Alt+9`) | Exécuter la macro SQL n° 1 à 9 dans l'onglet courant (`$SELECTION$` remplacé par la sélection) |
| `Alt+0` | Ouvrir le gestionnaire de macros SQL (liste, éditer nom/SQL, exécuter, supprimer, enregistrer dans `macros.toml`) |
| `F7` | Plan d'exécution estimé (`EXPLAIN (FORMAT JSON)`) sur la sélection active ou l'instruction sous le curseur |
| `F8` / `Maj+F7` | Plan d'exécution réel (`EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)`) sur la sélection active ou l'instruction sous le curseur |
| `Ctrl+K` | Basculer le mode auto-commit / transaction manuelle (`TRANSACTION`) sur l'onglet courant |
| `F9` | Valider la transaction ouverte de l'onglet courant (`COMMIT`) |
| `F10` | Annuler la transaction ouverte ou en erreur de l'onglet courant (`ROLLBACK`) |
| `F3` | Ouvrir / fermer l'historique des requêtes (`/` filtrer, `Entrée` recharger dans l'onglet courant, `Échap` fermer) |
| `Ctrl+O` | Ouvrir un fichier `.sql` dans l'onglet courant (complétion du chemin par `Tab`, confirmation `o` / `n` si modifications non enregistrées) |
| `Ctrl+S` dans l'éditeur | Enregistrer le fichier courant (invite de chemin si aucun fichier n'est associé ; confirmation `o` / `n` avant écrasement) |
| `Alt+S` dans l'éditeur | Enregistrer sous un nouveau chemin (confirmation `o` / `n` avant écrasement) |
| `Ctrl+T` | Ouvrir un nouvel onglet de requête (sur la base du nœud sélectionné) |
| `Ctrl+W` | Fermer l'onglet courant (confirmation `COMMIT`/`ROLLBACK`/annuler si transaction ouverte, ou `o`/`n` si modifications non enregistrées ou requête en cours ; jamais le dernier) |
| `Ctrl+PageDown` / `Ctrl+PageUp` (ou `Alt+→` / `Alt+←`) | Onglet de requête suivant / précédent |
| `Alt+1` à `Alt+9` | Aller directement à l'onglet de requête n° 1 à 9 |
| Modale mot de passe / SSH | `Entrée` valider · `Tab`/`Espace` ou `Ctrl+S` enregistrer dans `~/.pgpass` (0600, PG uniquement) · `Ctrl+U` vider · `Échap` annuler |
| Modale clé d'hôte SSH | `o` / `Entrée` accepter l'empreinte SHA256 et enregistrer dans `~/.ssh/known_hosts` · `n` / `Échap` refuser |
| `Échap` | Annuler la requête en cours, fermer le curseur serveur ouvert (en conservant les lignes chargées), sinon quitter l'éditeur |
| `q` / `Ctrl+C` | Quitter (confirmation `COMMIT`/`ROLLBACK`/annuler si transaction ouverte, puis `o`/`n` si modifications non enregistrées) |

## Aide intégrée et visionneuse de cellule

- **Aide intégrée (`F1`)** : accessible partout hors fenêtre modale, elle ouvre un panneau plein écran regroupant **tous** les raccourcis clavier de l'application par contexte (**Global**, **Arbre**, **Éditeur SQL**, **Résultats**, **Tableau de bord**, **Onglets**, **Fichiers SQL**, **Modales et panneaux**), depuis une table statique unique (`src/help.rs`).
  - **Contextuelle** : à l'ouverture, le panneau se positionne directement sur la section correspondant au focus courant (arbre, éditeur, résultats ou tableau de bord) et la signale par un repère visuel.
  - **Recherche en direct (`/`)** : filtre par touche, action ou contexte (insensible à la casse et aux accents, recherche multi-termes) ; `Entrée` valide le filtre, `Ctrl+U` le vide, `Échap` annule le filtre en cours.
  - **Navigation** : `↑` / `↓` (ou `k` / `j`), `PageUp` / `PageDown`, `Home` / `End` pour défiler ; `Échap` ou `F1` pour fermer.
- **Visionneuse de cellule (`v` dans les résultats)** : ouvre en grand la cellule sous le curseur pour lire confortablement les textes longs, requêtes, documents XML ou charges utiles JSON/JSONB.
  - **Mise en forme automatique** : les objets et tableaux JSON/JSONB valides sont automatiquement indentés et colorés (`serde_json`), le XML détecté est affiché tel quel, les textes multi-lignes bénéficient du retour à la ligne automatique, et `NULL` est clairement signalé.
  - **Navigation et copie** : `↑` / `↓` (ou `k` / `j`), `PageUp` / `PageDown`, `Home` / `End` pour défiler ; `y` copie la valeur brute dans le presse-papier via OSC 52 (et `Y` copie la version JSON indentée lorsque la cellule est du JSON) ; `Échap` ferme la visionneuse.

## Coloration syntaxique et autocomplétion SQL

L'éditeur de requête propose une coloration syntaxique PostgreSQL en temps réel et une autocomplétion contextuelle inspirées du Query Tool de pgAdmin4 :

- **Coloration syntaxique** : mots-clés SQL/PostgreSQL, chaînes `'…'` (dont `E'…'`, `B'…'`, `X'…'`, `U&'…'`), identifiants quotés `"…"`, littéraux numériques, paramètres positionnels (`$1`, `$2`…), commentaires ligne (`--`) et bloc imbriqués (`/* … */`), ainsi que le dollar-quoting (`$$…$$` et `$tag$…$tag$`) sur plusieurs lignes. Curseur, sélection, défilement horizontal/vertical et onglets restent entièrement synchronisés.
- **Déclenchement de l'autocomplétion** :
  - `Ctrl+Espace` ou `Ctrl+N` (repli fiable sur les terminaux qui ne transmettent pas `Ctrl+Espace`) ouvrent la liste de suggestions sous le curseur à tout moment dans l'éditeur.
  - `Tab` ouvre également la liste lorsque le curseur suit immédiatement un mot partiel ou un point (`alias.`, `ventes.`), tout en conservant le changement de zone (`Éditeur → Résultats`) dès qu'il n'y a rien à compléter.
- **Suggestions contextuelles** :
  - Après `FROM`, `JOIN`, `UPDATE`, `INSERT INTO` : tables, vues, vues matérialisées et schémas de la base courante (les objets hors `search_path` sont automatiquement préfixés par leur schéma).
  - Après `alias.` ou `table.` (ou `schema.table.`) : colonnes de la table/vue correspondante avec leur type PostgreSQL, y compris pour les alias déclarés plus bas dans la même instruction.
  - Après `schema.` : tables, vues, vues matérialisées et fonctions du schéma.
  - Dans `SELECT`, `WHERE`, `ON`, `SET`, `GROUP BY`, `ORDER BY`, `HAVING`, `INSERT (…)` : colonnes des tables citées dans l'instruction, alias, fonctions (utilisateur + fonctions PostgreSQL usuelles) et mots-clés SQL.
- **Navigation et insertion** : `↑`/`↓` (ou `Ctrl+P`/`Ctrl+N`, `PageUp`/`PageDown`) pour choisir, frappe directe pour filtrer (insensible à la casse), `Entrée` ou `Tab` pour insérer (les identifiants réservés ou contenant des majuscules/caractères spéciaux sont automatiquement quotés via `quote_ident`), `Échap` pour fermer la liste sans quitter l'éditeur.
- **Catalogue en cache** : chargé en tâche de fond via `templates/complete/default/objects.sql` dès la connexion à la base et mis en cache par connexion `(serveur, base)`. Il est rafraîchi automatiquement à la reconnexion, après exécution d'un formulaire DDL, ou manuellement avec `F5` lorsque le focus est sur l'arbre.

## Onglets de requête

Comme les onglets « Query Tool » de pgAdmin4, `pgadmin4-tui` permet de travailler sur plusieurs requêtes et plusieurs bases en parallèle dans des onglets indépendants :

- **État isolé par onglet** : chaque onglet conserve son propre éditeur SQL, sa connexion cible `(serveur, base)`, son résultat, sa sélection de ligne, son défilement horizontal, son curseur de cellule et son état d'édition de table.
- **Barre d'onglets** : affichée au-dessus de l'éditeur, avec le numéro (`1`, `2`, …) et le titre de chaque onglet (nom de la base cible ou `Requête N`). Un onglet dont une requête est en cours porte l'indicateur **`⟳`**, et un onglet dont la dernière requête a échoué est signalé en rouge (**`✗`**).
- **Raccourcis globaux** (utilisables depuis l'arbre, l'éditeur ou les résultats) :
  - `Ctrl+T` : ouvre un nouvel onglet connecté à la base du nœud sélectionné dans l'arbre (ou hérite de la base de l'onglet actif).
  - `Ctrl+W` : ferme l'onglet courant. Si l'éditeur n'est pas vide (ou si une requête est en cours), une confirmation (`o` / `n`) est demandée. Le dernier onglet ouvert ne peut pas être fermé.
  - `Ctrl+PageDown` / `Ctrl+PageUp` (et `Alt+→` / `Alt+←`, plus fiables dans certains terminaux) : passe à l'onglet suivant / précédent.
  - `Alt+1` à `Alt+9` : accède directement à l'onglet correspondant.
- **Routage asynchrone** : une requête lancée dans un onglet dépose toujours son résultat (ou son erreur) dans son onglet d'origine, même si l'on change d'onglet pendant l'exécution.
- **Historique (`F3` → `Entrée`)** : recharge la requête choisie dans l'onglet courant sans modifier les autres onglets.

## Exécution partielle et résultats multiples

Comme le Query Tool de pgAdmin4, l'éditeur SQL prend en charge l'exécution ciblée d'une seule instruction, l'exécution de la sélection active et les scripts multi-instructions avec plusieurs jeux de résultats :

- **Découpage SQL PostgreSQL** (`src/script.rs`) : le script est découpé sur les `;` de premier niveau en respectant les chaînes `'…'` et `E'…'` (échappements `''` et `\`), les identifiants `"…"`, le dollar-quoting `$$…$$` / `$tag$…$tag$`, les commentaires ligne `--` et les commentaires bloc `/* … */` imbriqués. Les instructions vides ou purement commentées sont ignorées.
- **Exécution ciblée (`Ctrl+Entrée` / `Alt+Entrée`)** : sans sélection active, exécute uniquement l'instruction sous le curseur (`Alt+Entrée` sert de repli sur les terminaux qui ne distinguent pas `Ctrl+Entrée` d'`Entrée`).
- **Sélection active** : lorsqu'une portion de texte est sélectionnée dans l'éditeur, `F5`, `Ctrl+Entrée` et `EXPLAIN` (`F7` / `F8`) portent uniquement sur cette sélection. Sans sélection, `F7` / `F8` analysent l'instruction sous le curseur.
- **Résultats multiples et panneau Messages** : lorsqu'un script lancé par `F5` contient plusieurs instructions :
  - Chaque instruction renvoyant des lignes (y compris `SELECT` à 0 ligne ou `INSERT … RETURNING`) produit son propre jeu de résultats accessible via la barre **`Résultat 1/3`** au-dessus de la grille.
  - Les touches **`[` / `]`** (dans la zone Résultats) et **`Alt+PageUp` / `Alt+PageDown`** (ou **`Alt+[` / `Alt+]`**, depuis l'éditeur ou les résultats ; `Alt+←`/`Alt+→` restant réservé aux onglets) permettent de passer d'un résultat à l'autre et d'atteindre le panneau Messages.
  - La touche **`m`** (dans les résultats) bascule directement entre la grille active et le panneau **Messages**, qui regroupe dans l'ordre chronologique les comptes rendus de chaque instruction (`CREATE TABLE`, `INSERT 0 3`, `UPDATE 2`, `SELECT 5`…), les messages asynchrones `NOTICE` / `INFO` / `WARNING` et les éventuelles erreurs. Chaque jeu de résultats et le panneau Messages profitent du tri (`o`), du filtre (`f`), de la visionneuse (`v`), de la copie (`y`/`Y`) et de l'export (`x`).
- **Arrêt sur erreur et positionnement du curseur** : une erreur arrête immédiatement le script, conserve les résultats déjà produits avant l'échec, indique dans la barre d'état et dans Messages le numéro de l'instruction fautive et sa ligne exacte dans l'éditeur (en exploitant la position de caractère renvoyée par PostgreSQL), et place automatiquement le curseur de l'éditeur dessus.
- **Transactions et historique** : l'exécution d'un script respecte intégralement le mode transaction manuelle (`Ctrl+K`, `BEGIN` implicite unique en tête de script, `F9` / `F10`) et n'enregistre qu'**une seule entrée** dans l'historique (`F3`) par exécution.

## Mode transaction manuelle

Comme le bouton « Auto commit » désactivable du Query Tool de pgAdmin4, chaque onglet de requête peut basculer indépendamment entre le mode **auto-commit** (par défaut) et le mode **transaction manuelle** :

- **Basculer le mode (`Ctrl+K`)** : active ou désactive le mode transaction manuelle sur l'onglet courant. Le titre de l'éditeur affiche en permanence **`auto-commit`** ou **`TRANSACTION`** (en jaune gras). Si une transaction est déjà ouverte lors d'un retour en auto-commit, une fenêtre modale propose `COMMIT`, `ROLLBACK` ou annuler.
- **Ouverture implicite (`BEGIN`) et états affichés** : en mode manuel, la première requête exécutée via `F5` ouvre automatiquement une transaction (`BEGIN`) sur la connexion dédiée de l'onglet (sauf si le script commence déjà par `BEGIN`, `START TRANSACTION`, `COMMIT` ou `ROLLBACK`).
  - **`tx ouverte`** (badge jaune dans le titre de l'éditeur, marqueur `TX` dans la barre d'onglets) : transaction active en attente de validation ou d'annulation.
  - **`tx en erreur (F10 : ROLLBACK)`** (badge rouge vif et bordure d'éditeur rouge, marqueur `✗` dans la barre d'onglets) : après une erreur SQL, PostgreSQL place la transaction en état avorté (`25P02`) et refuse toute nouvelle instruction jusqu'à un `ROLLBACK` (ou `ROLLBACK TO SAVEPOINT`).
- **Valider ou annuler (`F9` / `F10`)** :
  - **`F9`** exécute `COMMIT` sur la connexion de l'onglet courant (refusé avec un message explicite si la transaction est en erreur, afin d'éviter un rollback silencieux trompeur).
  - **`F10`** exécute `ROLLBACK` sur la connexion de l'onglet courant (fonctionne sur une transaction ouverte ou en erreur).
- **Isolation stricte par onglet** : chaque onglet dispose de sa **propre connexion PostgreSQL** (`TabId`), distincte de celle des autres onglets (même sur une même base) et distincte de la connexion utilitaire partagée. Une transaction ouverte dans l'onglet 1 n'est donc ni visible ni perturbée par l'onglet 2.
- **Protection des opérations annexes** : la navigation dans l'arbre, les propriétés (`p`), les statistiques (`S`), les droits (`g`), l'assistant `GRANT`/`REVOKE` (`G`, qui utilise son propre `BEGIN`/`COMMIT`), les formulaires DDL (`n`/`F2`/`Suppr`), la recherche (`/`), le tableau de bord (`d`), l'aperçu/édition/insertion/suppression dans la grille (`Entrée`/`e`/`a`/`i`/`D`), le catalogue d'autocomplétion et `EXPLAIN` / `EXPLAIN ANALYZE` (`F7`/`F8`, qui exécute `BEGIN`/`ROLLBACK`) passent tous par la connexion utilitaire partagée et ne peuvent donc jamais casser ni annuler la transaction de l'utilisateur. (En contrepartie, `EXPLAIN` et l'édition de grille ne voient pas les modifications non validées d'une transaction manuelle en cours.)
- **Suivi de l'état de transaction** : `tokio-postgres` 0.7 n'exposant pas l'octet `ReadyForQuery` (`'I'`/`'T'`/`'E'`) et `pg_current_xact_id_if_assigned()` renvoyant `NULL` pour une transaction en lecture seule (`BEGIN; SELECT 1;`), l'état est suivi par une **machine d'états côté client** (analyse lexicale des commandes `BEGIN`, `COMMIT`, `ROLLBACK`, `ROLLBACK TO SAVEPOINT`, `ABORT`, `END`, `PREPARE TRANSACTION` et des codes `SQLSTATE`) **complétée par une lecture non intrusive de `pg_stat_activity.state`** pour le `backend_pid` de l'onglet via la connexion utilitaire (`idle`, `idle in transaction`, `idle in transaction (aborted)`).
- **Confirmations à la fermeture et à la sortie** : fermer un onglet (`Ctrl+W`) ou quitter l'application (`q` / `Ctrl+C`) alors qu'au moins une transaction est ouverte affiche une modale proposant **`c` / `F9` (COMMIT)**, **`r` / `F10` (ROLLBACK)** ou **`Échap` / `a` (annuler)** (un second `Ctrl+C` force la sortie immédiate).

## Fichiers SQL dans l'éditeur

Comme les actions « Open file » et « Save file » du Query Tool de pgAdmin4, l'éditeur permet d'ouvrir et d'enregistrer directement des scripts `.sql` sur disque :

- **Ouvrir (`Ctrl+O`)** : ouvre une invite de chemin (pré-remplie avec le répertoire courant, expansion de `~` prise en charge) pour charger un fichier SQL dans l'onglet courant. Si l'onglet contient déjà des modifications non enregistrées, une confirmation (`o` / `n`) est demandée avant d'ouvrir l'invite. Les fins de ligne `CRLF` et un éventuel BOM UTF-8 sont normalisés au chargement.
- **Complétion du chemin (`Tab` / `Maj+Tab`)** : complète automatiquement le préfixe commun le plus long ou la correspondance unique (avec `/` final pour les dossiers). Si plusieurs choix correspondent, ils s'affichent sous le champ de saisie (dossiers d'abord, puis fichiers `.sql`, puis autres fichiers) et `Tab` / `Maj+Tab` (ou `↑` / `↓`) permettent de les parcourir.
- **Enregistrer (`Ctrl+S` dans l'éditeur)** : enregistre directement le contenu de l'onglet dans le fichier qui lui est associé. Si l'onglet n'est encore lié à aucun fichier, ouvre l'invite de chemin. `Ctrl+S` n'est intercepté que lorsque le focus est dans l'éditeur et qu'aucune modale n'est ouverte (les modales formulaires, insertion, `GRANT`, mot de passe et sauvegarde conservent leur propre `Ctrl+S`).
- **Enregistrer sous (`Alt+S` dans l'éditeur)** : ouvre toujours l'invite de chemin (pré-remplie avec le chemin actuel de l'onglet ou le répertoire courant). `Alt+S` est utilisé à la place de `Ctrl+Maj+S`, mal transmis par de nombreux terminaux.
- **Protection contre l'écrasement** : lors d'un enregistrement via l'invite de chemin, si le fichier cible existe déjà, une confirmation explicite (`o` / `n`) est demandée avant toute écriture.
- **Suivi des modifications (`*`)** : dès qu'un onglet est associé à un fichier, la barre d'onglets (et le titre de l'éditeur) affichent le nom du fichier suivi de `*` tant que le tampon diffère du dernier contenu chargé ou enregistré. Fermer un onglet modifié (`Ctrl+W`) ou quitter l'application (`q` / `Ctrl+C`) alors qu'au moins un onglet est modifié demande une confirmation (`o` / `n`). Un second `Ctrl+C` sur la boîte de confirmation force la sortie.

## Édition des données

Comme dans la grille de données de pgAdmin4, les cellules d'une table peuvent être modifiées directement depuis la zone **Résultats** :

- L'édition n'est activée que pour l'aperçu d'une **table** (`Entrée` sur une table dans l'arbre) possédant une **clé primaire** (simple ou composite). Le titre de la zone résultats affiche alors `· modifiable`.
- Pour tout autre résultat (requête libre exécutée via `F5`, vue, propriétés, tableau de bord ou table sans clé primaire), la barre d'état indique pourquoi l'édition est indisponible.
- `←` / `→` (ou `h` / `l`) déplacent le curseur de cellule et font défiler les colonnes horizontalement.
- `e` ouvre la zone de saisie sur la cellule courante : `Entrée` exécute un `UPDATE` paramétré en tâche de fond et rafraîchit la ligne, `Ctrl+N` passe la valeur à `NULL` (`Retour arrière` permet de repasser à une chaîne vide), `Échap` annule.
- `D` (majuscule) demande confirmation (`o` / `n`) puis exécute un `DELETE` paramétré en tâche de fond.
- Aucune valeur n'est concaténée dans le SQL : tous les paramètres sont transmis en mode paramétré et les identifiants sont quotés (`quote_ident` / `qtIdent`).

### Modifications en lot (`L`)

- `L` active le mode lot : `e` et `D` ne partent plus en base tout de suite.
- Cellule modifiée : fond jaune. Ligne supprimée : rouge barré. Le titre affiche « ✎ MODE LOT : n en attente ».
- `Ctrl+S` enregistre tout en **une transaction** (un `UPDATE` par ligne, puis les `DELETE`).
- Erreur ou ligne introuvable : `ROLLBACK`, les modifications restent en attente.
- `u` annule la dernière modification, `U` abandonne tout, `L` quitte le mode (refusé s'il reste des modifications).

### Coller des lignes

- Coller du texte dans la grille (collage du terminal, ex. `Ctrl+Maj+V`) sur l'aperçu d'une table.
- Format TSV : tabulations entre champs, champ vide ou `\N` = `NULL`.
- Si la 1re ligne contient des noms de colonnes, elle sert d'en-tête (association par nom). Sinon : ordre des colonnes.
- Une fenêtre montre l'aperçu. `Espace` exclut une colonne (valeur par défaut, utile pour `serial`). `Entrée` insère.
- Insertion multiple (`INSERT … VALUES (…), (…)` par blocs de 500) dans une transaction : tout ou rien.

## Insertion de lignes

Depuis la zone **Résultats**, sur l'aperçu d'une table modifiable (avec clé primaire simple ou composite, même si la table est vide), appuyer sur `a` ou `i` ouvre un formulaire d'insertion :

- **Colonnes affichées** : toutes les colonnes de la table avec leur nom, leur type PostgreSQL, un astérisque `*` sur les colonnes `NOT NULL` sans valeur par défaut, et l'expression `DEFAULT` en indication.
- **Colonnes non saisissables** : les colonnes `GENERATED ALWAYS AS IDENTITY` et les colonnes générées (`STORED` / `VIRTUAL`) sont affichées grisées, sautées à la navigation et omises de l'`INSERT`. Les colonnes `GENERATED BY DEFAULT AS IDENTITY` et `SERIAL` restent saisissables (les laisser vides déclenche la valeur automatique).
- **Navigation et saisie** : `↑` / `↓` ou `Tab` / `Maj+Tab` pour changer de champ (avec défilement si la table comporte de nombreuses colonnes). Un champ laissé vide vaut `DEFAULT` (colonne omise de l'`INSERT`, ou `DEFAULT VALUES` si toutes les colonnes sont omises). `Ctrl+N` force un `NULL` explicite (y compris pour écraser un `DEFAULT` ; `Retour arrière` revient à `DEFAULT`).
- **Validation** : `Entrée` passe au champ suivant puis valide sur le dernier champ saisissable ; `Ctrl+S` valide depuis n'importe quel champ ; `Échap` annule.
- **Exécution** : la requête `INSERT INTO schema.table (cols) VALUES ($1, …) RETURNING …` est exécutée en mode paramétré en tâche de fond (identifiants quotés), puis la ligne retournée par PostgreSQL (avec ses valeurs générées et par défaut) est ajoutée à la fin de la grille et sélectionnée automatiquement.

## Export et presse-papier

Depuis la zone **Résultats**, il est possible d'exporter tout le résultat courant (aperçu de table, requête libre, propriétés, tableau de bord…) ou de copier rapidement une valeur :

- **Export complet (`x`)** : ouvre une invite proposant par défaut `~/pgadmin4-tui-export-AAAAMMJJ-HHMMSS.csv` (heure locale, expansion de `~` prise en charge). Le format est déduit automatiquement de l'extension du fichier :
  - `.csv` : RFC 4180 (séparateur virgule `,`, fins de ligne `CRLF`, ligne d'en-tête, guillemets doubles si nécessaire, `NULL` = champ vide).
  - `.tsv` : valeurs séparées par des tabulations, ligne d'en-tête, échappement de `\`, `\t`, `\r`, `\n`, `NULL` = champ vide.
  - `.json` : tableau d'objets JSON préservant l'ordre des colonnes, `NULL` = `null`.
  - `.md` : tableau Markdown (GFM) avec échappement de `|` et des retours à la ligne (`<br>`), `NULL` = cellule vide.
- **Protection contre l'écrasement** : si le fichier cible existe déjà, une confirmation explicite (`o` / `n`) est demandée avant toute écriture. La barre d'état confirme ensuite le nombre de lignes exportées et le chemin.
- **Copie de la grille (`C`)** : copie les lignes visibles (après tri et filtre) avec les en-têtes, au format TSV.
- **Géométries PostGIS** : la visionneuse de cellule décode l'EWKB (WKT, SRID, emprise) ; `y` copie l'EWKB, `Y` le WKT.
- **Copie presse-papier (`y` / `Y`)** : `y` copie la cellule sous le curseur (`NULL` → chaîne vide) et `Y` copie toute la ligne courante au format TSV. La copie utilise la séquence **OSC 52** (fonctionne directement en SSH sans dépendance externe) et tente en complément `wl-copy` (Wayland) ou `xclip` (X11) s'ils sont disponibles.

## Import de données (CSV / TSV / texte)

Inspiré de l'outil « Import/Export data » de pgAdmin4 (côté import), appuyer sur `I` (majuscule) sur une **table** dans l'arbre ouvre une fenêtre modale dédiée à l'importation en streaming via `COPY … FROM STDIN` :

- **Chemin du fichier** : pré-rempli avec le dossier courant ; accepte les chemins relatifs, absolus et `~`, la complétion par `Tab` (priorisant les dossiers puis `.csv` / `.tsv` / `.txt`), `Ctrl+U` pour vider, et le raccourci `//` (ou `/~/`) pour repartir de la racine à la manière d'Emacs.
- **Options** :
  - **Format** : `CSV` (`FORMAT csv`), `TSV` (`FORMAT text`, séparateur `\t`) ou `Texte` (`FORMAT text`, `NULL` `\N` par défaut) ; détection automatique selon l'extension tant que l'utilisateur n'a pas fixé le format.
  - **En-tête** : oui / non (`HEADER true` / `false`).
  - **Séparateur** : un caractère ASCII ou `\t` pour tabulation (`Ctrl+T` parcourt `,`, `;`, `\t`, `|`).
  - **Guillemet** et **Échappement** (en mode CSV) : `"` par défaut (désactivés en mode TSV / texte).
  - **Chaîne NULL** : vide par défaut en CSV/TSV, `\N` en format texte.
  - **Encodage** : `UTF8` par défaut (`Ctrl+T` ou `Alt+←`/`Alt+→` parcourt `UTF8`, `LATIN1`, `LATIN9`, `WIN1252`, `WIN1250`, `ISO_8859_15`, `SQL_ASCII`).
- **Colonnes cibles** : liste cochable dans l'ordre de la table (toutes les colonnes importables cochées par défaut ; `Espace` / `Entrée` pour cocher ou décocher, `a` ou `Ctrl+A` pour tout inverser). Les éventuelles colonnes générées sont décochées par défaut.
- **Aperçus en direct** :
  - **5 premières lignes** du fichier découpées selon les options courantes (sans charger le fichier entier : lecture limitée aux 64 premiers Ko), avec mise en évidence des `NULL`, des retours à la ligne dans un champ (`⏎`) et alerte si le nombre de colonnes diffère de la cible.
  - **Commande `COPY`** générée en direct (identifiants protégés par `quote_ident`, littéraux SQL échappés), défilable avec `PageUp` / `PageDown`.
- **Exécution transactionnelle en streaming (`Ctrl+S`)** : le fichier est lu et envoyé par blocs de 64 Ko via `tokio-postgres` (`copy_in`) à l'intérieur d'une transaction (`BEGIN` / `COMMIT`). En cas d'erreur PostgreSQL (contrainte, syntaxe, encodage…), un `ROLLBACK` garantit qu'aucune ligne n'est importée et le message complet — y compris la ligne `CONTEXT` (numéro de ligne et colonne) — reste affiché dans la modale pour ajuster les options.
- **Progression et annulation** : la barre d'état affiche en temps réel les octets lus par rapport à la taille totale (`Import dans schema.table · … / … (N %)`). Appuyer sur `Échap` annule l'import et déclenche un `ROLLBACK`. En fin d'import réussi, la barre d'état confirme `N lignes importées dans schema.table`.

## Tri et filtre de la grille

Comme les options « Sort/Filter » du Data Grid de pgAdmin4, la zone **Résultats** permet de trier et filtrer côté client les lignes déjà chargées (indépendamment pour chaque onglet de requête) :

- **Tri par colonne (`o`)** : trie la grille selon la colonne sous le curseur en alternant **croissant (`▲`) → décroissant (`▼`) → ordre d'origine**.
  - Si toutes les valeurs non `NULL` de la colonne sont des nombres (entiers ou décimaux), le tri est **numérique** ; sinon il s'effectue en mode **texte** (insensible à la casse).
  - Les valeurs `NULL` sont toujours placées **en dernier** (en tri croissant comme décroissant) et l'ordre relatif des valeurs égales est conservé.
  - L'en-tête de la colonne triée affiche l'indicateur `▲` ou `▼`.
- **Filtre texte (`f` et `F`)** : `f` ouvre une invite de filtre avec aperçu en direct (`Entrée` applique, `Ctrl+U` vide, `Échap` annule et restaure le filtre précédent) ; `F` (majuscule) efface immédiatement le filtre actif.
  - `texte` : sous-chaîne insensible à la casse sur toutes les colonnes.
  - `col:texte` : sous-chaîne insensible à la casse sur la colonne `col` (ou `"Ma Col":texte` si le nom contient des espaces).
  - `col=valeur` : égalité exacte sur la colonne `col`.
  - `col:null` : lignes dont la colonne `col` vaut `NULL`.
  - Lorsqu'un filtre est actif, le titre de la zone **Résultats** affiche le compteur `visible/total lignes` (ex. `12/340 lignes`) et un aperçu du filtre.
- **Cohérence avec l'édition et l'export** : une correspondance `indice visible → indice d'origine` garantit que l'édition (`e`), la suppression (`D`), l'insertion (`a`/`i`), la copie (`y`/`Y`) et les actions de session du tableau de bord visent toujours la bonne ligne. L'export (`x`) exporte uniquement les **lignes visibles** dans leur ordre filtré/trié et le précise dans la barre d'état.

## Chargement progressif des résultats (curseur serveur)

Comme le mode « on demand rows » de pgAdmin4, les requêtes de lecture ne sont plus plafonnées à 10 000 lignes :

- **Requêtes éligibles** : toute instruction unique `SELECT`, `WITH` (sans CTE modificatrice `INSERT`/`UPDATE`/`DELETE`/`MERGE`), `VALUES` ou `TABLE` (hors `SELECT INTO` et clauses `FOR UPDATE`/`FOR SHARE`) exécutée en mode **auto-commit**. Les autres requêtes (DDL, DML, `EXPLAIN`, scripts à plusieurs instructions, mode transaction manuelle `Ctrl+K`) conservent le chemin standard. Si PostgreSQL rejette la transaction en lecture seule (`25006` ou `0A000`, ex. fonction volatile), le client bascule automatiquement sur l'exécution standard.
- **Fonctionnement par curseur** : la requête est exécutée dans une transaction en lecture seule via un curseur serveur `NO SCROLL` (`BEGIN TRANSACTION READ ONLY; DECLARE pgtui_cur NO SCROLL CURSOR FOR …; FETCH 1000`). Les **1 000 premières lignes** s'affichent immédiatement.
- **Chargement automatique et complet** :
  - Le titre de la grille indique `1 000 lignes chargées · d'autres disponibles`, puis le total exact (`25 000 lignes`) dès que tout est lu.
  - Dès que la sélection approche de la fin de la grille (moins de 50 lignes restantes, avec `↓`, `PageDown` ou `End`), le lot suivant de 1 000 lignes est chargé automatiquement en tâche de fond.
  - **`Ctrl+End`** charge toutes les lignes restantes d'un coup jusqu'à la limite de sécurité configurable dans `config.toml` (à la racine du fichier, **200 000 par défaut**) :
    ```toml
    max_rows = 200000
    ```
- **Cycle de vie propre** : le curseur est fermé (`CLOSE pgtui_cur; COMMIT`, ou `ROLLBACK` en cas d'erreur/annulation) automatiquement dès que toutes les lignes sont lues, à l'atteinte de `max_rows`, lorsqu'une nouvelle requête est lancée dans l'onglet, au passage en transaction manuelle (`Ctrl+K`), à la fermeture de l'onglet (`Ctrl+W`) ou sur `Échap` (qui conserve les lignes déjà chargées).
- **Tri, filtre et export sur résultat partiel** : lorsque d'autres lignes sont encore disponibles, appuyer sur `o` (tri), `f` (filtre) ou `x` (export) ouvre une boîte d'avertissement proposant de **tout charger d'abord** (`t` / `Entrée`), de **continuer sur les lignes chargées uniquement** (`c`, avec rappel dans la barre d'état) ou d'**annuler** (`Échap`).

## Historique des requêtes

Chaque requête exécutée depuis l'éditeur avec `F5` est enregistrée avec son texte SQL,
le serveur, la base, l'horodatage (stocké en UTC, affiché à l'heure locale), la durée
d'exécution et le nombre de lignes (ou le message d'erreur). Les requêtes internes
(aperçu de table, propriétés, colonnes, navigation dans l'arbre, tableau de bord) ne sont
pas enregistrées.

- **Persistance** : fichier JSON Lines (`history.jsonl`) dans le dossier de données utilisateur
  (`$XDG_DATA_HOME/pgadmin4-tui/history.jsonl`, soit `~/.local/share/pgadmin4-tui/history.jsonl`
  par défaut sous Linux), limité aux 1 000 dernières entrées. Les horodatages restent enregistrés
  en UTC au format ISO 8601 (`AAAA-MM-JJTHH:MM:SSZ`) pour préserver la compatibilité avec les
  fichiers existants.
- **Heure locale** : le panneau convertit chaque date à l'heure locale de l'utilisateur (fuseau
  système ou variable d'environnement `TZ`, en tenant compte des changements d'heure été/hiver).
  L'en-tête de colonne indique le fuseau courant (ex. `Date (CET)`, `Date (CEST)` ou décalage
  `Date (+01:00)`), et le titre de l'aperçu précise la date locale et le fuseau de la requête
  sélectionnée.
- **Panneau (`F3`)** : accessible depuis n'importe quelle zone ; affiche les entrées de la plus
  récente à la plus ancienne (colonnes : date locale, serveur/base, durée, statut, début de la
  requête) avec un aperçu complet de la requête sélectionnée.
- **Touches dans le panneau** :
  - `↑` / `↓` (ou `k` / `j`), `PageUp` / `PageDown`, `Home` / `End` : naviguer
  - `/` : filtrer par texte (SQL, serveur, base ou erreur) ; `Entrée` valide le filtre, `Échap` l'annule
  - `Entrée` : recharger la requête dans l'éditeur
  - `Échap` ou `F3` : fermer le panneau

## Plan d'exécution (EXPLAIN)

Comme la fonction « Explain » de pgAdmin4 (avec mise en évidence inspirée d'explain.depesz.com), le plan d'exécution de la requête présente dans l'éditeur s'ouvre dans un panneau arborescent dédié :

- **`F7`** : exécute `EXPLAIN (FORMAT JSON)` sans exécuter la requête (coûts estimés, lignes estimées et largeur de ligne).
- **`F8`** ou **`Maj+F7`** : exécute `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` pour mesurer les temps réels, les lignes réelles, les boucles et l'utilisation des tampons (`BUFFERS`). `F8` est proposé en plus de `Maj+F7` car certains émulateurs de terminal ne transmettent pas `Maj+F7` de façon fiable.
- **Protection des données (`BEGIN … ROLLBACK`)** : `EXPLAIN ANALYZE` exécutant réellement la requête, il est **toujours** enveloppé dans une transaction `BEGIN … ROLLBACK` (y compris en cas d'erreur), même pour un `SELECT` (qui peut appeler une fonction modifiant des données). Indicateur `ROLLBACK (données inchangées)` dans le panneau.
- **Affichage et mise en évidence** :
  - Une ligne par nœud avec indentation graphique, type de nœud (`Seq Scan`, `Index Scan sur …`, `Hash Join`, `Parallel Seq Scan`…), relation/index, coût estimé, lignes estimées vs réelles, facteur d'erreur d'estimation, temps exclusif (% du temps total), temps inclusif et boucles (avec prise en compte du parallélisme `Gather` / `Gather Merge`).
  - Mise en évidence en couleur des nœuds les plus coûteux en **temps exclusif** (jaune ≥ 10 %, rouge clair ≥ 25 %, rouge gras ≥ 50 %) et des **grosses erreurs d'estimation** (facteur > 10 en jaune, > 100 en rouge gras).
  - En bas du panneau : temps de planification et d'exécution totaux (et triggers éventuels), plus un aperçu des conditions (`Filter`, `Index Cond`, `Hash Cond`, `Sort Key`…) et tampons du nœud sélectionné.
- **Touches dans le panneau** :
  - `↑` / `↓` (ou `k` / `j`), `PageUp` / `PageDown`, `Home` / `End` : naviguer dans l'arbre
  - `Entrée` : ouvrir le détail du nœud sélectionné (métriques calculées et toutes ses propriétés JSON, défilables avec `↑`/`↓`/`PageUp`/`PageDown`)
  - `Échap` : fermer le détail, puis fermer le panneau

## Recherche dans l'arbre

Depuis la zone **Navigateur**, appuyer sur `/` ouvre une invite de recherche en bas de l'écran pour trouver rapidement des objets dans la base du nœud sélectionné (inspiré de l'outil *Search Objects* de pgAdmin4) :

- **Objets recherchés** : tables, vues, vues matérialisées, fonctions (avec signature pour distinguer les surcharges), séquences, colonnes (de tables, vues et vues matérialisées), index et triggers, hors schémas système (`pg_*`, `information_schema`).
- **Recherche à la saisie** : insensible à la casse, exécutée en tâche de fond via le template `templates/search/default/objects.sql` (avec échappement des jokers `_` et `%`, limitée aux 500 premiers résultats). Si le nœud sélectionné n'appartient pas à une base (ex. nœud serveur), la barre d'état invite à sélectionner d'abord une base.
- **Affichage et navigation** : les résultats sont listés avec leur type, schéma, nom et chemin complet dans l'arbre ; `↑` / `↓` (et `PageUp` / `PageDown`) permettent de choisir, `←` / `→` / `Ctrl+U` éditent la saisie, `Échap` ferme.
- **Saut dans l'arbre (`Entrée`)** : déplie automatiquement l'arbre jusqu'à l'objet sélectionné (en chargeant les nœuds intermédiaires manquants si besoin) et place le curseur dessus.
- **Résultat suivant / précédent (`n` / `N`)** : dans l'arbre après une recherche, `n` passe au résultat suivant et `N` au précédent (en bouclant), en dépliant l'arbre à la demande.

## Rôles et droits

Comme les nœuds « Login/Group Roles » et l'onglet « Sécurité » de pgAdmin4 :

- **Dossier « Rôles » dans l'arbre** : sous chaque serveur, un dossier **Rôles** apparaît après les bases et liste les rôles de `pg_roles` (en masquant par défaut les rôles système `pg_*`). Les rôles autorisés à se connecter (`LOGIN`) et les rôles de groupe (`NOLOGIN`) utilisent des icônes distinctes (`👤` / `👥`).
- **Propriétés d'un rôle (`p`)** : affiche dans la zone **Résultats** les attributs du rôle (`LOGIN`, `SUPERUSER`, `INHERIT`, `CREATEDB`, `CREATEROLE`, `REPLICATION`, `BYPASSRLS`), sa limite de connexions, sa date d'expiration, ses appartenances (**Membre de** / **Membres**, avec options `ADMIN`, `NOINHERIT`, `NOSET`), ses paramètres `ALTER ROLE … SET` (globaux et par base) et son commentaire.
- **DDL complet d'un rôle (`s`)** : génère dans l'éditeur le script SQL rejouable du rôle (`CREATE ROLE … WITH …`, `GRANT` des rôles d'appartenance avec options PG 16+, `ALTER ROLE … [IN DATABASE …] SET …`, `COMMENT ON ROLE`), à partir des templates versionnés de `templates/roles/` (`default`, `9.5_plus`, `16_plus`).
- **Droits sur les objets (`g`)** : sur une table, vue, vue matérialisée, séquence, fonction, schéma ou base, décode les ACL via `aclexplode` (et `acldefault` si l'ACL catalogue est `NULL`, avec mention « droits par défaut ») et affiche un tableau clair : **Bénéficiaire** (`PUBLIC` ou nom de rôle), **Privilèges** en clair (`SELECT`, `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE`, `REFERENCES`, `TRIGGER`, `MAINTAIN`, `USAGE`, `CREATE`, `CONNECT`, `TEMPORARY`, `EXECUTE`…), **GRANT OPTION** (`oui` / `non`) et **Accordé par** (plus la colonne **Colonne** lorsque des droits au niveau colonne existent sur une table ou une vue).

## Assistant GRANT / REVOKE

Inspiré de l'onglet « Security » et du « Grant Wizard » de pgAdmin4, appuyer sur `G` (majuscule) dans l'arbre sur une **table**, **vue**, **vue matérialisée**, **séquence**, **fonction/procédure**, **schéma** ou **base** ouvre un formulaire modal de gestion des droits :

- **Mode `GRANT` ou `REVOKE`** : bascule entre l'attribution et la révocation de privilèges. En mode `REVOKE`, les privilèges actuellement détenus au niveau de l'objet par le bénéficiaire choisi (lus via `aclexplode`) sont **automatiquement pré-cochés**.
- **Bénéficiaire filtrable** : liste défilable contenant `PUBLIC` ainsi que tous les rôles existants du serveur (avec icône `👤` / `👥` et aperçu des droits actuels sur l'objet), filtrable à la saisie.
- **Privilèges applicables au type d'objet** :
  - table, vue, vue matérialisée : `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE`, `REFERENCES`, `TRIGGER` (plus `MAINTAIN` à partir de PostgreSQL 17) ;
  - séquence : `USAGE`, `SELECT`, `UPDATE` ;
  - fonction / procédure : `EXECUTE` (avec résolution de la signature complète dans `pg_proc`) ;
  - schéma : `USAGE`, `CREATE` ;
  - base de données : `CONNECT`, `CREATE`, `TEMPORARY`.
- **Options** :
  - `WITH GRANT OPTION` en mode `GRANT` (ou `GRANT OPTION FOR` en mode `REVOKE`, désactivé pour `PUBLIC`) ;
  - `CASCADE` en mode `REVOKE` pour révoquer également les droits dépendants transmis.
- **Portée étendue sur un schéma** : permet de cibler le schéma lui-même (`ON SCHEMA`), tous les objets existants du schéma (`ON ALL TABLES / SEQUENCES / FUNCTIONS IN SCHEMA`), ou les droits par défaut des futurs objets (`ALTER DEFAULT PRIVILEGES [FOR ROLE …] IN SCHEMA …`).
- **Aperçu SQL et exécution transactionnelle** : le SQL généré (identifiants protégés par `quote_ident`, `PUBLIC` non quoté, signature complète pour les fonctions/procédures) s'actualise en direct. `Ctrl+S` exécute l'instruction dans une transaction (`BEGIN` / `COMMIT`, avec `ROLLBACK` en cas d'erreur), puis rafraîchit et affiche immédiatement les droits de l'objet dans la zone **Résultats** (comme `g`).
- **Raccourcis dans la modale** :
  - `Tab` / `Maj+Tab` : changer de section (Mode, Portée / Créateur sur schéma, Bénéficiaire, Privilèges, Grant Option, CASCADE)
  - `↑` / `↓` / `←` / `→` : choisir dans les listes, la portée ou la grille de privilèges
  - `Espace` / `Entrée` : cocher / décocher une case ou basculer une option
  - `Ctrl+A` (ou `a` dans les privilèges) : tout cocher / tout décocher
  - `PageUp` / `PageDown` : faire défiler l'aperçu SQL
  - `Ctrl+S` : exécuter dans une transaction · `Échap` : fermer (ou annuler l'exécution en cours)

## Statistiques d'objets

Comme l'onglet « Statistics » de pgAdmin4, appuyer sur `S` (majuscule) dans l'arbre affiche dans la grille **Résultats** les statistiques collectées par PostgreSQL :

- **Objets individuels (tableau transposé « Statistique / Valeur »)** :
  - **Serveur** : checkpoints (planifiés et demandés, temps d'écriture/sync), tampons écrits (`pg_stat_bgwriter` ; `pg_stat_checkpointer` à partir de PostgreSQL 17).
  - **Base** : taille lisible (`pg_size_pretty`), connexions actives, commits / rollbacks, ratio de cache, blocs lus / touchés, tuples retournés / récupérés / insérés / mis à jour / supprimés, deadlocks, fichiers temporaires (nombre et taille), temps d'E/S, et métriques de sessions à partir de PostgreSQL 14.
  - **Table et vue matérialisée** : tailles (totale, table, index, TOAST via `pg_size_pretty`), lignes estimées, parcours séquentiels / d'index (et horodatages dès PostgreSQL 16), tuples insérés / mis à jour / supprimés / HOT (et nouvelle page dès PG 16), tuples vivants / morts / modifiés depuis `ANALYZE` / insérés depuis `VACUUM` (PG 13+), dates et compteurs `VACUUM` / `AUTOVACUUM` / `ANALYZE` / `AUTOANALYZE`, ainsi que les blocs lus / touchés (`pg_statio` pour table, index et TOAST) et ratio de cache.
  - **Index** (et **contrainte** adossée à un index : clé primaire, unique, exclusion) : taille, parcours d'index (`idx_scan` et `last_idx_scan` dès PG 16), tuples lus / récupérés, blocs lus / touchés et ratio de cache.
  - **Fonction** : état de `track_functions`, nombre d'appels, temps total, temps propre et temps moyen par appel (un message dans la barre d'état signale si `track_functions = none`).
  - **Séquence** : taille, blocs lus / touchés (`pg_statio_all_sequences`) et ratio de cache.
  - **Colonne** : statistiques du planificateur (`pg_stats` : fraction `NULL`, largeur moyenne, valeurs distinctes, valeurs/fréquences fréquentes, corrélation, histogrammes d'intervalles dès PG 17).
- **Schéma et dossiers de l'arbre (une ligne par objet)** :
  - **Schéma**, **Tables**, **Vues matérialisées**, **Index**, **Séquences** et **Contraintes** : tableau récapitulatif (nom, taille, lignes estimées, tuples vivants/morts, scans, derniers vacuum/analyze…) **trié par taille décroissante**.
  - **Fonctions** (triées par temps total) et **Colonnes** (triées par position).
- Les requêtes SQL versionnées se trouvent dans `templates/stats/<objet>/<version>/stats.sql` (`default`, `10_plus`, `11_plus`, `13_plus`, `14_plus`, `16_plus`, `17_plus`), adaptées des templates `stats.sql` de pgAdmin4. Les valeurs `NULL` restent affichées (en gris italique) pour distinguer les compteurs non encore renseignés.

## Dépendances et dépendants

Inspiré des onglets « Dependencies » et « Dependents » de pgAdmin4, appuyer sur `D` (majuscule) sur un objet de l'arbre (**table**, **vue**, **vue matérialisée**, **fonction/procédure**, **séquence**, **index**, **contrainte**, **trigger**, **schéma**, **colonne**, **base** ou **rôle**) affiche dans la grille **Résultats** deux sections distinctes :

- **« Dépend de »** : objets dont l'objet sélectionné dépend (schéma, tables/colonnes référencées par une vue via `pg_rewrite`, fonction trigger, séquence ou fonction d'un `DEFAULT` via `pg_attrdef`, rôle propriétaire ou ACL via `pg_shdepend`, langage, type/domaine, extension…).
- **« Dépendants »** : objets qui dépendent de l'objet sélectionné (vues et vues matérialisées résolues depuis leur règle `_RETURN` dans `pg_rewrite`, contraintes PK/FK/CHECK/UNIQUE, index, triggers, séquences possédées `OWNED BY` / `IDENTITY`, défauts de colonnes, objets possédés par un rôle…).
- **Colonnes affichées** : `Type`, `Nom` (qualifié : `schéma.table`, `schéma.table.colonne`, `schéma.table.contrainte`, `schéma.fonction(args)`…) et `Type de dépendance`, décodé depuis `pg_depend.deptype` (`n` → `Normal`, `a` → `Auto`, `i` → `Interne`, `e` → `Extension`, `x` → `Auto (extension)`, `p` → `Système (pin)`, `P` → `Partition (primaire)`, `S` → `Partition (secondaire)`) et `pg_shdepend.deptype` (`o` → `Propriétaire`, `a` → `ACL`, `i` → `ACL initiale`, `r` → `Politique RLS`, `t` → `Tablespace`).
- **Navigation directe (`Entrée`)** : dans la grille **Résultats**, appuyer sur `Entrée` sur une ligne d'objet atteignable dans le navigateur (table, vue, vue matérialisée, fonction, séquence, index, contrainte, trigger, colonne, schéma, base ou rôle non système) déplie automatiquement l'arbre jusqu'à cet objet et le sélectionne (y compris si la grille a été filtrée ou triée avec `f` / `o`). Les objets absents de l'arbre (types, langages, extensions, schémas système `pg_*`…) affichent un message explicite dans la barre d'état.
- Les requêtes SQL versionnées se trouvent dans `templates/depends/` (`default` pour PostgreSQL < 11 et `11_plus` pour PostgreSQL 11+ : `dependencies.sql`, `dependents.sql`, `role_dependencies.sql`, `role_dependents.sql`).

## Sauvegarde et restauration

Comme les outils « Backup » et « Restore » de pgAdmin4, `pgadmin4-tui` pilote les utilitaires PostgreSQL locaux (`pg_dump`, `pg_restore` et `psql`) en tâche de fond :

- **Détection des binaires et des versions** : à l'ouverture de la modale, l'outil requis est recherché dans `pg_bin_dir` (si renseigné dans le bloc `[[servers]]` de `config.toml`) ou dans le `PATH`, puis sa version (`--version`) est comparée à celle du serveur. Un message clair signale son absence ou une version majeure inférieure à celle du serveur.
- **Sauvegarde (`b` dans l'arbre)** : disponible sur une **base**, un **schéma** ou une **table**. Ouvre une fenêtre modale avec :
  - le **chemin cible** (défaut `~/<base>-AAAAMMJJ-HHMMSS.dump`, expansion de `~`, confirmation `o`/`n` avant écrasement d'un fichier existant),
  - le **format** : `Custom (.dump)`, `Plain (.sql)`, `Directory` (dossier) ou `Tar (.tar)` — choisi à la touche (`←`/`→`, `Espace` ou `c`/`p`/`d`/`t`) ou déduit automatiquement de l'extension,
  - les **options cochables** : schéma seul (`--schema-only`), données seules (`--data-only`), sans propriétaire (`--no-owner`), sans privilèges (`--no-privileges`), et nettoyage avant création (`--clean --if-exists`, format `plain` uniquement).
- **Sauvegarde du serveur (`b` sur un serveur)** : lance `pg_dumpall` (format SQL, fichier `.sql`). Le champ **Contenu** (`←`/`→`) choisit : serveur entier, globals seuls (`--globals-only`), rôles seuls ou tablespaces seuls.
- **Restauration (`R` dans l'arbre)** : disponible sur une **base**. Choisit automatiquement `pg_restore` (archives `custom`, `tar`, `directory` — y compris détection par en-tête `PGDMP`) ou `psql -f` (scripts `.sql`), avec sélection manuelle possible, options (`--clean --if-exists` et `--no-owner` pour `pg_restore`, `--single-transaction` pour `pg_restore` et `psql`), et **confirmation explicite (`o` / `n`)** avant toute exécution.
  - **Options avancées** : sans privilèges (`--no-privileges`), schéma seul, données seules, arrêt à la première erreur (`--exit-on-error`, ou `ON_ERROR_STOP=1` avec `psql`), processus parallèles `--jobs` 1/2/4/8 (archives custom ou directory, sans transaction unique).
- **Sécurité et suivi en direct** :
  - tous les paramètres de connexion sont transmis exclusivement par variables d'environnement libpq (`PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`, `PGSSLMODE`, `PGSSLROOTCERT`, `PGSSLCERT`, `PGSSLKEY` — jamais le mot de passe en argument),
  - la sortie `--verbose` défile en temps réel dans un panneau défilable (`↑`/`↓`, `PageUp`/`PageDown`, `Home`/`End`),
  - `Échap` annule l'opération en cours en tuant le processus,
  - un **résumé** final affiche la durée, la taille du fichier (ou du dossier), le code de sortie et les dernières erreurs éventuelles.

## Maintenance

Inspiré de l'outil « Maintenance » de pgAdmin4, appuyer sur `M` (majuscule) dans l'arbre sur une **base**, un **schéma**, une **table**, une **vue matérialisée** ou un **index** ouvre une modale dédiée avec **aperçu SQL en direct** :

- **Opérations proposées selon le nœud** :
  - **Base** : `VACUUM`, `ANALYZE`, `REINDEX DATABASE`
  - **Schéma** : `REINDEX SCHEMA`
  - **Table** : `VACUUM`, `ANALYZE`, `REINDEX TABLE`, `CLUSTER`
  - **Vue matérialisée** : `REFRESH MATERIALIZED VIEW`, `VACUUM`, `ANALYZE`, `REINDEX TABLE`
  - **Index** : `REINDEX INDEX`, `CLUSTER … USING <index>`
- **Options adaptées à la version de PostgreSQL** :
  - `VACUUM` : `FULL`, `FREEZE`, `ANALYZE`, `VERBOSE` (coché par défaut), `DISABLE_PAGE_SKIPPING` (PG 9.6+, incompatible avec `FULL`), `SKIP_LOCKED` (PG 12+), `INDEX_CLEANUP` (`Défaut` / `ON` / `OFF` dès PG 12, `AUTO` dès PG 14, incompatible avec `FULL`), `PARALLEL n` (`0..=1024`, PG 13+, incompatible avec `FULL`) et `BUFFER_USAGE_LIMIT` (ex. `256kB`, `16MB`, PG 16+, incompatible avec `FULL` seul).
  - `ANALYZE` : `VERBOSE`, `SKIP_LOCKED` (PG 12+), `BUFFER_USAGE_LIMIT` (PG 16+).
  - `REINDEX` : `VERBOSE`, `CONCURRENTLY` (PG 12+).
  - `CLUSTER` : `VERBOSE`.
  - `REFRESH MATERIALIZED VIEW` : `CONCURRENTLY` et `WITH NO DATA` (mutuellement exclusifs).
- **Exécution sûre hors transaction** : la commande est toujours exécutée en tâche de fond annulable (`Échap`) sur la **connexion utilitaire en auto-commit** (jamais sur la connexion dédiée d'un onglet en mode transaction manuelle), de sorte que `VACUUM`, `REINDEX CONCURRENTLY` ou `REFRESH MATERIALIZED VIEW CONCURRENTLY` aboutissent sans conflit transactionnel.
- **Journal `VERBOSE` dans les Résultats** : tous les messages serveur `INFO` / `NOTICE` / `WARNING` (ainsi que leurs détails et conseils éventuels) sont collectés et affichés ligne par ligne dans la grille **Résultats** (`Niveau` / `Message`).
- **Lecture seule** : toute opération de maintenance est refusée lorsque le serveur est configuré avec `read_only = true`.
- **Raccourcis dans la modale** : `Tab` / `Maj+Tab` changer de section, `↑` / `↓` choisir une option, `←` / `→` / `Espace` modifier, `Ctrl+U` vider un champ texte, `PageUp` / `PageDown` faire défiler l'aperçu SQL, `Ctrl+S` ou `Entrée` exécuter, `Échap` annuler la requête en cours ou fermer.

Les templates SQL versionnés (adaptés de `command.sql` de pgAdmin4) se trouvent dans `templates/maintenance/` (`default` pour PostgreSQL < 11 et `11_plus` pour PostgreSQL 11+).

## Formulaires d'objets (création, renommage, suppression)

Inspirés des boîtes de dialogue « Create / Properties / Drop » de pgAdmin4, des formulaires modaux permettent de créer, renommer et supprimer des objets directement depuis l'arbre, avec **aperçu en direct du SQL généré** (identifiants protégés par `qtIdent` / `quote_ident`, littéraux par `quote_literal`) avant exécution :

- **Créer (`n` dans l'arbre)** :
  - sur un **serveur** : **Nouvelle base** (`CREATE DATABASE`, nom, propriétaire, encodage avec suggestions, template) ;
  - sur une **base** : **Nouveau schéma** (`CREATE SCHEMA`, nom, propriétaire, commentaire) ;
  - sur un **schéma** ou son dossier **Tables** : **Nouvelle table** (`CREATE TABLE`, nom, commentaire, grille de colonnes avec nom, type + suggestions courantes, `NOT NULL`, `DEFAULT`, clé primaire simple ou composite) ;
  - sur le dossier **Colonnes** d'une table : **Ajouter une colonne** (`ALTER TABLE … ADD COLUMN`, nom, type + suggestions, `NOT NULL`, `DEFAULT`, commentaire).
  - Sur les autres nœuds de l'arbre, `n` continue de passer au résultat suivant de la dernière recherche `/`.
- **Renommer (`F2` dans l'arbre)** : disponible sur une **table**, une **colonne de table** ou un **schéma** (`ALTER … RENAME`).
- **Supprimer (`Suppr` dans l'arbre)** : disponible sur une **table**, **vue**, **vue matérialisée**, **colonne de table**, **index**, **schéma**, **fonction/procédure** (signature résolue dans `pg_proc`), **séquence**, et sur tous les objets du lot 14 (trigger, contrainte, règle, politique, domaine, type, collation, FTS, table étrangère, extension, tablespace, FDW, serveur étranger, mappage, publication, abonnement, trigger d'événement), avec case **CASCADE** et **confirmation obligatoire en saisissant exactement le nom de l'objet**.
- **Modifier les propriétés (`F4` dans l'arbre)**, comme la fenêtre « Properties » de pgAdmin4 :
  - **table** (`src/alter_table.rs`) : nom, propriétaire, schéma, tablespace, commentaire, fillfactor, autovacuum ; onglets Colonnes et Contraintes (ajout, modification, suppression) ;
  - **colonne de table** : nom, type (avec `USING` si besoin), `NOT NULL`, `DEFAULT`, commentaire, statistiques ;
  - **fonction, vue, vue matérialisée, séquence, index** (`src/alter_objects.rs`) : nom, schéma, propriétaire, commentaire, plus les options propres à chaque type (corps et options d'une fonction, définition d'une vue, paramètres d'une séquence, tablespace d'un index…) ;
  - **trigger, contrainte, règle, politique RLS, domaine, type, collation, objets FTS, table étrangère, extension, tablespace, wrapper FDW, serveur étranger, mappage d'utilisateur, publication, abonnement, trigger d'événement** (`src/alter_misc.rs`) : nom, propriétaire, schéma, commentaire, et selon le type : état (`ENABLE`/`DISABLE`/`REPLICA`/`ALWAYS`), définition (supprime puis recrée), `VALIDATE CONSTRAINT`, rôles/`USING`/`WITH CHECK`, `DEFAULT`/`NOT NULL`/`CHECK` d'un domaine, valeurs d'une énumération (ajout, renommage), `OPTIONS (ADD/SET/DROP …)`, version d'une extension, tables et opérations publiées, connexion et publications d'un abonnement (hors transaction) ;
  - **rôle, base, schéma** (`src/alter_role.rs`) : attributs et appartenances d'un rôle, mot de passe (toujours masqué `********` dans l'aperçu), paramètres d'une base, propriétaire d'un schéma. `n` sur le dossier **Rôles** crée un rôle ; `Suppr` sur un rôle le supprime.
  - L'aperçu montre **uniquement le SQL des différences** (`-- Aucun changement` sinon). `Ctrl+S` l'exécute dans une transaction (`BEGIN`/`COMMIT`, `ROLLBACK` en cas d'erreur) ; `ALTER DATABASE` s'exécute hors transaction depuis la base de maintenance. L'arbre est ensuite rafraîchi. Les serveurs en lecture seule refusent ces modifications.
- **Raccourcis dans les formulaires** :
  - `Tab` / `Maj+Tab` / `↑` / `↓` : naviguer entre les champs
  - `Ctrl+A` / `Ctrl+D` (Nouvelle table) : ajouter / supprimer une ligne de colonne
  - `Ctrl+T` ou `Alt+←` / `Alt+→` : faire défiler les suggestions courantes (types PostgreSQL, encodages, templates)
  - `Espace` : cocher / décocher (`NOT NULL`, `PK`, `CASCADE`)
  - `PageUp` / `PageDown` : faire défiler l'aperçu SQL
  - `Ctrl+S` : exécuter en tâche de fond, rafraîchir automatiquement le nœud parent dans l'arbre et sélectionner l'objet créé ou renommé (ou le parent après suppression)
  - `Échap` : annuler (ou annuler la requête en cours)

Les templates SQL correspondants se trouvent dans `templates/forms/<objet>/<version>/` (`create.sql`, `update.sql`, `delete.sql`, `signature.sql`).

## Graphiques du tableau de bord

Inspiré du Dashboard de pgAdmin4, le tableau de bord (`d`) affiche en haut de l'écran une bande de cinq graphiques temporels (courbes Braille multi-séries `ratatui::widgets::Chart`) mis à jour automatiquement toutes les 2 secondes :

- **Sessions** (`session_stats`) : sessions totales, actives et inactives (jauges instantanées).
- **TPS** (`tps_stats`) : transactions par seconde (total, commits et rollbacks), calculées par différence entre deux mesures successives.
- **Tuples in** (`ti_stats`) : insertions, mises à jour et suppressions par seconde.
- **Tuples out** (`to_stats`) : tuples extraits (`fetched`) et renvoyés (`returned`) par seconde.
- **Block I/O** (`bio_stats`) : blocs lus depuis le cache partagé (`hits`) et depuis le disque (`reads`) par seconde, avec taux de cache.

Fonctionnement :
- **Historique glissant** : conserve jusqu'à 60 points en mémoire (~2 minutes à 2 s d'intervalle) pour chaque série ; la valeur courante s'affiche dans le titre de chaque graphique et le détail coloré dans sa légende inférieure. Les compteurs remis à zéro (par exemple après `pg_stat_reset()` ou un redémarrage) sont bornés à `0/s` sans valeur négative aberrante.
- **Périmètre serveur ou base** : ouvrir le tableau de bord sur un nœud **Serveur** (ou un rôle) agrège toutes les bases ; l'ouvrir sur un nœud **Base** (ou un objet à l'intérieur d'une base) filtre automatiquement les graphiques et les onglets `Activité`, `Verrous` et `Tx préparées` sur l'OID (`did`) de cette base, comme pgAdmin4.
- **Affichage / masquage (`g`)** : depuis le tableau de bord, la touche `g` masque ou réaffiche instantanément la bande de graphiques pour dégager plus de lignes à la grille. Sur un terminal très court, la mise en page s'adapte automatiquement (2 rangées, 1 rangée compacte, ou masquage automatique si l'espace est insuffisant).

Les requêtes correspondantes utilisent le template officiel pgAdmin4 `templates/dashboard/default/dashboard_stats.sql` (paramétré par `chart_names` et `did`).

## Actions sur les sessions du tableau de bord

Comme les boutons « Cancel query » et « Terminate session » de l'onglet Sessions de pgAdmin4, les onglets **Activité** (`1`) et **Verrous** (`2`) du tableau de bord (`d`) permettent d'inspecter et de contrôler les sessions PostgreSQL :

- **Navigation et suivi du PID** : `↑` / `↓` (ou `j` / `k`, `PageUp` / `PageDown`, `Home` / `End`) sélectionnent une session dans la grille. Lors des rafraîchissements automatiques (toutes les 2 s), la sélection reste accrochée au **même `pid`** même si d'autres sessions apparaissent ou disparaissent.
- **Détail d'une session (`Entrée`)** : ouvre un panneau affichant la **requête complète** (défilable via `↑` / `↓`, `PageUp` / `PageDown`, `Home`) et toutes les métadonnées (`application_name`, `client_addr` / port, `backend_start`, `xact_start`, `query_start`, `state_change`, `wait_event_type` / `wait_event`, `backend_type`, ainsi que les PID bloquants via `pg_blocking_pids`). `Échap` ferme le panneau ; `K` et `X` sont aussi accessibles directement depuis ce panneau.
- **Annuler la requête (`K`)** : demande confirmation (`o` / `n`) en rappelant le `pid`, l'utilisateur, la base et le début de la requête, puis exécute `pg_cancel_backend(pid)` en tâche de fond.
- **Terminer la session (`X`)** : même confirmation (`o` / `n`), puis exécute `pg_terminate_backend(pid)` en tâche de fond.
- **Protection et retour d'état** : toute action `K` / `X` sur la propre session du TUI (`pg_backend_pid()`) est refusée avec un message explicite. Le résultat renvoyé par PostgreSQL (`true`, `false` ou erreur de droits insuffisants) s'affiche dans la barre d'état, puis le tableau de bord est immédiatement rafraîchi.

Les requêtes SQL dédiées se trouvent dans `templates/dashboard/default/` (`cancel_query.sql`, `terminate_session.sql`, `session_detail.sql`).

## Gestion des serveurs

Comme les actions « Register > Server », « Properties » et « Delete/Drop server » de pgAdmin4, les serveurs peuvent être administrés directement depuis l'arbre de navigation :

- **Ajouter un serveur (`A`)** : disponible depuis un nœud serveur ou la racine (y compris lorsque aucun serveur n'est encore configuré). Ouvre un formulaire comprenant : **nom**, **hôte**, **port**, **utilisateur**, **base par défaut**, **mode TLS** (`disable`, `prefer`, `require`, `verify-ca`, `verify-full`, sélectionnable par `←` / `→` / `Espace`), **certificat CA** (`sslrootcert`), **certificat client** (`sslcert`), **clé client** (`sslkey`), **dossier des binaires PG** (`pg_bin_dir`), **couleur** (`color`, nom ou `#RRGGBB`) et **lecture seule** (`read_only`).
- **Saisie fluide des valeurs par défaut** : dans la modale d'ajout, les champs pré-remplis par défaut (`localhost`, `5432`, `postgres`) sont signalés par `(défaut)` et automatiquement **sélectionnés en entier** lorsqu'ils reçoivent le focus : la première frappe remplace directement la valeur par défaut au lieu de la rallonger (`←`/`→` désélectionne pour l'ajuster). Dans tous les champs texte (ajout comme modification), `Ctrl+U` vide le champ et `Ctrl+A` sélectionne tout son contenu.
- **Groupes de serveurs** : le champ **Groupe** (clé `group` dans `config.toml`) range le serveur sous un nœud `▣ <groupe>` dans l'arbre. `→`/`←` déplie ou replie le groupe.
- **Modifier un serveur (`E`)** : disponible sur un nœud **Serveur** ; pré-remplit le formulaire avec les valeurs actuelles et invalide automatiquement les connexions en cache si les paramètres réseau, TLS ou `read_only` changent.
- **Couleur visuelle par serveur (`color`)** : comme les couleurs de propriété serveur de pgAdmin4, chaque serveur peut recevoir un nom de couleur (`red`/`rouge`, `orange`/`amber`, `yellow`/`jaune`, `green`/`vert`, `cyan`, `blue`/`bleu`, `magenta`/`violet`, `pink`/`rose`, `teal`…) ou un code hexadécimal (`#RGB` ou `#RRGGBB`), avec préréglages cyclables via `Alt+←` / `Alt+→` et aperçu en direct dans la modale. La couleur s'affiche sur le nœud serveur dans l'arbre, sur la pastille d'onglet dans la barre d'onglets et sur la bordure/le titre de l'éditeur SQL (repère visuel immédiat « prod en rouge »).
- **Mode lecture seule (`read_only = true`)** :
  - **Protection côté PostgreSQL** : la connexion est ouverte avec l'option de démarrage `-c default_transaction_read_only=on`, de sorte que toute instruction SQL d'écriture (`INSERT`, `UPDATE`, `DELETE`, `DDL`…) est rejetée par le serveur.
  - **Protection côté interface** : les actions d'écriture de l'UI (édition `e`, insertion `a`/`i` et suppression `D` dans la grille, formulaires DDL `n` / `F2` / `Suppr`, assistant `GRANT`/`REVOKE` `G`, import `I`, maintenance `M`, restauration `R`) sont refusées avec un message explicite dans la barre d'état.
  - **Repères visuels** : badge `LECTURE SEULE` dans le titre de l'éditeur et marqueur `[RO]` sur le nœud serveur dans l'arbre.
- **Retirer un serveur (`Suppr`)** : sur un nœud **Serveur**, demande confirmation (`o` / `n`) puis retire l'entrée de `config.toml` sans toucher aux données PostgreSQL, et met à jour l'arbre ainsi que les onglets ouverts. Sur tous les autres types de nœuds (table, vue, schéma…), `Suppr` conserve le formulaire de suppression SQL (`DROP …`).
- **Tester la connexion (`Ctrl+T`)** : depuis le formulaire, lance un test de connexion en tâche de fond sans enregistrer, et affiche le résultat (`OK` avec version PostgreSQL, statut TLS et latence, ou message d'erreur). `Échap` annule un test en cours.
- **Aucun mot de passe dans le formulaire** : pour ne pas écrire de secret en clair dans `config.toml`, le formulaire ne propose pas de champ mot de passe et renvoie vers `~/.pgpass`, `PGPASSWORD` ou la modale de mot de passe lors de la connexion. Une éventuelle clé `password` déjà présente dans `config.toml` reste toutefois intacte lors d'une édition.
- **Écriture sûre de `config.toml`** : la modification utilise `toml_edit` afin de préserver les commentaires, l'ordre des serveurs et les clés personnalisées, crée systématiquement une sauvegarde `config.toml.bak` avant d'écrire, puis rafraîchit immédiatement l'arbre.

## Formatage SQL et macros

Inspirés des outils de mise en forme et des macros de l'outil de requête pgAdmin4 :

- **Formatage SQL (`Alt+F`)** :
  - `Ctrl+Shift+F` n'étant pas transmis de manière fiable dans tous les terminaux, `Alt+F` formate le contenu de l'éditeur actif — ou **uniquement la sélection** s'il y en a une.
  - **Règles de mise en page** (`src/format.rs`) : mots-clés SQL en majuscules (configurable via `FormatOptions::uppercase_keywords`), indentation des clauses (`WITH`, `SELECT`, `FROM`, `JOIN`/`ON`/`USING`, `WHERE` avec `AND`/`OR` alignés sans casser `BETWEEN … AND …`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT`/`OFFSET`, `UNION`/`INTERSECT`/`EXCEPT`, `INSERT`/`VALUES`/`ON CONFLICT`/`RETURNING`, `UPDATE`/`SET`, `DELETE`, `CREATE TABLE`), passage automatique à **une colonne par ligne** pour les listes longues, indentation des sous-requêtes et des blocs `CASE … WHEN … END`.
  - **Intégrité et idempotence** : réutilise l'analyseur lexical multi-ligne de `src/highlight.rs` afin de ne jamais altérer le contenu des chaînes (`'…'`, `E'…'`), des identifiants entre guillemets (`"…"`), des commentaires (`-- …`, `/* … */` imbriqués) ni des blocs dollar-quotés (`$$…$$`, `$tag$…$tag$`). Formater deux fois produit strictement le même résultat.
- **Macros SQL (`Alt+0`, `Alt+M` puis `1`..`9`, `Ctrl+Alt+1`..`Ctrl+Alt+9`)** :
  - `Alt+1` à `Alt+9` étant déjà attribués à la navigation directe entre onglets, l'exécution des macros utilise la séquence fiable **`Alt+M` puis `1`..`9`** (et conserve en plus le raccourci pgAdmin4 **`Ctrl+Alt+1`..`Ctrl+Alt+9`** pour les terminaux qui le transmettent).
  - **Persistance** : stockées dans `~/.config/pgadmin4-tui/macros.toml` (respecte `XDG_CONFIG_HOME`). Cinq macros utiles sont proposées par défaut avant la première sauvegarde.
  - **Substitution `$SELECTION$`** : comme dans pgAdmin4, chaque occurrence de `$SELECTION$` dans la macro est remplacée par le texte sélectionné dans l'éditeur avant exécution dans l'onglet courant (sans écraser le contenu de l'éditeur). Si la macro utilise `$SELECTION$` sans sélection active, un message explicite prévient l'utilisateur.
  - **Modale de gestion (`Alt+0`)** : liste des 9 emplacements avec aperçu SQL coloré, édition du nom et du SQL multi-ligne (`Entrée` / `e`, `Tab` pour changer de champ, `Alt+F` pour formater la macro), exécution immédiate (`F5` / `x`), suppression (`d` / `Suppr`) et enregistrement dans `macros.toml` (`Ctrl+S`).

## Schema Diff

Inspiré de l'outil **Schema Diff** de pgAdmin4, il permet de comparer la structure de deux schémas et de préparer un script SQL de migration sans quitter le terminal :

- **Ouverture (`Ctrl+D` sur un schéma dans l'arbre)** : le schéma sélectionné devient la **source** (référence). Une modale à trois colonnes (**Serveur**, **Base**, **Schéma**) permet de choisir le schéma **cible** dans la même base, dans une autre base du serveur ou sur un autre serveur configuré (`←`/`→`/`Tab` change de colonne, `↑`/`↓` choisit, `r` recharge la liste, `Entrée` lance la comparaison, `Échap` ferme). Les connexions existantes sont réutilisées automatiquement.
- **Catégories comparées** (en réutilisant les templates SQL et `src/ddl.rs`) :
  - **Tables** : colonnes (type, `NOT NULL`, `DEFAULT`, collation, `IDENTITY`, colonnes générées), contraintes (`PRIMARY KEY`, `UNIQUE`, `CHECK`, `FOREIGN KEY`, `EXCLUDE`) et index indépendants.
  - **Vues** et **vues matérialisées** (définition et index).
  - **Séquences** autonomes (type, début, incrément, min/max, cache, cyclique ; les séquences internes `SERIAL`/`IDENTITY` sont comparées avec leurs colonnes).
  - **Fonctions et procédures** (rapprochées par signature `nom(args)` et comparées sur leur corps complet).
  - **Triggers** (sur tables et vues, y compris leur état d'activation).
  - **Types** (énumérations, composites, intervalles) et **domaines** : une énumération dont seules des valeurs ont été ajoutées est migrée par `ALTER TYPE … ADD VALUE` ; les autres changements passent par `DROP` + `CREATE`, signalés par un avertissement dans le script.
  - **Politiques RLS** (rapprochées par `table.politique`) ; la sécurité niveau ligne est activée sur la table cible si besoin.
  - Les fonctions générées par PostgreSQL (constructeurs multirange) ou par une extension sont ignorées.
  - Les références au nom du schéma sont normalisées afin que deux schémas de noms différents à structure égale apparaissent bien **Identique**.
- **Grille de résultats** : une ligne par objet avec les colonnes **Type**, **Nom**, **Statut** (`Identique` en gris, `Différent` en jaune, `Seulement source` en vert, `Seulement cible` en rouge) et **Détails** (résumé des écarts) ; tri (`o`) et filtre (`f`) fonctionnent normalement.
- **Inspection du diff (`Entrée` sur une ligne)** : ouvre dans l'éditeur SQL un diff unifié texte (`--- cible` / `+++ source`, blocs `@@ … @@`) pour les objets différents, ou le DDL complet pour les objets présents d'un seul côté ou identiques.
- **Script de migration (`s` dans la grille)** : génère le script SQL de migration (`cible → source`) ordonné selon les dépendances PostgreSQL (suppressions de politiques/triggers/vues/contraintes/tables/types, types et domaines, séquences, fonctions, `CREATE TABLE` / `ALTER TABLE`, contraintes FK et index, vues, triggers, politiques). Les vues sont créées après celles dont elles dépendent, et supprimées dans l'ordre inverse dans un **nouvel onglet de requête** ciblant la base cible. Le script n'est **jamais exécuté automatiquement** : relisez-le puis lancez-le manuellement avec `F5` (idéalement avec `Ctrl+K` pour exécuter en transaction).

## Diagramme ERD

Inspiré de l'outil **ERD** de pgAdmin4 (version terminal), il permet de visualiser et de modifier la structure relationnelle d'un schéma ou le voisinage d'une table directement dans le terminal :

- **Ouverture (`r` sur un schéma ou une table dans l'arbre)** :
  - Sur un **schéma** : charge en tâche de fond toutes les tables du schéma, leurs colonnes (types abrégés, marqueurs `PK`, `FK`, `PK,FK`, `NN` pour `NOT NULL`) et les clés étrangères qui les relient (y compris les clés multi-colonnes et les auto-références).
  - Sur une **table** : affiche la table sélectionnée ainsi que ses **voisines directes par clé étrangère** (tables référencées et tables qui la référencent, même dans un autre schéma).
- **Mise en page automatique et rendu Unicode** :
  - Placement automatique en couches (algorithme de type Sugiyama : tables référencées à gauche, tables référençantes à droite, minimisation des croisements par barycentre, gestion des cycles et des tables isolées) **sans chevauchement de boîtes**.
  - Routage orthogonal des liens (`┌─┐│└┘├┤┬┴┼` et flèches `▸`/`◂`/`▴`/`▾`) avec indication simple de cardinalité côté parent (`1` ou `0..1`) et côté enfant (`N` ou `1`).
  - Les métadonnées proviennent des templates SQL `templates/erd/` (`default` et `10_plus`).
- **Navigation et actions dans le panneau** :
  - `↑` / `↓` / `←` / `→` ou `hjkl`, `PageUp` / `PageDown`, `Home` / `End` : faire défiler le canevas lorsqu'il dépasse la taille du terminal.
  - `-` / `+` (ou `=`) : basculer entre le **mode compact** (titres des tables seuls) et le **mode détaillé** (colonnes complètes).
  - `Tab` / `Maj+Tab` : parcourir les tables (boîte surlignée en double bordure `╔═╗` et liens associés mis en évidence) avec recadrage automatique du viewport.
  - `Entrée` : fermer le diagramme et sélectionner la table surlignée dans l'arbre du navigateur.
  - `m` : exporter le diagramme au format **Mermaid `erDiagram`** dans un nouvel onglet de l'éditeur.
  - `t` : exporter le diagramme au format **DOT Graphviz** (`digraph erd`) dans un nouvel onglet de l'éditeur.
  - `Échap` : fermer le diagramme (deux fois s'il reste des modifications).

### Modifier le diagramme

**Rien n'est écrit en base** : les modifications restent dans le diagramme.
Le SQL s'ouvre dans un onglet ; on le relit puis on l'exécute (`F5`).

| Touche | Action |
|---|---|
| `a` | Nouvelle table (colonne `id` identity en option) |
| `c` | Nouvelle colonne dans la table surlignée |
| `f` | Nouvelle relation (clé étrangère) vers une autre table |
| `x` | Supprimer la table, une colonne ou une relation |
| `u` | Annuler la dernière modification |
| `g` | SQL des modifications (`ALTER` / `CREATE` / `DROP`) |
| `s` | SQL complet du diagramme (`CREATE TABLE` + clés) |
| `Espace` | Marquer la table |
| `v` / `V` | N'afficher que les tables marquées / tout réafficher |

- Éléments nouveaux : en **vert**. Tables marquées : en **magenta**.
- `f` sans colonne locale : crée `<cible>_id` du type de la clé primaire cible.
- Ordre du script : relations supprimées, colonnes supprimées, tables supprimées, nouvelles tables, colonnes, relations.

## Débogueur PL/pgSQL (`B`)

Sur une fonction ou procédure PL/pgSQL de l'arbre, `B` ouvre le débogueur.
Il faut l'extension `pldbgapi` (paquet `postgresql-NN-pldebugger`, `shared_preload_libraries = 'plugin_debugger'`).

1. **Direct** : saisir les arguments (vide = NULL, `=expr` = expression SQL), puis Entrée.
2. **Indirect** : attendre qu'une autre session appelle la fonction (obligatoire pour un trigger).

| Touche | Action |
|---|---|
| `F7` / `i` | Entrer dans l'appel |
| `F8` / `o` | Passer à la ligne suivante |
| `F5` / `c` | Continuer jusqu'au point d'arrêt |
| `F9` / `b` | Point d'arrêt sur la ligne |
| `Entrée` | Modifier une variable ou choisir un cadre |
| `r` | Relancer (points d'arrêt conservés) |
| `Échap` | Arrêter |

## pgAgent (`J`)

`J` ouvre l'écran des tâches planifiées du serveur sélectionné.
Il se connecte à la base de maintenance (`dbname` du serveur).

- Extension absente : `i` la crée (`CREATE EXTENSION pgagent`).
- Le démon `pgagent` doit tourner pour que les tâches s'exécutent ; les agents connectés sont affichés en haut.
- Liste des tâches à gauche ; à droite 4 onglets : Étapes, Planifications, Historique, Propriétés.

| Touche | Action |
|---|---|
| `n` | Nouvelle tâche (avec 1re étape et planification facultatives) ; à droite : nouvelle étape / planification |
| `F4` / `Entrée` | Modifier (seules les différences sont envoyées) |
| `Espace` | Activer / désactiver |
| `r` | Lancer maintenant |
| `Suppr` | Supprimer (confirmation `o`) |
| `Entrée` sur l'historique | Détail des étapes avec leur sortie |

Les planifications s'écrivent en cron : `minutes heures jours mois jours-semaine`.
Exemples : `0 3 * * *`, `*/15 8-18 * * 1-5`, `0 0 L * *` (dernier jour du mois).

## Préférences (`F11`)

| Réglage | Fichier et clé |
|---|---|
| Thème (aperçu immédiat) | `theme.toml` : `theme` |
| Lignes max. par résultat | `config.toml` : `max_rows` |
| Délai des requêtes, en secondes | `config.toml` : `statement_timeout` |
| Délai des verrous, en secondes | `config.toml` : `lock_timeout` |
| Souris (activée par défaut) | `config.toml` : `mouse` |

- Les délais s'appliquent aux **nouvelles connexions** (`0` = aucun).
- `Entrée` enregistre, `Échap` annule (le thème d'origine revient).

## Souris

**Activée par défaut.** Se coupe dans `F11` (ou `mouse = false` dans `config.toml`).

| Geste | Effet |
|---|---|
| Clic | Choisit le panneau, le nœud de l'arbre, l'onglet ou la cellule |
| Clic dans l'éditeur | Place le curseur |
| Clic sur `▸` / `▾` | Déplie ou replie le nœud |
| Double-clic dans l'arbre | Comme `Entrée` (déplie, aperçu ou définition) |
| Double-clic sur une cellule | Ouvre la valeur (comme `v`) |
| Molette | Défile l'arbre, l'éditeur, la grille, l'aide et les listes |
| Glisser le bord droit de l'arbre | Change la largeur de l'arbre |
| Glisser le bord bas de l'éditeur | Change la hauteur de l'éditeur |
| Clic sur un champ de formulaire | Le rend actif ; sur une case ou un choix, change la valeur |
| Clic sur un onglet de formulaire | Ouvre l'onglet (`F4`, rôle, base) |
| Clic sur une ligne de liste | La sélectionne ; double-clic = `Entrée` |
| Clic hors d'une fenêtre | Ferme l'aide, l'historique, les favoris, la recherche, la visionneuse |

- Sélectionner du texte du terminal : maintenir `Shift` pendant le glisser.
- Les formulaires ne se ferment pas sur un clic dehors : la saisie n'est jamais perdue.
- Fenêtres cliquables :
  - préférences (`F11`), création d'objets (`n`), nouvelle table, colonne, schéma, base, suppression ;
  - propriétés `F4` : table (onglets, colonnes, contraintes), colonne, vue, vue matérialisée, fonction, séquence, index, rôle, base, schéma ;
  - droits (`G`) : mode, bénéficiaire, cases des privilèges ;
  - maintenance (`M`) : opération et options ;
  - sauvegarde (`b`) et restauration (`R`) : chemin, format, options ;
  - import CSV : chemin, fichiers proposés, options, colonnes.
  - ERD (`r`) : clic = sélectionner une table, double-clic = `Entrée`, molette = défiler ;
  - tableau de bord : clic sur un onglet du titre, double-clic sur une session = détail.
- Clic droit : menu contextuel des actions de l'élément (arbre, session du tableau de bord, table de l'ERD).
  - Au clavier : `Maj+F10` ou la touche Menu. `↑`/`↓` puis `Entrée`, ou la lettre de l'action ; `Échap` ferme.
  - Chaque entrée lance la touche d'origine affichée à droite.
  - débogueur (`B`) : arguments et mode, clic sur une ligne de source (gouttière = point d'arrêt), une variable ou un cadre de pile (double-clic = `Entrée`), molette ;
  - pgAgent (`J`) : tâches, onglets du titre, étapes / planifications / historique (double-clic = `Entrée`), champs du formulaire, molette.
- Barres d'aide du débogueur et de pgAgent : un clic sur une action la lance (ex. `F5/c continuer`, `n nouvelle`, `Échap`).
- Toutes les fenêtres sont maintenant utilisables à la souris.

## Thèmes de couleurs

**Thème par défaut : « moderne ».**
- Fond anthracite, texte doux, accent doré.
- Cadres fins aux coins arrondis ; la zone active a un cadre et un titre dorés.
- Ligne sélectionnée : bandeau gris en gras.
- En-tête en haut (serveur › base de l'onglet) et barre des touches utiles du panneau actif en bas.

**Changer de thème :** `F12` passe de « moderne » à « sombre », « clair » puis « contraste ».
- « sombre » garde les couleurs ANSI du terminal et les cadres droits (aspect d'avant le lot 28).

**Garder un thème :** créer `~/.config/pgadmin4-tui/theme.toml` :

```toml
theme = "clair"          # moderne (défaut) | sombre | clair | contraste

[couleurs]               # facultatif : remplacements, appliqués après le thème
cyan = "#00afaf"
dark_gray = "gray"
```

- Clés de `[couleurs]` : les 16 couleurs ANSI (`black`, `red`, `dark_gray`, `light_cyan`…).
- Valeurs : nom ANSI, `#rrggbb` ou indice `0`..`255`.
- Fichier invalide : thème par défaut, erreur dans la barre d'état.

## Raccourcis personnalisés

**Fichier :** `~/.config/pgadmin4-tui/keys.toml`.

Chaque ligne : **touche tapée** = **touche d'origine** qu'elle imite.

```toml
[raccourcis]
"ctrl+e" = "f5"     # Ctrl+E exécute la requête
"alt+h" = "f3"      # Alt+H ouvre l'historique
"f6" = "ctrl+t"     # F6 ouvre un onglet
```

- Vaut partout (arbre, éditeur, modales). La touche d'origine reste active.
- Modificateurs : `ctrl`, `alt`, `shift`. Touches : `f1`..`f24`, `enter`, `esc`, `tab`, `delete`, `pageup`…
- Interdit : un simple caractère (`x`, `shift+x`), qui gênerait la saisie.
- Liste visible dans l'aide `F1`, groupe « Raccourcis personnels ».

## Console psql

**Ouvrir :** `P` dans l'arbre, sur un serveur, une base ou un objet.

1. L'interface est suspendue.
2. `psql` s'ouvre sur la base du nœud (celle du serveur sinon).
3. `\q` ou `Ctrl+D` : retour à l'interface.

- Connexion par variables `PG*` : le mot de passe n'est jamais en argument.
- Tunnel SSH : passe par le tunnel ouvert (se connecter au serveur d'abord).
- Serveur en lecture seule : `default_transaction_read_only=on`.
- `psql` est cherché dans `pg_bin_dir`, puis dans le `PATH`.

## Tests

1. Tests unitaires : `cargo test` (aucun serveur nécessaire).
   Avant de commiter : `cargo fmt` et `cargo clippy --all-targets -- -D warnings`.
2. Tests d'intégration sur les 7 versions de PostgreSQL (Docker) :

```bash
scripts/pg-matrix.sh up      # démarre pgtui-pg12 … pgtui-pg18 (ports 15412 … 15418)
scripts/pg-matrix.sh test    # lance les tests d'intégration sur chaque version
scripts/pg-matrix.sh down    # supprime les conteneurs
```

- On peut viser des versions : `scripts/pg-matrix.sh test 12 18`.
- Les journaux sont écrits dans `target/pgNN.log`.
- Données de test : `tests/fixtures/demo.sql`.
- Le test `integration_parcours_complet_arbre` déplie tout l'arbre de la base `demo`.
  Il demande les propriétés et la définition de chaque objet, puis ouvre le tableau de bord.
- Pour un serveur unique : `PGTUI_TEST_PORT=<port> PGTUI_DOCKER_CONTAINER=<conteneur> cargo test -- --ignored --test-threads=1`.

**Tests de bout en bout** (`tests/e2e.rs`)

- Ils lancent le vrai binaire dans un pseudo-terminal (`portable-pty`) et lisent l'écran (`vt100`).
- Chaque test a son propre dossier de config temporaire : la vraie config n'est jamais touchée.
- 22 scénarios : `--version`/`--help`, premier lancement, aide `F1`, requête `F5`, collage,
  propriétés et DDL, édition de cellule, création `n` puis `F4`, export CSV, `keys.toml`,
  onglets, sortie avec transaction ouverte, console `psql` (`P`), sauvegarde (`b`) puis restauration (`R`), souris (arbre, éditeur, grille, molette, onglets, option coupée, séparateurs, préférences, historique, formulaire de table, `F4` table et rôle, sauvegarde, maintenance, droits).
- `psql` et la sauvegarde demandent `PGTUI_E2E_BIN_DIR` (posé par la matrice) ; sans lui, ces deux scénarios sont sautés.
- Sans serveur, seuls les 4 tests hors base tournent. Les autres tournent avec la matrice.
- Harnais réutilisable : `tests/tui/mod.rs` (`Tui::start_pg`, `send`, `wait_for`, `open_tree`…).

**Intégration continue** : `.github/workflows/ci.yml` lance format, clippy, tests unitaires,
puis la matrice PG 12 à 18. `release.yml`, généré par `dist`, se lance à la main (binaires Linux et macOS, script d'installation).

**Publier une nouvelle version**

1. Monter `version` dans `Cargo.toml`, puis `cargo build` (met à jour `Cargo.lock`).
2. Commit, `git push origin master`, puis `gh workflow run release.yml --ref master -f tag=vX.Y.Z` :
   la CI crée le tag et la release GitHub. Ensuite, `git fetch --tags`.
3. Publier sur crates.io depuis un worktree propre sur le tag :
   `git worktree add --detach ../pgtui-publish vX.Y.Z && cd ../pgtui-publish && cargo publish --locked`,
   puis `git worktree remove ../pgtui-publish`.
4. Après un changement dans `dist-workspace.toml` : relancer `dist generate`.

**Mesures de performance (10 000 tables)**

1. `scripts/pg-matrix.sh perf 17` crée le schéma `perf` dans `demo`.
2. `PGTUI_TEST_PORT=15417 cargo test -q --release perf_ -- --ignored --nocapture` affiche les temps.
3. `scripts/pg-matrix.sh perf-down 17` supprime le schéma : il fausse les tests d'intégration.

Temps relevés sur PG 17 (release) : dépliage de 10 000 tables 0,2 s, dessin 2,3 ms par image,
recherche d'objets 50 ms, catalogue de complétion 0,2 s, ERD du schéma 0,3 s.

## Structure

| Fichier | Rôle |
|---|---|
| `src/main.rs` | Boucle principale |
| `src/app/mod.rs` | État `App`, accesseurs, garde-fou lecture seule |
| `src/app/node.rs` | Types de nœuds de l'arbre (`NodeKind`, `Coll`, `Node`) |
| `src/app/keys.rs` | Dispatch des touches : modales, puis arbre, éditeur, résultats |
| `src/app/jobs.rs` | Tâches de fond : lancement, résultats (`on_done`), annulation |
| `src/app/tree.rs` | Arbre : expansion, repli, rafraîchissement, recherche |
| `src/app/query.rs` | Éditeur et grille : exécution, EXPLAIN, aperçu, édition, macros |
| `src/app/session.rs` | Tableau de bord, sessions, transactions, authentification |
| `src/app/tools.rs` | Ouverture des outils : droits, import, maintenance, sauvegarde, formulaires, serveurs, Schema Diff, ERD |
| `src/ui.rs` | Affichage |
| `src/highlight.rs` | Coloration syntaxique SQL PostgreSQL et rendu personnalisé de l'éditeur |
| `src/complete.rs` | Autocomplétion SQL contextuelle, cache catalogue et fenêtre sous le curseur |
| `src/dashboard.rs` | Tableau de bord (templates pgAdmin) |
| `src/charts.rs` | Graphiques temporels du tableau de bord (historique glissant, taux/s, filtrage serveur/base, touche `g`) |
| `src/sessions.rs` | Actions sur les sessions du tableau de bord (`K`, `X`, `Entrée`, conservation de sélection par PID) |
| `src/edit.rs` | Curseur de cellule, édition et suppression dans la grille |
| `src/erd.rs` | Diagramme ERD (`r` : mise en page Sugiyama sans chevauchement, routage orthogonal Unicode, exports Mermaid `m` et DOT `t`) |
| `src/erd_edit.rs` | Édition de l'ERD : tables/colonnes/relations ajoutées ou supprimées, SQL des différences (`g`) et complet (`s`), marquage |
| `src/gridview.rs` | Tri et filtre côté client de la grille de résultats (`o`, `f`, `F`) |
| `src/help.rs` | Aide intégrée plein écran (`F1`), table unique des raccourcis et filtrage (`/`) |
| `src/viewer.rs` | Visionneuse de cellule en grand (`v`), indentation JSON, détection XML, copie OSC 52 |
| `src/export.rs` | Export des résultats (CSV, TSV, JSON, Markdown) et copie presse-papier (OSC 52) |
| `src/import.rs` | Import de données CSV / TSV / texte en streaming (`I`, aperçu 5 lignes, `COPY … FROM STDIN` transactionnel) |
| `src/maintenance.rs` | Outil « Maintenance » (`M` : `VACUUM`, `ANALYZE`, `REINDEX`, `CLUSTER`, `REFRESH MATERIALIZED VIEW`, options versionnées PG, aperçu SQL, journal `NOTICE`/`INFO`) |
| `src/files.rs` | Ouverture et enregistrement de fichiers SQL (`Ctrl+O`, `Ctrl+S`, `Alt+S`, complétion de chemin, suivi `*`) |
| `src/format.rs` | Formateur SQL PostgreSQL idempotent (`Alt+F`, réutilise le tokenizer de `highlight.rs`) |
| `src/insert.rs` | Formulaire et requête paramétrée d'insertion de lignes dans la grille |
| `src/explain.rs` | Plan d'exécution PostgreSQL (`F7` / `F8`, parsing JSON, temps exclusifs, panneau arborescent) |
| `src/history.rs` | Historique des requêtes (persistance JSONL et panneau `F3`) |
| `src/theme.rs` | Thèmes de couleurs (`theme.toml`, `F12`, table de correspondance appliquée au tampon avant affichage) |
| `src/prefs.rs` | Écran de préférences `F11` (thème, `max_rows`, `statement_timeout`, `lock_timeout`, souris, écriture `toml_edit`) |
| `src/mouse.rs` | Souris : carte des zones cliquables remplie au dessin, double-clic ; `src/app/mouse.rs` traduit clics et molette en actions |
| `src/keymap.rs` | Raccourcis personnalisés (`keys.toml`, traduction touche tapée → touche d'origine) |
| `src/psql.rs` | Console `psql` (`P`, interface suspendue, connexion par variables `PG*`) |
| `src/macros.rs` | Macros SQL (`macros.toml`, substitution `$SELECTION$`, `Alt+M`+`1..9` / `Ctrl+Alt+1..9`, modale `Alt+0`) |
| `src/roles.rs` | Rôles serveur (arbre, propriétés, DDL) et décodage des droits (ACL) |
| `src/objects.rs` | Objets complémentaires de l'arbre (tablespaces, extensions, triggers d'événement, FDW, types, domaines, tables étrangères, partitions) : requêtes, méta-données de partitionnement et génération DDL |
| `src/objects2.rs` | Objets avancés de l'arbre (collations, configurations/dictionnaires/analyseurs/modèles FTS, publications, abonnements, serveurs étrangers, mappages utilisateurs) : requêtes et génération DDL avec masquage des mots de passe |
| `src/pager.rs` | Chargement progressif des résultats par curseur serveur (`DECLARE … NO SCROLL CURSOR`, `FETCH 1000`, `Ctrl+End`, limite `max_rows`, détection de requêtes et modale d'avertissement tri/filtre/export) |
| `src/schema_diff.rs` | Outil Schema Diff (`Ctrl+D`, modale de sélection cible, comparaison multi-catégories, diff unifié et génération du script de migration `s`) |
| `src/schema_diff_more.rs` | Schema Diff : types, domaines, politiques RLS et ordre des vues par dépendances |
| `src/script.rs` | Découpage SQL PostgreSQL (`;` hors chaînes/commentaires/dollar-quoting), exécution partielle (`Ctrl+Entrée` / sélection), résultats multiples (`[`/`]`, `Alt+PageUp`/`Alt+PageDown`) et panneau Messages (`m`) |
| `src/search.rs` | Recherche d'objets dans l'arbre (`/` et `n` / `N`) |
| `src/tabs.rs` | Onglets de requête (`QueryTab`, `TabManager`, raccourcis, barre d'onglets, routage) |
| `src/transaction.rs` | Mode transaction manuelle par onglet (`Ctrl+K`, `F9` COMMIT, `F10` ROLLBACK, connexions dédiées, machine d'états et modale de confirmation) |
| `src/stats.rs` | Statistiques d'objets et de dossiers (`S`, transposition « Statistique / Valeur ») |
| `src/depends.rs` | Dépendances (« Dépend de ») et dépendants (« Dépendants ») (`D`, décodage `deptype`, saut `Entrée` dans l'arbre) |
| `src/backup.rs` | Sauvegarde et restauration (`b` / `R`, `pg_dump`, `pg_restore`, `psql`) |
| `src/forms.rs` | Formulaires de création, renommage et suppression d'objets (`n`, `F2`, `Suppr`) avec aperçu SQL |
| `src/alter_table.rs`, `src/alter_objects.rs`, `src/alter_role.rs` | Formulaires de modification `F4` (tables/colonnes ; fonctions/vues/séquences/index ; rôles/bases/schémas) |
| `src/alter_misc.rs` | `F4` et `Suppr` des autres objets (triggers, contraintes, domaines, types, FTS, FDW, publications…) |
| `src/app/alter.rs` | Branchement de `F4` dans l'application (chargement, exécution, rafraîchissement) |
| `src/servers.rs` | Gestion des serveurs (`A`, `E`, `Suppr`), test de connexion (`Ctrl+T`) et persistance `toml_edit` (`.bak`) |
| `src/server_meta.rs` | Parsing/validation de couleur serveur, habillage visuel (arbre, onglets, éditeur) et garde-fou lecture seule |
| `src/grant.rs` | Assistant `GRANT` / `REVOKE` (`G`, bénéficiaire filtrable, privilèges, `WITH GRANT OPTION`, `CASCADE`, `ALTER DEFAULT PRIVILEGES`) |
| `src/db.rs` | Connexion et requêtes (`tokio-postgres`) |
| `src/ddl.rs` | Génération du DDL complet d'une table |
| `src/config.rs` | Liste des serveurs |
| `src/auth.rs` | Résolution du mot de passe (`.pgpass`, `PGPASSWORD`), cache session PG/SSH et modale masquée (`●`) |
| `src/ssh.rs` | Tunnel SSH par serveur (`russh`, `direct-tcpip`), vérification `~/.ssh/known_hosts`, modale d'empreinte SHA256 et pool de tunnels |
| `src/tls.rs` | Connexion chiffrée (rustls) |
| `src/templates.rs` | Moteur de templates compatible pgAdmin |
| `templates/` | Templates SQL, classés par version |
| `templates/complete/` | Requête catalogue pour l'autocomplétion SQL (`objects.sql`) |
| `templates/ddl/` | Requêtes catalogue versionnées pour le DDL des tables |
| `templates/depends/` | Requêtes versionnées (`default`, `11_plus`) pour `pg_depend`, `pg_shdepend` et `pg_rewrite` (adaptées de pgAdmin4) |
| `templates/erd/` | Requêtes versionnées (`default`, `10_plus`) pour les tables, colonnes (PK/FK/NOT NULL) et clés étrangères du diagramme ERD |
| `templates/forms/` | Templates SQL versionnés pour les formulaires (`create.sql`, `update.sql`, `delete.sql`, `signature.sql`) |
| `templates/maintenance/` | Templates SQL versionnés (`default`, `11_plus`) pour l'outil Maintenance (`command.sql`, adapté de pgAdmin4) |
| `templates/objects/` | Requêtes catalogue versionnées (`default`, `10_plus` à `17_plus`) pour le DDL des objets de l'arbre (extensions, tablespaces, triggers d'événement, FDW, serveurs étrangers, mappages utilisateurs, types, domaines, tables étrangères, partitions, collations, objets FTS, publications, abonnements) |
| `templates/properties/` | Une requête de propriétés par type d'objet |
| `templates/roles/` | Requêtes versionnées pour les rôles (`nodes`, `properties`, `memberships`, `variables`) et droits (`grants`) |
| `templates/search/` | Requête catalogue pour la recherche d'objets dans l'arbre |
| `templates/stats/` | Requêtes statistiques versionnées par type d'objet (adaptées de pgAdmin4) |

### Où ajouter une nouvelle fonctionnalité

1. Écrire la logique et le rendu dans un nouveau module `src/<nom>.rs`.
2. Ajouter le champ dans `App` (`src/app/mod.rs`).
3. Ouvrir l'outil depuis `src/app/tools.rs`.
4. Router ses touches dans `src/app/keys.rs` (chaîne des modales de `on_key`, en respectant l'ordre de priorité).
5. Traiter ses résultats de tâche de fond dans `src/app/jobs.rs` (`on_done`).
6. Appeler son `draw` dans `src/ui.rs`.

## DDL complet d'une table

Appuyer sur `s` sur un nœud **Table** dans l'arbre ouvre son script SQL complet dans l'éditeur (comme l'onglet « SQL » de pgAdmin4), sans passer par `pg_dump` :

- `CREATE [UNLOGGED] TABLE` avec colonnes (type, `COLLATE`, `NOT NULL`, `DEFAULT`, `SERIAL` / `IDENTITY` avec options de séquence, colonnes générées `STORED`/`VIRTUAL`), contraintes locales (`PRIMARY KEY`, `UNIQUE`, `FOREIGN KEY` avec `ON UPDATE` / `ON DELETE`, `CHECK`, `EXCLUDE`), héritage (`INHERITS`), partitionnement (`PARTITION BY`), méthode d'accès (`USING`), options (`WITH`), `TABLESPACE`.
- `ALTER TABLE ... OWNER TO`.
- `COMMENT ON TABLE`, `COMMENT ON COLUMN`, `COMMENT ON CONSTRAINT`, `COMMENT ON INDEX`, `COMMENT ON TRIGGER`, `COMMENT ON POLICY`, `COMMENT ON RULE`, `COMMENT ON STATISTICS`.
- Privilèges (`GRANT` / `REVOKE`) au niveau table et colonne.
- `CREATE INDEX` (hors index générés par les contraintes) et `CREATE TRIGGER` (avec état désactivé / replica / always).
- Sécurité au niveau des lignes (`ALTER TABLE ... ENABLE` / `FORCE ROW LEVEL SECURITY`) et politiques (`CREATE POLICY` avec `AS PERMISSIVE` / `RESTRICTIVE`, `FOR`, `TO`, `USING`, `WITH CHECK`, PG 9.5+).
- Règles de réécriture (`CREATE RULE`, hors règle système `_RETURN`, avec état désactivé / replica / always).
- Statistiques étendues (`CREATE STATISTICS`, `OWNER TO`, `SET STATISTICS`, PG 10+).
- Partitions et sous-partitions (`CREATE TABLE ... PARTITION OF ...`) si la table est partitionnée.

Les requêtes catalogue se trouvent dans `templates/ddl/` (`default`, `9.5_plus`, `10_plus`, `12_plus`, `13_plus`).

## Templates SQL

- Même principe que pgAdmin : `templates/<objet>/<version>/<fichier>.sql`.
- Dossiers de version : `default`, `9.5_plus`, `10_plus`, … `18_plus`.
- Le plus récent compatible avec le serveur est choisi.
- Filtres disponibles : `qtIdent`, `qtLiteral`, `qtTypeIdent`, `hasAny`, et `_()`.
- Autre dossier de templates : variable `PGADMIN4_TUI_TEMPLATES`.

Les templates de `templates/dashboard/` viennent de pgAdmin4, sans modification.
Leur licence (PostgreSQL License) est dans `NOTICE`.

## Objets de l'arbre du navigateur

L'arbre suit l'organisation de pgAdmin4 à tous les niveaux :

- **Niveau serveur** :
  - **Bases de données**
  - **Rôles** (Login / Group)
  - **Tablespaces** : propriétés (`p`), DDL (`s` : `CREATE TABLESPACE … OWNER … LOCATION …`, `ALTER TABLESPACE … SET`, commentaire, privilèges), dépendances (`D`).
- **Niveau base** :
  - **Schémas**
  - **Extensions** : propriétés (`p`), DDL (`s` : `CREATE EXTENSION … SCHEMA … VERSION …`), dépendances (`D`).
  - **Triggers d'événement** : propriétés (`p`), DDL (`s` : `CREATE EVENT TRIGGER … ON … WHEN TAG IN (…) EXECUTE FUNCTION …`, état `DISABLE`/`ENABLE REPLICA`/`ENABLE ALWAYS`), dépendances (`D`).
  - **Wrappers FDW** (*Foreign Data Wrappers*) : propriétés (`p`), DDL (`s` : `CREATE FOREIGN DATA WRAPPER … HANDLER … VALIDATOR … OPTIONS …`), dépendances (`D`), dépliable vers :
    - **Serveurs étrangers** : propriétés (`p`), DDL (`s` : `CREATE SERVER … TYPE … VERSION … FOREIGN DATA WRAPPER … OPTIONS …`), dépendances (`D`), dépliable vers :
      - **Mappages utilisateurs** : propriétés (`p`), DDL (`s` : `CREATE USER MAPPING FOR … SERVER … OPTIONS …`), dépendances (`D`) ; l'option `password` est systématiquement masquée (`********`) dans les propriétés et le DDL.
  - **Publications** (PG 10+) : propriétés (`p`), DDL (`s` : `CREATE PUBLICATION … FOR ALL TABLES / FOR TABLE … [WHERE (…)] / FOR TABLES IN SCHEMA … WITH (publish = …)`), dépendances (`D`).
  - **Abonnements** (PG 10+) : propriétés (`p`), DDL (`s` : `CREATE SUBSCRIPTION … CONNECTION '…' PUBLICATION … WITH (…)`), dépendances (`D`) ; le mot de passe de la chaîne de connexion est systématiquement masqué (`********`). Note : la lecture de `pg_subscription` requiert les privilèges superutilisateur dans PostgreSQL.
- **Niveau schéma** :
  - **Tables** : les partitions (PG 10+) ne sont plus listées au premier niveau dans « Tables », comme dans pgAdmin4.
  - **Tables étrangères** : aperçu `SELECT` (`Entrée`), colonnes dépliables, propriétés (`p`), DDL (`s` : `CREATE FOREIGN TABLE … SERVER … OPTIONS …`, contraintes, héritage, propriétaire, commentaire), dépendances (`D`).
  - **Vues**, **Vues matérialisées**, **Fonctions**, **Séquences**.
  - **Types** (composite, enum, range, base) : propriétés (`p`), DDL (`s` : `CREATE TYPE … AS (…)`, `AS ENUM (…)`, `AS RANGE (…)`), dépendances (`D`).
  - **Domaines** : propriétés (`p`), DDL (`s` : `CREATE DOMAIN … COLLATE … DEFAULT … NOT NULL CONSTRAINT … CHECK (…)`), dépendances (`D`).
  - **Collations** : propriétés (`p`, versionnées PG 9.5 → 17+), DDL (`s` : `CREATE COLLATION … (PROVIDER = …, LOCALE/LC_COLLATE/LC_CTYPE, DETERMINISTIC, RULES, VERSION)`), dépendances (`D`).
  - **Configurations FTS** : propriétés (`p`), DDL (`s` : `CREATE TEXT SEARCH CONFIGURATION … PARSER = …` suivi des `ALTER TEXT SEARCH CONFIGURATION … ADD MAPPING FOR … WITH …`), dépendances (`D`).
  - **Dictionnaires FTS** : propriétés (`p`), DDL (`s` : `CREATE TEXT SEARCH DICTIONARY … (TEMPLATE = …, …)`), dépendances (`D`).
  - **Analyseurs FTS** : propriétés (`p`), DDL (`s` : `CREATE TEXT SEARCH PARSER … (START, GETTOKEN, END, LEXTYPES, HEADLINE)`), dépendances (`D`).
  - **Modèles FTS** : propriétés (`p`), DDL (`s` : `CREATE TEXT SEARCH TEMPLATE … (INIT, LEXIZE)`), dépendances (`D`).
- **Sous une table** :
  - **Colonnes**, **Index**, **Contraintes**, **Triggers**.
  - **Partitions** (uniquement sous les tables partitionnées `relkind = 'p'`, PG 10+) : chaque partition est un nœud de table affichant sa borne `FOR VALUES …` en libellé secondaire discret, avec aperçu `Entrée`, propriétés (`p`), DDL (`s` : `CREATE TABLE … PARTITION OF … FOR VALUES …`), statistiques (`S`), dépendances (`D`) et sous-dossiers dépliables (y compris sous-partitions récursives).

La recherche d'objets (`/`) indexe l'ensemble de ces objets (y compris collations, objets FTS, publications, abonnements si le rôle dispose du droit de lecture sur `pg_subscription`, serveurs étrangers, mappages utilisateurs, partitions, tables étrangères, types, domaines, extensions, triggers d'événement, FDW et tablespaces), et la vue **Dépendances (`D`)** permet de consulter leurs dépendances et de sauter directement (`Entrée`) vers ces objets dans l'arbre.

## Limites actuelles

- Une seule requête (ou un seul script) en cours à la fois par onglet (pas d'exécution concurrente dans le même onglet ; les scripts multi-instructions s'exécutent séquentiellement).
- Chargement progressif plafonné par sécurité à `max_rows` (200 000 lignes par défaut dans `config.toml`) pour une instruction unique `SELECT`/`WITH`/`VALUES`/`TABLE` en auto-commit ; les scripts multi-instructions, requêtes non `SELECT` et le mode transaction manuelle restent limités à 10 000 lignes par jeu de résultats.
- La lecture des **Abonnements** (`pg_catalog.pg_subscription`) dépend des privilèges PostgreSQL (réservée au superutilisateur par défaut).

## Licence

- Licence PostgreSQL : voir le fichier `LICENSE`.
- Une partie des templates SQL vient de pgAdmin 4 (même licence) : voir le fichier `NOTICE`.
