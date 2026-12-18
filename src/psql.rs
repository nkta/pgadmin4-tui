//! Console `psql` (outil « PSQL Tool » de pgAdmin4).
//!
//! `P` dans l'arbre suspend l'interface, lance `psql` dans le terminal sur la base du nœud
//! sélectionné, puis rétablit l'interface à la sortie de `psql` (`\q` ou Ctrl+D).
//!
//! Connexion uniquement par variables d'environnement libpq (comme la sauvegarde) :
//! le mot de passe n'apparaît jamais en argument. Tunnel SSH : `PGHOST`/`PGPORT` pointent sur
//! le tunnel local. Serveur en lecture seule : `PGOPTIONS=-c default_transaction_read_only=on`.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;

use crate::backup::{PgTool, build_pg_env, missing_tool_message, resolve_tool_path};
use crate::config::Server;

/// Commande externe à lancer, l'interface suspendue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Ligne affichée avant le lancement.
    pub banner: String,
    /// Message si le programme est introuvable.
    pub missing: String,
}

/// Construit la commande `psql` pour `server` (déjà résolu : mot de passe de session, tunnel)
/// et la base `db`.
pub fn build_psql_command(server: &Server, db: &str, display_name: &str) -> ExternalCommand {
    let mut env = build_pg_env(server);
    env.push(("PGDATABASE".into(), db.to_string()));
    if server.read_only {
        env.push(("PGOPTIONS".into(), "-c default_transaction_read_only=on".into()));
    }
    let ro = if server.read_only { " · lecture seule" } else { "" };
    ExternalCommand {
        program: resolve_tool_path(PgTool::Psql, server.pg_bin_dir.as_deref()),
        args: Vec::new(),
        env,
        banner: format!(
            "── psql · {display_name}/{db}{ro} · \\q ou Ctrl+D pour revenir à pgadmin4-tui ──"
        ),
        missing: missing_tool_message(PgTool::Psql, server.pg_bin_dir.as_deref()),
    }
}

/// Lance la commande dans le terminal courant (déjà rendu au mode normal) et attend sa fin.
/// Renvoie le message de barre d'état.
pub fn run(cmd: &ExternalCommand) -> String {
    // Écran propre : efface et place le curseur en haut à gauche.
    print!("\x1b[2J\x1b[H");
    println!("{}", cmd.banner);
    let _ = io::stdout().flush();
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args);
    for (k, v) in &cmd.env {
        c.env(k, v);
    }
    match c.status() {
        Ok(st) if st.success() => "psql terminé.".into(),
        Ok(st) => match st.code() {
            Some(code) => format!("psql terminé avec le code {code}."),
            None => "psql interrompu.".into(),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => cmd.missing.clone(),
        Err(e) => format!("Impossible de lancer psql : {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::SslMode;

    fn server() -> Server {
        Server {
            group: None,
            name: "prod".into(),
            host: "db.example.org".into(),
            port: 5433,
            user: "alice".into(),
            password: Some("s3cret".into()),
            dbname: "postgres".into(),
            sslmode: SslMode::Require,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: Some("/opt/pg17/bin".into()),
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        }
    }

    fn get<'a>(cmd: &'a ExternalCommand, k: &str) -> Option<&'a str> {
        cmd.env.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn commande_psql() {
        let cmd = build_psql_command(&server(), "ventes", "prod");
        assert_eq!(cmd.program, PathBuf::from("/opt/pg17/bin/psql"));
        assert!(cmd.args.is_empty(), "le mot de passe ne doit jamais être en argument");
        assert_eq!(get(&cmd, "PGDATABASE"), Some("ventes"));
        assert_eq!(get(&cmd, "PGHOST"), Some("db.example.org"));
        assert_eq!(get(&cmd, "PGPORT"), Some("5433"));
        assert_eq!(get(&cmd, "PGPASSWORD"), Some("s3cret"));
        assert_eq!(get(&cmd, "PGSSLMODE"), Some("require"));
        assert_eq!(get(&cmd, "PGOPTIONS"), None);
        assert!(cmd.banner.contains("prod/ventes"));
    }

    #[test]
    fn lecture_seule() {
        let mut s = server();
        s.read_only = true;
        let cmd = build_psql_command(&s, "ventes", "prod");
        assert_eq!(get(&cmd, "PGOPTIONS"), Some("-c default_transaction_read_only=on"));
        assert!(cmd.banner.contains("lecture seule"));
    }

    #[test]
    fn programme_absent() {
        let mut cmd = build_psql_command(&server(), "ventes", "prod");
        cmd.program = PathBuf::from("/nonexistent/psql");
        assert!(run(&cmd).contains("introuvable"));
    }
}
