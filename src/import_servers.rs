//! Import des serveurs exportés par pgAdmin 4 (`servers.json`).
//!
//! pgAdmin exporte avec « Outils › Importer/Exporter des serveurs » ou
//! `setup.py dump-servers servers.json`. Format :
//! `{"Servers": {"1": {"Name": …, "Host": …, "Port": …, …}}}`.
//! Les mots de passe ne sont jamais exportés par pgAdmin : ils seront demandés
//! à la connexion (ou lus dans `~/.pgpass`).

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::config::{Config, Server};
use crate::tls::SslMode;

/// Serveur lu dans le fichier, avec ses remarques (options ignorées…).
#[derive(Debug)]
pub struct Imported {
    pub server: Server,
    pub notes: Vec<String>,
}

/// Bilan d'un import.
#[derive(Debug, Default)]
pub struct Report {
    pub added: Vec<String>,
    /// Serveurs non ajoutés (nom déjà présent…), avec la raison.
    pub skipped: Vec<String>,
    /// Remarques par serveur ajouté.
    pub notes: Vec<String>,
}

fn text(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn number(v: &Value, key: &str) -> Option<u16> {
    match v.get(key)? {
        Value::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn flag(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => matches!(s.trim(), "1" | "true" | "True"),
        _ => false,
    }
}

/// Valeur de l'entrée ou de `ConnectionParameters` (pgAdmin ≥ 7 y range sslmode, etc.).
fn param(v: &Value, key: &str, legacy: &str) -> Option<String> {
    v.get("ConnectionParameters").and_then(|p| text(p, key)).or_else(|| text(v, legacy))
}

fn ssl_mode(s: &str, notes: &mut Vec<String>) -> SslMode {
    match s {
        "disable" => SslMode::Disable,
        "prefer" => SslMode::Prefer,
        "require" => SslMode::Require,
        "verify-ca" => SslMode::VerifyCa,
        "verify-full" => SslMode::VerifyFull,
        "allow" => {
            notes.push("sslmode « allow » remplacé par « prefer »".into());
            SslMode::Prefer
        }
        other => {
            notes.push(format!("sslmode « {other} » inconnu : « prefer » utilisé"));
            SslMode::Prefer
        }
    }
}

/// Chemin de fichier : ceux de l'espace de stockage pgAdmin (`<STORAGE_DIR>/…`) ne
/// sont pas utilisables tels quels.
fn file(v: Option<String>, what: &str, notes: &mut Vec<String>) -> Option<std::path::PathBuf> {
    let p = v?;
    if p.starts_with('<') || p.starts_with('$') {
        notes.push(format!("{what} « {p} » : chemin de l'espace pgAdmin, à corriger à la main"));
    }
    Some(p.into())
}

/// Couleur de fond pgAdmin (`#RRGGBB`) → couleur du serveur dans l'arbre.
fn color(v: &Value) -> Option<String> {
    let c = text(v, "BGColor")?;
    let hex = c.strip_prefix('#')?;
    (hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| c.to_lowercase())
}

/// Convertit une entrée de `Servers`.
fn server(entry: &Value) -> Result<Imported> {
    let mut notes = Vec::new();
    let name = text(entry, "Name").context("serveur sans « Name »")?;
    let host = text(entry, "Host")
        .or_else(|| text(entry, "HostAddr"))
        .with_context(|| format!("« {name} » : ni « Host » ni « HostAddr »"))?;
    // pgAdmin range tout serveur dans un groupe : « Servers » est celui par défaut.
    let group = text(entry, "Group").filter(|g| g != "Servers");
    let sslmode =
        param(entry, "sslmode", "SSLMode").map(|s| ssl_mode(&s, &mut notes)).unwrap_or_default();
    let sslrootcert = file(param(entry, "sslrootcert", "SSLRootCert"), "sslrootcert", &mut notes);
    let sslcert = file(param(entry, "sslcert", "SSLCert"), "sslcert", &mut notes);
    let sslkey = file(param(entry, "sslkey", "SSLKey"), "sslkey", &mut notes);
    if let Some(pf) = param(entry, "passfile", "PassFile") {
        notes.push(format!(
            "passfile « {pf} » ignoré : utiliser ~/.pgpass ou PGPASSFILE (le mot de passe sera demandé sinon)"
        ));
    }
    if text(entry, "Service").is_some() {
        notes.push("« Service » (pg_service.conf) non géré : hôte et port utilisés".into());
    }
    let (mut ssh_host, mut ssh_user, mut ssh_key) = (None, None, None);
    let mut ssh_port = crate::config::default_ssh_port();
    if flag(entry, "UseSSHTunnel") {
        ssh_host = text(entry, "TunnelHost");
        if ssh_host.is_none() {
            notes.push("tunnel SSH activé sans « TunnelHost » : ignoré".into());
        }
        ssh_port = number(entry, "TunnelPort").unwrap_or(ssh_port);
        ssh_user = text(entry, "TunnelUsername");
        // TunnelAuthentication : 0 = mot de passe, 1 = clé.
        if flag(entry, "TunnelAuthentication") || text(entry, "TunnelIdentityFile").is_some() {
            ssh_key = file(text(entry, "TunnelIdentityFile"), "clé SSH", &mut notes);
        }
    }
    let server = Server {
        name,
        group,
        host,
        port: number(entry, "Port").unwrap_or(5432),
        user: text(entry, "Username").unwrap_or_else(|| "postgres".into()),
        password: None,
        dbname: text(entry, "MaintenanceDB").unwrap_or_else(|| "postgres".into()),
        sslmode,
        sslrootcert,
        sslcert,
        sslkey,
        pg_bin_dir: None,
        color: color(entry),
        read_only: false,
        ssh_host,
        ssh_port,
        ssh_user,
        ssh_key,
        ssh_password: None,
        ssh_key_passphrase: None,
        password_command: None,
        ssm_target: None,
        ssm_region: None,
        ssm_profile: None,
    };
    Ok(Imported { server, notes })
}

/// Lit le contenu d'un `servers.json`, dans l'ordre des clés (« 1 », « 2 », …).
/// Une entrée illisible n'arrête pas l'import : elle est renvoyée en erreur.
pub fn parse(json: &str) -> Result<Vec<Result<Imported>>> {
    let root: Value = serde_json::from_str(json).context("JSON invalide")?;
    let Some(servers) = root.get("Servers").and_then(Value::as_object) else {
        bail!("clé « Servers » absente : ce n'est pas un export de serveurs pgAdmin");
    };
    let mut entries: Vec<(&String, &Value)> = servers.iter().collect();
    entries.sort_by_key(|(k, _)| (k.parse::<u64>().unwrap_or(u64::MAX), k.to_string()));
    Ok(entries.into_iter().map(|(_, v)| server(v)).collect())
}

/// Ajoute à `config_path` les serveurs de `json_path` dont le nom est nouveau.
/// La config est sauvegardée en `.bak` avant écriture.
pub fn import_file(config_path: &Path, json_path: &Path) -> Result<Report> {
    let json = std::fs::read_to_string(json_path)
        .with_context(|| format!("lecture de {}", json_path.display()))?;
    let existing: Config = match std::fs::read_to_string(config_path) {
        Ok(t) => {
            toml::from_str(&t).with_context(|| format!("syntaxe de {}", config_path.display()))?
        }
        Err(_) => Config::default(),
    };
    let mut names: Vec<String> = existing.servers.iter().map(|s| s.name.clone()).collect();
    let mut report = Report::default();
    let mut to_add = Vec::new();
    for item in parse(&json)? {
        match item {
            Err(e) => report.skipped.push(format!("{e:#}")),
            Ok(imp) if names.contains(&imp.server.name) => {
                report.skipped.push(format!("« {} » : nom déjà présent", imp.server.name));
            }
            Ok(imp) => {
                names.push(imp.server.name.clone());
                report.added.push(imp.server.name.clone());
                report
                    .notes
                    .extend(imp.notes.iter().map(|n| format!("« {} » : {n}", imp.server.name)));
                to_add.push(imp.server);
            }
        }
    }
    if !to_add.is_empty() {
        crate::servers::save_add_servers(config_path, &to_add)?;
    }
    Ok(report)
}

impl Report {
    /// Bilan lisible, une information par ligne.
    pub fn render(&self, config_path: &Path) -> String {
        let mut out =
            format!("{} serveur(s) ajouté(s) dans {}\n", self.added.len(), config_path.display());
        for n in &self.added {
            out.push_str(&format!("  + {n}\n"));
        }
        if !self.skipped.is_empty() {
            out.push_str(&format!("{} ignoré(s) :\n", self.skipped.len()));
            for s in &self.skipped {
                out.push_str(&format!("  - {s}\n"));
            }
        }
        if !self.notes.is_empty() {
            out.push_str("Remarques :\n");
            for n in &self.notes {
                out.push_str(&format!("  ! {n}\n"));
            }
        }
        if !self.added.is_empty() {
            out.push_str("Mots de passe : non exportés par pgAdmin, demandés à la connexion.\n");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{
      "Servers": {
        "2": {
          "Name": "prod", "Group": "Clients", "Host": "db.exemple.fr", "Port": 6432,
          "MaintenanceDB": "app", "Username": "alice", "BGColor": "#AA3300",
          "ConnectionParameters": {"sslmode": "verify-full", "sslrootcert": "/etc/ssl/ca.pem",
                                   "passfile": "/home/a/.pgpass"},
          "UseSSHTunnel": 1, "TunnelHost": "bastion.exemple.fr", "TunnelPort": "2222",
          "TunnelUsername": "deploy", "TunnelAuthentication": 1,
          "TunnelIdentityFile": "<STORAGE_DIR>/id_rsa"
        },
        "1": {"Name": "local", "Group": "Servers", "Host": "localhost", "Port": 5432,
              "MaintenanceDB": "postgres", "Username": "postgres", "SSLMode": "allow"},
        "3": {"Group": "Servers", "Host": "x"}
      }
    }"##;

    #[test]
    fn conversion_des_champs() {
        let items = parse(SAMPLE).unwrap();
        assert_eq!(items.len(), 3);
        let local = items[0].as_ref().unwrap();
        assert_eq!(local.server.name, "local");
        assert_eq!(local.server.group, None, "groupe « Servers » = pas de groupe");
        assert_eq!(local.server.sslmode, SslMode::Prefer);
        assert!(local.notes.iter().any(|n| n.contains("allow")));
        assert!(!local.server.has_ssh());

        let prod = &items[1].as_ref().unwrap().server;
        assert_eq!(prod.group.as_deref(), Some("Clients"));
        assert_eq!((prod.host.as_str(), prod.port), ("db.exemple.fr", 6432));
        assert_eq!((prod.user.as_str(), prod.dbname.as_str()), ("alice", "app"));
        assert_eq!(prod.sslmode, SslMode::VerifyFull);
        assert_eq!(prod.sslrootcert.as_deref(), Some(Path::new("/etc/ssl/ca.pem")));
        assert_eq!(prod.color.as_deref(), Some("#aa3300"));
        assert_eq!(prod.ssh_host.as_deref(), Some("bastion.exemple.fr"));
        assert_eq!(prod.ssh_port, 2222);
        assert_eq!(prod.ssh_user.as_deref(), Some("deploy"));
        let notes = &items[1].as_ref().unwrap().notes;
        assert!(notes.iter().any(|n| n.contains("passfile")));
        assert!(notes.iter().any(|n| n.contains("STORAGE_DIR")));

        assert!(items[2].is_err(), "serveur sans nom");
    }

    #[test]
    fn fichier_qui_n_est_pas_un_export() {
        assert!(parse("{}").is_err());
        assert!(parse("pas du json").is_err());
    }

    #[test]
    fn import_dans_la_config_sans_doublon() {
        let dir = std::env::temp_dir().join(format!("pgtui-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.toml");
        std::fs::write(
            &cfg,
            "# ma config\n[[servers]]\nname = \"local\"\nhost = \"localhost\"\nuser = \"postgres\"\n",
        )
        .unwrap();
        let json = dir.join("servers.json");
        std::fs::write(&json, SAMPLE).unwrap();

        let report = import_file(&cfg, &json).unwrap();
        assert_eq!(report.added, vec!["prod".to_string()]);
        assert_eq!(report.skipped.len(), 2, "{:?}", report.skipped);
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("# ma config"));
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.servers.len(), 2);
        assert_eq!(parsed.servers[1].ssh_port, 2222);
        assert!(dir.join("config.toml.bak").exists());
        assert!(report.render(&cfg).contains("+ prod"));

        // Deuxième import : rien de nouveau.
        let again = import_file(&cfg, &json).unwrap();
        assert!(again.added.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
