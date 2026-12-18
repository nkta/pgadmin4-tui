//! Tunnel AWS SSM : `aws ssm start-session` avec le document
//! `AWS-StartPortForwardingSessionToRemoteHost`, lancé et arrêté par l'application.
//!
//! L'AWS CLI (et son `session-manager-plugin`) relaie `127.0.0.1:<port local>` vers
//! `host:port` du serveur, depuis l'instance `ssm_target`. Le programme `aws` peut être
//! remplacé par `PGTUI_AWS_BIN` (tests, chemin non standard).

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::config::Server;

/// Temps maximal pour que le port local accepte les connexions.
pub const READY_TIMEOUT: Duration = Duration::from_secs(45);

/// Empreinte de configuration (un changement de cible rouvre le tunnel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsmSpec {
    pub target: String,
    pub region: Option<String>,
    pub profile: Option<String>,
    pub host: String,
    pub port: u16,
}

impl SsmSpec {
    pub fn from_server(server: &Server) -> Result<Self> {
        let clean = |o: &Option<String>| {
            o.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
        };
        let target = clean(&server.ssm_target)
            .ok_or_else(|| anyhow!("aucune cible SSM configurée pour « {} »", server.name))?;
        Ok(Self {
            target,
            region: clean(&server.ssm_region),
            profile: clean(&server.ssm_profile),
            host: server.host.clone(),
            port: server.port,
        })
    }

    /// Arguments de `aws` pour relayer `local_port`.
    pub fn args(&self, local_port: u16) -> Vec<String> {
        let mut a: Vec<String> = [
            "ssm",
            "start-session",
            "--target",
            &self.target,
            "--document-name",
            "AWS-StartPortForwardingSessionToRemoteHost",
            "--parameters",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        a.push(format!("host={},portNumber={},localPortNumber={local_port}", self.host, self.port));
        if let Some(r) = &self.region {
            a.extend(["--region".into(), r.clone()]);
        }
        if let Some(p) = &self.profile {
            a.extend(["--profile".into(), p.clone()]);
        }
        a
    }
}

/// Tunnel SSM actif : processus `aws` relayant `127.0.0.1:<local_port>`.
pub struct SsmTunnel {
    pub spec: SsmSpec,
    local_port: u16,
    child: Mutex<Option<Child>>,
}

fn aws_bin() -> String {
    std::env::var("PGTUI_AWS_BIN").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "aws".into())
}

/// Port TCP libre sur `127.0.0.1`.
fn free_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

/// Dernières lignes d'erreur du processus (pour expliquer un échec).
fn last_lines(buf: &Mutex<VecDeque<String>>) -> String {
    buf.lock().map(|b| b.iter().cloned().collect::<Vec<_>>().join(" · ")).unwrap_or_default()
}

impl SsmTunnel {
    /// Lance `aws ssm start-session` et attend que le port local réponde.
    pub async fn open(server: &Server) -> Result<Self> {
        Self::open_with(SsmSpec::from_server(server)?, &aws_bin(), READY_TIMEOUT).await
    }

