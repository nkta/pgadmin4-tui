//! Chargement de la liste des serveurs depuis `~/.config/pgadmin4-tui/config.toml`.

use std::path::PathBuf;

use crate::tls::SslMode;

use anyhow::{Context, Result};
use serde::Deserialize;

const EXAMPLE: &str = r#"# Liste des serveurs PostgreSQL affichés dans l'arbre.
# Dupliquer le bloc [[servers]] pour en ajouter.
# Limite de sécurité du chargement progressif (lignes par requête SELECT, défaut : 200000) :
# max_rows = 200000

[[servers]]
name = "local"
# group = "Production"                      # groupe de serveurs dans l'arbre (facultatif)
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
# Tunnel SSH (facultatif, style onglet « SSH Tunnel » de pgAdmin4) :
# ssh_host = "bastion.exemple.fr"           # hôte SSH (active le tunnel si renseigné)
# ssh_port = 22                             # port SSH (défaut : 22)
# ssh_user = "ubuntu"                       # utilisateur SSH (sinon : $USER)
# ssh_key = "~/.ssh/id_ed25519"             # clé privée SSH (~ accepté) ; agent SSH essayé en premier
# ssh_key_passphrase = "..."                # déconseillé : préférer ssh-agent ou la saisie à la connexion
# ssh_password = "..."                      # déconseillé : sinon demandé à la connexion
# Mot de passe fourni par une commande (jeton IAM RDS, Secrets Manager, gestionnaire de mots de passe…) :
# password_command = "aws rds generate-db-auth-token --hostname mabase.xxxx.rds.amazonaws.com --port 5432 --username app --region eu-west-3"
# Tunnel AWS SSM (sans bastion SSH ; demande l'AWS CLI et le session-manager-plugin) :
# ssm_target = "i-0123456789abcdef0"        # instance EC2 joignable par SSM (active le tunnel)
# ssm_region = "eu-west-3"                  # facultatif : sinon région du profil AWS
# ssm_profile = "prod"                      # facultatif : profil AWS (~/.aws/config)
"#;

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub name: String,
    /// Groupe de serveurs dans l'arbre (facultatif).
    #[serde(default)]
    pub group: Option<String>,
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
    /// Hôte du serveur bastion SSH (si renseigné, active le tunnel SSH pour ce serveur).
    #[serde(default)]
    pub ssh_host: Option<String>,
    /// Port du serveur SSH (défaut : 22).
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    /// Nom d'utilisateur SSH (sinon : `$USER` ou l'utilisateur PostgreSQL).
    #[serde(default)]
    pub ssh_user: Option<String>,
    /// Chemin vers la clé privée SSH (`~` accepté).
    #[serde(default)]
    pub ssh_key: Option<PathBuf>,
    /// Mot de passe SSH en clair (déconseillé ; sinon demandé via la modale).
    #[serde(default)]
    pub ssh_password: Option<String>,
    /// Passphrase de la clé privée SSH (déconseillé ; sinon demandée via la modale).
    #[serde(default)]
    pub ssh_key_passphrase: Option<String>,
    /// Commande shell qui écrit le mot de passe sur sa sortie (première ligne), ex. jeton IAM RDS.
    #[serde(default)]
    pub password_command: Option<String>,
    /// Instance cible d'un tunnel AWS SSM (`aws ssm start-session`), à la place d'un tunnel SSH.
    #[serde(default)]
    pub ssm_target: Option<String>,
    /// Région AWS du tunnel SSM (facultatif).
    #[serde(default)]
    pub ssm_region: Option<String>,
    /// Profil AWS du tunnel SSM (facultatif).
    #[serde(default)]
    pub ssm_profile: Option<String>,
}

impl Server {
    #[allow(dead_code)]
    pub fn password(&self) -> Option<String> {
        crate::auth::resolve_password(self, &self.dbname, None).password
    }

    /// Indique si ce serveur passe par un tunnel SSH.
    pub fn has_ssh(&self) -> bool {
        self.ssh_host.as_deref().is_some_and(|h| !h.trim().is_empty())
    }

    /// Indique si ce serveur passe par un tunnel AWS SSM.
    pub fn has_ssm(&self) -> bool {
        self.ssm_target.as_deref().is_some_and(|t| !t.trim().is_empty())
    }

    /// Indique si ce serveur passe par un tunnel (SSH ou SSM) : connexion via `127.0.0.1`.
    pub fn has_tunnel(&self) -> bool {
        self.has_ssh() || self.has_ssm()
    }

