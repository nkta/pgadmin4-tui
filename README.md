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
| `→` / `←` | Déplier / replier un nœud |
| `Entrée` sur une table, vue ou séquence | Aperçu des 100 premières lignes |
| `Entrée` sur une fonction, un index, une contrainte, un trigger | Définition SQL dans l'éditeur |
| `s` sur une vue | Définition SQL dans l'éditeur |
| `p` sur n'importe quel objet | Propriétés (liste « Propriété / Valeur ») |
| `c` sur une table ou une vue | Colonnes en détail |
| `d` | Ouvrir / fermer le tableau de bord |
| `1` à `5` | Onglet du tableau de bord (activité, verrous, tx préparées, configuration, réplication) |
| `F5` | Exécuter la requête |
| `Échap` | Annuler la requête en cours, sinon quitter l'éditeur |
| `q` / `Ctrl+C` | Quitter |

## Structure

| Fichier | Rôle |
|---|---|
| `src/main.rs` | Boucle principale |
| `src/app.rs` | État, arbre, touches |
| `src/ui.rs` | Affichage |
| `src/dashboard.rs` | Tableau de bord (templates pgAdmin) |
| `src/db.rs` | Connexion et requêtes (`tokio-postgres`) |
| `src/config.rs` | Liste des serveurs |
| `src/tls.rs` | Connexion chiffrée (rustls) |
| `src/templates.rs` | Moteur de templates compatible pgAdmin |
| `templates/` | Templates SQL, classés par version |
| `templates/properties/` | Une requête de propriétés par type d'objet |

## Templates SQL

- Même principe que pgAdmin : `templates/<objet>/<version>/<fichier>.sql`.
- Dossiers de version : `default`, `10_plus`, … `18_plus`.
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