    pub async fn open_with(spec: SsmSpec, program: &str, timeout: Duration) -> Result<Self> {
        let local_port = free_port()?;
        let mut cmd = Command::new(program);
        cmd.args(spec.args(local_port))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Groupe de processus à part : `aws` lance `session-manager-plugin`, arrêté avec lui.
        #[cfg(unix)]
        cmd.process_group(0);
        // Hors du groupe du terminal, `aws` ne reçoit plus SIGHUP : s'il reste orphelin
        // (application tuée), le noyau lui envoie SIGTERM à la mort de son parent.
        #[cfg(target_os = "linux")]
        // SAFETY : `prctl` est sûr après `fork` (async-signal-safe), sans allocation.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow!("AWS CLI introuvable (« {program} ») : installer `aws` et le session-manager-plugin")
            } else {
                anyhow!("lancement de « {program} » impossible : {e}")
            }
        })?;
        let lines = Arc::new(Mutex::new(VecDeque::new()));
        for stream in [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let lines = lines.clone();
            tokio::spawn(async move {
                let mut r = BufReader::new(stream).lines();
                while let Ok(Some(l)) = r.next_line().await {
                    let l = l.trim().to_string();
                    if l.is_empty() {
                        continue;
                    }
                    if let Ok(mut b) = lines.lock() {
                        b.push_back(l);
                        if b.len() > 6 {
                            b.pop_front();
                        }
                    }
                }
            });
        }
        let start = Instant::now();
        loop {
            if let Some(st) = child.try_wait()? {
                // Laisse les lecteurs finir de lire la sortie.
                tokio::time::sleep(Duration::from_millis(50)).await;
                let detail = last_lines(&lines);
                bail!(
                    "tunnel SSM vers {} arrêté (code {}){}",
                    spec.target,
                    st.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into()),
                    if detail.is_empty() { String::new() } else { format!(" : {detail}") }
                );
            }
            if tokio::net::TcpStream::connect(("127.0.0.1", local_port)).await.is_ok() {
                break;
            }
            if start.elapsed() >= timeout {
                kill_group(&mut child).await;
                let detail = last_lines(&lines);
                bail!(
                    "tunnel SSM vers {} : port local {local_port} muet après {} s{}",
                    spec.target,
                    timeout.as_secs(),
                    if detail.is_empty() { String::new() } else { format!(" ({detail})") }
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(Self { spec, local_port, child: Mutex::new(Some(child)) })
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Le processus `aws` tourne toujours.
    pub fn is_alive(&self) -> bool {
        self.child
            .lock()
            .ok()
            .and_then(|mut g| g.as_mut().map(|c| matches!(c.try_wait(), Ok(None))))
            .unwrap_or(false)
    }

    /// Arrête le processus `aws` et son plugin.
    pub async fn close(&self) {
        let child = self.child.lock().ok().and_then(|mut g| g.take());
        if let Some(mut c) = child {
            kill_group(&mut c).await;
        }
    }
}

/// Arrête tout le groupe de processus (`aws` + `session-manager-plugin`).
async fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", "--", &format!("-{pid}")])
            .stderr(Stdio::null())
            .status();
        if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_ok() {
            return;
        }
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SsmSpec {
        SsmSpec {
            target: "i-0abc".into(),
            region: Some("eu-west-3".into()),
            profile: None,
            host: "db.rds.amazonaws.com".into(),
            port: 5432,
        }
    }

    /// Faux `aws` : écrit ses arguments dans `args`, puis lance le script `body`.
    fn fake_aws(dir: &std::path::Path, body: &str) -> String {
        let p = dir.join("aws");
        std::fs::write(&p, format!("#!/bin/sh\necho \"$@\" > {}/args\n{body}\n", dir.display()))
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p.display().to_string()
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pgtui-ssm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn arguments_aws() {
        let a = spec().args(15432).join(" ");
        assert_eq!(
            a,
            "ssm start-session --target i-0abc --document-name \
             AWS-StartPortForwardingSessionToRemoteHost --parameters \
             host=db.rds.amazonaws.com,portNumber=5432,localPortNumber=15432 --region eu-west-3"
        );
    }

    #[tokio::test]
    async fn echec_du_processus_explique() {
        let d = tmp("echec");
        let aws = fake_aws(&d, "echo 'TargetNotConnected: i-0abc is not connected.' >&2; exit 254");
        let e = SsmTunnel::open_with(spec(), &aws, Duration::from_secs(5)).await.err().unwrap();
        let e = format!("{e:#}");
        assert!(e.contains("code 254") && e.contains("TargetNotConnected"), "{e}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn programme_absent() {
        let e = SsmTunnel::open_with(spec(), "/nonexistent/aws", Duration::from_secs(1))
            .await
            .err()
            .unwrap();
        assert!(e.to_string().contains("AWS CLI introuvable"), "{e}");
    }

    #[tokio::test]
    async fn ouverture_puis_fermeture() {
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let d = tmp("ok");
        // Écoute sur le port local demandé (dernier nombre de --parameters).
        let aws = fake_aws(
            &d,
            "port=$(echo \"$@\" | sed 's/.*localPortNumber=\\([0-9]*\\).*/\\1/')\n\
             exec python3 -c \"import socket,time;s=socket.socket();\
             s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1);\
             s.bind(('127.0.0.1',$port));s.listen();time.sleep(60)\"",
        );
        let t = SsmTunnel::open_with(spec(), &aws, Duration::from_secs(10)).await.unwrap();
        assert!(t.is_alive());
        let args = std::fs::read_to_string(d.join("args")).unwrap();
        assert!(args.contains(&format!("localPortNumber={}", t.local_port())), "{args}");
        t.close().await;
        assert!(!t.is_alive());
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", t.local_port())).await.is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}
