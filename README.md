# pgadmin4-tui

Client PostgreSQL en mode terminal (TUI), écrit en Rust, inspiré de pgAdmin4.

## Lancer

```bash
cargo run
```

Au premier lancement, un fichier de config d'exemple est créé :

- `~/.config/pgadmin4-tui/config.toml`

```toml
[[servers]]
name = "local"
host = "localhost"
port = 5432
user = "postgres"
password = "postgres"   # optionnel, sinon PGPASSWORD
dbname = "postgres"
```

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

## Touches

| Touche | Action |
|---|---|
| `Tab` | Changer de zone (arbre → requête → résultats) |
| `→` / `←` | Déplier / replier un nœud (arbre) · déplacer le curseur de cellule (résultats) |
| `e` dans les résultats | Éditer la cellule sélectionnée (`Entrée` valide, `Ctrl+N` met `NULL`, `Échap` annule) |
| `D` dans les résultats | Supprimer la ligne sélectionnée après confirmation (`o` / `n`) |
| `Entrée` sur une table, vue ou séquence | Aperçu des 100 premières lignes |
| `Entrée` sur une fonction, un index, une contrainte, un trigger | Définition SQL dans l'éditeur |
| `s` sur une table ou une vue | DDL complet (table) ou définition SQL (vue) dans l'éditeur |
| `p` sur n'importe quel objet | Propriétés (liste « Propriété / Valeur ») |
| `c` sur une table ou une vue | Colonnes en détail |
| `d` | Ouvrir / fermer le tableau de bord |
| `1` à `5` | Onglet du tableau de bord (activité, verrous, tx préparées, configuration, réplication) |
| `F5` | Exécuter la requête |
| `F3` | Ouvrir / fermer l'historique des requêtes (`/` filtrer, `Entrée` recharger, `Échap` fermer) |
| `Échap` | Annuler la requête en cours, sinon quitter l'éditeur |
| `q` / `Ctrl+C` | Quitter |

## Édition des données

Comme dans la grille de données de pgAdmin4, les cellules d'une table peuvent être modifiées directement depuis la zone **Résultats** :

- L'édition n'est activée que pour l'aperçu d'une **table** (`Entrée` sur une table dans l'arbre) possédant une **clé primaire** (simple ou composite). Le titre de la zone résultats affiche alors `· modifiable`.
- Pour tout autre résultat (requête libre exécutée via `F5`, vue, propriétés, tableau de bord ou table sans clé primaire), la barre d'état indique pourquoi l'édition est indisponible.
- `←` / `→` (ou `h` / `l`) déplacent le curseur de cellule et font défiler les colonnes horizontalement.
- `e` ouvre la zone de saisie sur la cellule courante : `Entrée` exécute un `UPDATE` paramétré en tâche de fond et rafraîchit la ligne, `Ctrl+N` passe la valeur à `NULL` (`Retour arrière` permet de repasser à une chaîne vide), `Échap` annule.
- `D` (majuscule) demande confirmation (`o` / `n`) puis exécute un `DELETE` paramétré en tâche de fond.
- Aucune valeur n'est concaténée dans le SQL : tous les paramètres sont transmis en mode paramétré et les identifiants sont quotés (`quote_ident` / `qtIdent`).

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

## Structure

| Fichier | Rôle |
|---|---|
| `src/main.rs` | Boucle principale |
| `src/app.rs` | État, arbre, touches |
| `src/ui.rs` | Affichage |
| `src/dashboard.rs` | Tableau de bord (templates pgAdmin) |
| `src/edit.rs` | Curseur de cellule, édition et suppression dans la grille |
| `src/history.rs` | Historique des requêtes (persistance JSONL et panneau `F3`) |
| `src/db.rs` | Connexion et requêtes (`tokio-postgres`) |
| `src/ddl.rs` | Génération du DDL complet d'une table |
| `src/config.rs` | Liste des serveurs |
| `src/tls.rs` | Connexion chiffrée (rustls) |
| `src/templates.rs` | Moteur de templates compatible pgAdmin |
| `templates/` | Templates SQL, classés par version |
| `templates/ddl/` | Requêtes catalogue versionnées pour le DDL des tables |
| `templates/properties/` | Une requête de propriétés par type d'objet |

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

## Limites actuelles

- Une seule requête à la fois.
- Résultats limités à 10 000 lignes.
- Objets de l'arbre : tables, vues, vues matérialisées, fonctions, séquences ;
  sous une table : colonnes, index, contraintes, triggers.
- Pas encore : types, domaines, extensions, rôles, tablespaces.