    /// Résumé du tunnel pour l'affichage : « SSH user@hôte » ou « SSM i-… ».
    pub fn tunnel_summary(&self) -> Option<String> {
        if let Some(s) = self.ssh_summary() {
            return Some(format!("SSH {s}"));
        }
        self.ssm_target
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| format!("SSM {t}"))
    }

    /// Commande de mot de passe renseignée (non vide).
    pub fn password_command(&self) -> Option<&str> {
        self.password_command.as_deref().map(str::trim).filter(|c| !c.is_empty())
    }

    /// Utilisateur SSH effectif : `ssh_user`, sinon `$USER`/`$USERNAME`, sinon `self.user`.
    pub fn effective_ssh_user(&self) -> String {
        if let Some(u) = self.ssh_user.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return u.to_string();
        }
        if let Ok(u) = std::env::var("USER").or_else(|_| std::env::var("USERNAME")) {
            let trimmed = u.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        self.user.clone()
    }

    /// Résumé court `user@hôte` pour l'affichage (« via SSH user@hôte »).
    pub fn ssh_summary(&self) -> Option<String> {
        let host = self.ssh_host.as_deref()?.trim();
        if host.is_empty() {
            return None;
        }
        Some(format!("{}@{host}", self.effective_ssh_user()))
    }
}

fn default_port() -> u16 {
    5432
}

pub(crate) fn default_ssh_port() -> u16 {
    22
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
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("lecture de {}", path.display()))?;
    let _ = crate::pager::parse_max_rows(&text)
        .with_context(|| format!("syntaxe de {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("syntaxe de {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_server_sans_ssh_defaut_port_22() {
        let cfg: Config = toml::from_str(
            r#"
[[servers]]
name = "local"
host = "localhost"
user = "postgres"
"#,
        )
        .unwrap();
        assert_eq!(cfg.servers.len(), 1);
        let s = &cfg.servers[0];
        assert!(!s.has_ssh());
        assert_eq!(s.ssh_host, None);
        assert_eq!(s.ssh_port, 22);
        assert_eq!(s.ssh_user, None);
        assert_eq!(s.ssh_key, None);
        assert_eq!(s.ssh_password, None);
        assert_eq!(s.ssh_key_passphrase, None);
        assert_eq!(s.ssh_summary(), None);
    }

    #[test]
    fn parse_server_avec_ssh_complet() {
        let cfg: Config = toml::from_str(
            r#"
[[servers]]
name = "prod"
host = "pg-interne.lan"
port = 5432
user = "admin"
dbname = "ventes"
ssh_host = "bastion.exemple.fr"
ssh_port = 2222
ssh_user = "deploy"
ssh_key = "~/.ssh/id_ed25519"
ssh_password = "secret"
ssh_key_passphrase = "phrase"
"#,
        )
        .unwrap();
        let s = &cfg.servers[0];
        assert!(s.has_ssh());
        assert_eq!(s.ssh_host.as_deref(), Some("bastion.exemple.fr"));
        assert_eq!(s.ssh_port, 2222);
        assert_eq!(s.ssh_user.as_deref(), Some("deploy"));
        assert_eq!(s.ssh_key, Some(PathBuf::from("~/.ssh/id_ed25519")));
        assert_eq!(s.ssh_password.as_deref(), Some("secret"));
        assert_eq!(s.ssh_key_passphrase.as_deref(), Some("phrase"));
        assert_eq!(s.ssh_summary().as_deref(), Some("deploy@bastion.exemple.fr"));
    }

    #[test]
    fn parse_server_ssh_port_par_defaut() {
        let cfg: Config = toml::from_str(
            r#"
[[servers]]
name = "staging"
host = "10.0.0.5"
user = "pg"
ssh_host = "jump.exemple.fr"
ssh_user = "ops"
"#,
        )
        .unwrap();
        let s = &cfg.servers[0];
        assert!(s.has_ssh());
        assert_eq!(s.ssh_port, 22);
        assert_eq!(s.ssh_summary().as_deref(), Some("ops@jump.exemple.fr"));
    }

    #[test]
    fn parse_server_ssh_host_vide_desactive() {
        let cfg: Config = toml::from_str(
            r#"
[[servers]]
name = "vide"
host = "localhost"
user = "postgres"
ssh_host = "   "
"#,
        )
        .unwrap();
        assert!(!cfg.servers[0].has_ssh());
        assert_eq!(cfg.servers[0].ssh_summary(), None);
    }

    #[test]
    fn example_config_est_valide() {
        let cfg: Config = toml::from_str(EXAMPLE).unwrap();
        assert_eq!(cfg.servers.len(), 1);
        assert_eq!(cfg.servers[0].name, "local");
        assert!(!cfg.servers[0].has_ssh());
    }
}
