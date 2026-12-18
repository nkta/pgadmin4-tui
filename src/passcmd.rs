//! `password_command` : mot de passe obtenu en lançant une commande shell
//! (jeton IAM RDS, AWS Secrets Manager, gestionnaire de mots de passe…).
//!
//! La commande est lancée avec `sh -c`. La première ligne de sa sortie est le mot de passe.
//! Le résultat est gardé en mémoire `CACHE_TTL` (un jeton IAM RDS vaut 15 minutes) ;
//! `forget` l'oublie quand le serveur refuse le mot de passe.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Durée de vie du mot de passe en mémoire.
pub const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// Temps maximal accordé à la commande.
pub const TIMEOUT: Duration = Duration::from_secs(30);

static CACHE: Mutex<Option<HashMap<String, (Instant, String)>>> = Mutex::new(None);

/// Mot de passe donné par `command`, depuis le cache s'il est encore frais.
pub fn password(command: &str) -> Result<String, String> {
    if let Some(pw) = cached(command) {
        return Ok(pw);
    }
    let pw = run(command, TIMEOUT)?;
    if let Ok(mut g) = CACHE.lock() {
        g.get_or_insert_with(HashMap::new)
            .insert(command.to_string(), (Instant::now(), pw.clone()));
    }
    Ok(pw)
}

fn cached(command: &str) -> Option<String> {
    let g = CACHE.lock().ok()?;
    let (at, pw) = g.as_ref()?.get(command)?;
    (at.elapsed() < CACHE_TTL).then(|| pw.clone())
}

/// Oublie le mot de passe en cache (refusé par le serveur, ou commande modifiée).
pub fn forget(command: &str) {
    if let Ok(mut g) = CACHE.lock()
        && let Some(m) = g.as_mut()
    {
        m.remove(command);
    }
}

/// Lance la commande et renvoie la première ligne non vide de sa sortie.
pub fn run(command: &str, timeout: Duration) -> Result<String, String> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("password_command : lancement impossible ({e})"))?;
    // Lecture dans des fils à part : une sortie volumineuse ne bloque pas la commande.
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "password_command : pas de réponse après {} s",
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("password_command : {e}")),
        }
    };
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    if !status.success() {
        let detail = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into());
        return Err(if detail.is_empty() {
            format!("password_command : échec (code {code})")
        } else {
            format!("password_command : échec (code {code}) : {detail}")
        });
    }
    stdout
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .find(|l| !l.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| "password_command : sortie vide".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premiere_ligne_de_la_sortie() {
        assert_eq!(run("printf '\\nsecret?x=1&y\\nautre\\n'", TIMEOUT).unwrap(), "secret?x=1&y");
    }

    #[test]
    fn echec_avec_message() {
        let e = run("echo 'jeton expiré' >&2; exit 3", TIMEOUT).unwrap_err();
        assert!(e.contains("code 3") && e.contains("jeton expiré"), "{e}");
        assert!(run("true", TIMEOUT).unwrap_err().contains("sortie vide"));
    }

    #[test]
    fn delai_depasse() {
        let e = run("sleep 5", Duration::from_millis(200)).unwrap_err();
        assert!(e.contains("pas de réponse"), "{e}");
    }

    #[test]
    fn cache_puis_oubli() {
        let dir = std::env::temp_dir().join(format!("pgtui-passcmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let counter = dir.join("n");
        let cmd = format!("echo x >> {0}; wc -l < {0}", counter.display());
        assert_eq!(password(&cmd).unwrap().trim(), "1");
        assert_eq!(password(&cmd).unwrap().trim(), "1", "deuxième appel : cache");
        forget(&cmd);
        assert_eq!(password(&cmd).unwrap().trim(), "2");
        let _ = std::fs::remove_dir_all(dir);
    }
}
