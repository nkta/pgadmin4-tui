//! Chargement de la liste des serveurs depuis `~/.config/pgadmin4-tui/config.toml`.

use std::path::PathBuf;

use crate::tls::SslMode;

use anyhow::{Context, Result};
use serde::Deserialize;

const EXAMPLE: &str = r#"# Liste des serveurs PostgreSQL affichés dans l'arbre.
# Dupliquer le bloc [[servers]] pour en ajouter.

[[servers]]
name = "local"
host = "localhost"
port = 5432
user = "postgres"
# password = "postgres"   # facultatif : sinon ~/.pgpass, PGPASSWORD, ou demandé à la connexion
dbname = "postgres"
# Chiffrement, comme libpq : disable, prefer (défaut), require, verify-ca, verify-full.
# sslmode = "verify-full"
# sslrootcert = "~/.postgresql/root.crt"   # CA de confiance (sinon : celles du système)
# sslcert = "~/.postgresql/postgresql.crt" # certificat client (facultatif)
# sslkey = "~/.postgresql/postgresql.key"
# pg_bin_dir = "/usr/lib/postgresql/17/bin" # dossier de pg_dump / pg_restore / psql (facultatif)
# color = "red"                             # couleur visuelle : nom (red, green, orange…) ou #RRGGBB
# read_only = false                         # true : session en lecture seule et écritures bloquées
"#;

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    #[serde(default = "default_db")]
    pub dbname: String,
    #[serde(default)]
    pub sslmode: SslMode,
    pub sslrootcert: Option<PathBuf>,
    pub sslcert: Option<PathBuf>,
    pub sslkey: Option<PathBuf>,
    /// Dossier contenant `pg_dump`, `pg_restore` et `psql` (sinon : recherche dans `PATH`).
    pub pg_bin_dir: Option<PathBuf>,
    /// Couleur visuelle du serveur dans l'arbre, les onglets et l'éditeur (nom ou `#RRGGBB`).
    #[serde(default)]
    pub color: Option<String>,
    /// Mode lecture seule : ouvre la session avec `default_transaction_read_only = on`
    /// et bloque les actions d'écriture dans l'interface.
    #[serde(default)]
    pub read_only: bool,
}

impl Server {
    #[allow(dead_code)]
    pub fn password(&self) -> Option<String> {
        crate::auth::resolve_password(self, &self.dbname, None).password
    }
}

fn default_port() -> u16 {
    5432
}

fn default_db() -> String {
    "postgres".into()
}

#[derive(Debug, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub servers: Vec<Server>,
}

pub fn path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pgadmin4-tui")
        .join("config.toml")
}

/// Charge la config. Crée un fichier d'exemple au premier lancement.
pub fn load() -> Result<Config> {
    let path = path();
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, EXAMPLE)?;
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("lecture de {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("syntaxe de {}", path.display()))
}
