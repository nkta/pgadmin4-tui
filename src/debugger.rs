//! Débogueur PL/pgSQL (lot 17, extension `pldbgapi` / `plugin_debugger`).
//!
//! Deux connexions, comme pgAdmin4 :
//! - la **cible** exécute la fonction après `plpgsql_oid_debug(oid)` ; elle s'arrête
//!   à la première instruction et annonce `PLDBGBREAK:<port>` par un `NOTICE` ;
//! - le **proxy** s'attache à ce port (`pldbg_attach_to_port`) puis pilote :
//!   pas à pas, points d'arrêt, variables, pile.
//!
//! Mode indirect : le proxy pose un point d'arrêt global (`pldbg_set_global_breakpoint`)
//! et attend qu'une autre session appelle la fonction (déclencheurs, applications).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::task::JoinHandle;

use crate::db::{Db, QueryResult};

/// Position courante dans le code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub func: u32,
    pub target: String,
    /// Ligne dans la source (1 = première ligne de `pldbg_get_source`).
    pub line: i32,
}

/// Variable visible dans le cadre courant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    pub name: String,
    /// `A` argument, `L` locale, `P` paramètre de curseur.
    pub class: String,
    pub value: Option<String>,
    pub dtype: String,
    pub is_const: bool,
}

/// Cadre de la pile d'appels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    pub level: i32,
    pub target: String,
    pub func: u32,
    pub line: i32,
    pub args: String,
}

/// État complet affiché quand l'exécution est en pause.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub frame: Frame,
    pub source: Arc<Vec<String>>,
    pub vars: Vec<Var>,
    pub stack: Vec<StackFrame>,
    /// Points d'arrêt (oid de fonction, ligne).
    pub breakpoints: BTreeSet<(u32, i32)>,
}

/// Résultat d'une commande d'exécution.
#[derive(Debug)]
pub enum StepOutcome {
    Paused(Box<Snapshot>),
    /// Exécution terminée : résultat de la fonction (mode direct) ou fin de l'appel (indirect).
    Finished(std::result::Result<QueryResult, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Into,
    Over,
    Continue,
}

impl StepKind {
    fn func(self) -> &'static str {
        match self {
            StepKind::Into => "pldbg_step_into",
            StepKind::Over => "pldbg_step_over",
            StepKind::Continue => "pldbg_continue",
        }
    }
}

/// Session de débogage en cours.
pub struct Engine {
    proxy: Db,
    /// Schéma de l'extension `pldbgapi` (fonctions qualifiées).
    ext: String,
    session: i32,
    target_task: Option<JoinHandle<Result<QueryResult>>>,
    sources: HashMap<u32, Arc<Vec<String>>>,
    breakpoints: BTreeSet<(u32, i32)>,
    indirect: bool,
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn quote_literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn cell(r: &[Option<String>], i: usize) -> Option<&str> {
    r.get(i).and_then(|c| c.as_deref())
}

/// Schéma de l'extension `pldbgapi`, ou erreur explicative.
pub async fn extension_schema(db: &Db) -> Result<String> {
    let schema = db
        .scalar(
            "SELECT n.nspname FROM pg_catalog.pg_extension e \
             JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace WHERE e.extname = 'pldbgapi'",
        )
        .await?;
    match schema {
        Some(s) => Ok(s),
        None => bail!(
            "extension pldbgapi absente de cette base : CREATE EXTENSION pldbgapi; \
             (et shared_preload_libraries = 'plugin_debugger' sur le serveur)"
        ),
    }
}

/// `pldbgapi` renvoie la ligne courante avec un décalage de +1 par rapport aux lignes
/// de `pldbg_get_source` comptées à partir de 1 (et aux numéros attendus par
/// `pldbg_set_breakpoint`) ; pgAdmin4 affiche aussi `linenumber - 1`.
fn reported_to_display(line: i32) -> i32 {
    if line > 0 { line - 1 } else { line }
}

/// Lit le numéro de port dans un message `PLDBGBREAK:<port>`.
pub fn parse_break_notice(msg: &str) -> Option<i32> {
    msg.trim().strip_prefix("PLDBGBREAK:")?.trim().parse().ok()
}

impl Engine {
    fn f(&self, name: &str) -> String {
        format!("{}.{name}", quote_ident(&self.ext))
    }

    /// Débogage direct : lance `call_sql` sur `target` et s'arrête à la première instruction.
    pub async fn start_direct(
        target: Db,
        proxy: Db,
        func_oid: u32,
        call_sql: String,
    ) -> Result<(Self, StepOutcome)> {
        let ext = extension_schema(&proxy).await?;
        let target = Arc::new(target);
        target
            .run(&format!("SELECT {}.plpgsql_oid_debug({func_oid}::oid)", quote_ident(&ext)))
            .await
            .context("plpgsql_oid_debug")?;
        target.set_notice_capture(true);
        let t = Arc::clone(&target);
        let mut task = tokio::spawn(async move { t.run(&call_sql).await });

        // Attente du NOTICE PLDBGBREAK (ou de la fin de l'appel, si la fonction n'est jamais atteinte).
        let port = loop {
            if let Some(p) =
                target.take_notices().iter().find_map(|n| parse_break_notice(&n.message))
            {
                break p;
            }
            if task.is_finished() {
                target.set_notice_capture(false);
                let res = (&mut task).await.map_err(|e| anyhow!("{e}"))?;
                return match res {
                    Ok(r) => bail!(
                        "l'appel s'est terminé sans s'arrêter dans la fonction ({}).",
                        if r.message.is_empty() { "aucun arrêt".to_string() } else { r.message }
                    ),
                    Err(e) => Err(e.context("appel de la fonction")),
                };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        target.set_notice_capture(false);
        let session = proxy
            .scalar(&format!("SELECT {}.pldbg_attach_to_port({port})", quote_ident(&ext)))
            .await?
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow!("pldbg_attach_to_port n'a pas renvoyé de session"))?;
        let mut eng = Engine {
            proxy,
            ext,
            session,
            target_task: Some(task),
            sources: HashMap::new(),
            breakpoints: BTreeSet::new(),
            indirect: false,
        };
        let out = eng.frame_query("pldbg_wait_for_breakpoint").await?;
        Ok((eng, out))
    }

    /// Débogage indirect : attend qu'une autre session appelle la fonction `func_oid`.
    /// `pid` limite à un processus serveur précis.
    pub async fn start_indirect(
        proxy: Db,
        func_oid: u32,
        pid: Option<i32>,
    ) -> Result<(Self, StepOutcome)> {
        let ext = extension_schema(&proxy).await?;
        let q = quote_ident(&ext);
        let session: i32 = proxy
            .scalar(&format!("SELECT {q}.pldbg_create_listener()"))
            .await?
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow!("pldbg_create_listener n'a pas renvoyé de session"))?;
        let pid_sql = pid.map_or("NULL".to_string(), |p| p.to_string());
        proxy
            .run(&format!(
                "SELECT {q}.pldbg_set_global_breakpoint({session}, {func_oid}::oid, -1, {pid_sql})"
            ))
            .await
            .context("pldbg_set_global_breakpoint")?;
        proxy
            .run(&format!("SELECT {q}.pldbg_wait_for_target({session})"))
            .await
            .context("pldbg_wait_for_target")?;
        let mut eng = Engine {
            proxy,
            ext,
            session,
            target_task: None,
            sources: HashMap::new(),
            breakpoints: BTreeSet::new(),
            indirect: true,
        };
        let out = eng.frame_query("pldbg_wait_for_breakpoint").await?;
        Ok((eng, out))
    }

    /// Exécute une fonction renvoyant un cadre (`breakpoint`) et construit l'état affiché.
    /// Si la cible se termine pendant l'attente, renvoie `Finished`.
    async fn frame_query(&mut self, func: &str) -> Result<StepOutcome> {
        let sql =
            format!("SELECT func, targetname, linenumber FROM {}({})", self.f(func), self.session);
        let res = match self.target_task.as_mut() {
            Some(task) => {
                tokio::select! {
                    r = self.proxy.run(&sql) => r,
                    t = task => {
                        self.target_task = None;
                        return Ok(StepOutcome::Finished(match t {
                            Ok(Ok(r)) => Ok(r),
                            Ok(Err(e)) => Err(format!("{e:#}")),
                            Err(e) => Err(e.to_string()),
                        }));
                    }
                }
            }
            None => self.proxy.run(&sql).await,
        };
        let res = match res {
            Ok(r) => r,
            Err(e) => {
                // Fin de la cible : le proxy perd la session.
                if let Some(task) = self.target_task.take() {
                    let t = tokio::time::timeout(Duration::from_secs(5), task).await;
                    return Ok(StepOutcome::Finished(match t {
                        Ok(Ok(Ok(r))) => Ok(r),
                        Ok(Ok(Err(e))) => Err(format!("{e:#}")),
                        _ => Err(format!("{e:#}")),
                    }));
                }
                if self.indirect {
                    let msg = format!("{e:#}");
                    // La session appelante a terminé : fin normale en mode indirect.
                    if msg.contains("debugger connection terminated") {
                        return Ok(StepOutcome::Finished(Ok(QueryResult {
                            message: "Appel terminé dans l'autre session.".into(),
                            ..QueryResult::default()
                        })));
                    }
                    return Ok(StepOutcome::Finished(Err(msg)));
                }
                return Err(e);
            }
        };
        let Some(row) = res.rows.first() else {
            return Ok(StepOutcome::Finished(Ok(QueryResult::default())));
        };
        let frame = Frame {
            func: cell(row, 0).and_then(|s| s.parse().ok()).unwrap_or(0),
            target: cell(row, 1).unwrap_or("").to_string(),
            line: reported_to_display(cell(row, 2).and_then(|s| s.parse().ok()).unwrap_or(0)),
        };
        Ok(StepOutcome::Paused(Box::new(self.snapshot(frame).await?)))
    }

    async fn snapshot(&mut self, frame: Frame) -> Result<Snapshot> {
        let source = match self.sources.get(&frame.func) {
            Some(s) => Arc::clone(s),
            None => {
                let src = self
                    .proxy
                    .scalar(&format!(
                        "SELECT {}({}, {}::oid)",
                        self.f("pldbg_get_source"),
                        self.session,
                        frame.func
                    ))
                    .await?
                    .unwrap_or_default();
                let lines: Arc<Vec<String>> = Arc::new(src.lines().map(str::to_string).collect());
                self.sources.insert(frame.func, Arc::clone(&lines));
                lines
            }
        };
        let vars = self
            .proxy
            .run(&format!(
                "SELECT name, varclass, value, pg_catalog.format_type(dtype, NULL), isconst \
                 FROM {}({}) ORDER BY varclass, name",
                self.f("pldbg_get_variables"),
                self.session
            ))
            .await?
            .rows
            .iter()
            .map(|r| Var {
                name: cell(r, 0).unwrap_or("").to_string(),
                class: cell(r, 1).unwrap_or("").to_string(),
                value: r.get(2).cloned().flatten(),
                dtype: cell(r, 3).unwrap_or("").to_string(),
                is_const: cell(r, 4) == Some("t"),
            })
            .collect();
        let stack = self
            .proxy
            .run(&format!(
                "SELECT level, targetname, func, linenumber, args FROM {}({}) ORDER BY level",
                self.f("pldbg_get_stack"),
                self.session
            ))
            .await?
            .rows
            .iter()
            .map(|r| StackFrame {
                level: cell(r, 0).and_then(|s| s.parse().ok()).unwrap_or(0),
                target: cell(r, 1).unwrap_or("").to_string(),
                func: cell(r, 2).and_then(|s| s.parse().ok()).unwrap_or(0),
                line: cell(r, 3).and_then(|s| s.parse().ok()).unwrap_or(0),
                args: cell(r, 4).unwrap_or("").to_string(),
            })
            .collect();
        Ok(Snapshot { frame, source, vars, stack, breakpoints: self.breakpoints.clone() })
    }

    /// Pas à pas (entrer / passer) ou continuer jusqu'au prochain point d'arrêt.
    pub async fn step(&mut self, kind: StepKind) -> Result<StepOutcome> {
        self.frame_query(kind.func()).await
    }

    /// Pose ou retire un point d'arrêt ; renvoie l'état à jour du cadre courant.
    pub async fn toggle_breakpoint(
        &mut self,
        func: u32,
        line: i32,
        current: Frame,
    ) -> Result<Snapshot> {
        let on = !self.breakpoints.contains(&(func, line));
        let name = if on { "pldbg_set_breakpoint" } else { "pldbg_drop_breakpoint" };
        let ok = self
            .proxy
            .scalar(&format!("SELECT {}({}, {func}::oid, {line})", self.f(name), self.session))
            .await?;
        if ok.as_deref() != Some("t") && on {
            bail!("ligne {line} : aucune instruction à cet endroit");
        }
        if on {
            self.breakpoints.insert((func, line));
        } else {
            self.breakpoints.remove(&(func, line));
        }
        self.snapshot(current).await
    }

    /// Change la valeur d'une variable du cadre courant.
    pub async fn deposit(&mut self, var: &str, value: &str, current: Frame) -> Result<Snapshot> {
        let ok = self
            .proxy
            .scalar(&format!(
                "SELECT {}({}, {}, {}, {})",
                self.f("pldbg_deposit_value"),
                self.session,
                quote_literal(var),
                -1,
                quote_literal(value)
            ))
            .await?;
        if ok.as_deref() != Some("t") {
            bail!("valeur refusée pour « {var} »");
        }
        self.snapshot(current).await
    }

    /// Sélectionne un cadre de la pile (variables et source de ce niveau).
    pub async fn select_frame(&mut self, level: i32) -> Result<Snapshot> {
        let res = self
            .proxy
            .run(&format!(
                "SELECT func, targetname, linenumber FROM {}({}, {level})",
                self.f("pldbg_select_frame"),
                self.session
            ))
            .await?;
        let row = res.rows.first().ok_or_else(|| anyhow!("cadre {level} introuvable"))?;
        let frame = Frame {
            func: cell(row, 0).and_then(|s| s.parse().ok()).unwrap_or(0),
            target: cell(row, 1).unwrap_or("").to_string(),
            line: reported_to_display(cell(row, 2).and_then(|s| s.parse().ok()).unwrap_or(0)),
        };
        self.snapshot(frame).await
    }

    /// Interrompt la fonction déboguée (erreur côté cible) et attend sa fin.
    pub async fn abort(mut self) -> StepOutcome {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            self.proxy.run(&format!("SELECT {}({})", self.f("pldbg_abort_target"), self.session)),
        )
        .await;
        match self.target_task.take() {
            Some(task) => match tokio::time::timeout(Duration::from_secs(5), task).await {
                Ok(Ok(Ok(r))) => StepOutcome::Finished(Ok(r)),
                Ok(Ok(Err(e))) => StepOutcome::Finished(Err(format!("{e:#}"))),
                _ => StepOutcome::Finished(Err("exécution interrompue".into())),
            },
            None => StepOutcome::Finished(Err("exécution interrompue".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lecture_notice_pldbgbreak() {
        assert_eq!(parse_break_notice("PLDBGBREAK:7"), Some(7));
        assert_eq!(parse_break_notice(" PLDBGBREAK: 12 "), Some(12));
        assert_eq!(parse_break_notice("autre"), None);
    }

    fn srv() -> crate::config::Server {
        let mut s: crate::config::Server = toml::from_str(&format!(
            "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\ndbname = \"demo\"",
            crate::testenv::port()
        ))
        .unwrap();
        s.sslmode = crate::tls::SslMode::Disable;
        s
    }

    /// Débogage direct d'une fonction sur `localhost:55432` (base demo, pldbgapi installée).
    #[tokio::test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 avec plugin_debugger"]
    async fn integration_debogage_direct() {
        let s = srv();
        let admin = Db::connect_with_password(&s, "demo", Some("postgres")).await.unwrap();
        let schema = format!("dbg_test_{}", std::process::id());
        admin
            .run(&format!(
                "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};
                 CREATE FUNCTION {schema}.double(x int) RETURNS int LANGUAGE plpgsql AS $$BEGIN
                   x := x + 0;
                   RETURN x * 2;
                 END $$;
                 CREATE FUNCTION {schema}.somme(n int) RETURNS int LANGUAGE plpgsql AS $$
                 DECLARE
                   total int := 0;
                 BEGIN
                   FOR i IN 1..n LOOP
                     total := total + {schema}.double(i);
                   END LOOP;
                   RETURN total;
                 END $$;"
            ))
            .await
            .unwrap();
        let oid: u32 = admin
            .scalar(&format!("SELECT '{schema}.somme(int)'::regprocedure::oid"))
            .await
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        let target = Db::connect_with_password(&s, "demo", Some("postgres")).await.unwrap();
        let proxy = Db::connect_with_password(&s, "demo", Some("postgres")).await.unwrap();
        let (mut eng, out) =
            Engine::start_direct(target, proxy, oid, format!("SELECT {schema}.somme(3)"))
                .await
                .expect("démarrage");
        let StepOutcome::Paused(snap) = out else { panic!("pause attendue : {out:?}") };
        assert_eq!(snap.frame.func, oid);
        assert!(snap.source.iter().any(|l| l.contains("total := total")), "{:?}", snap.source);
        assert!(
            snap.vars.iter().any(|v| v.name == "n" && v.value.as_deref() == Some("3")),
            "{:?}",
            snap.vars
        );
        let first_line = snap.frame.line;

        // Point d'arrêt sur la ligne de RETURN, puis continuer.
        let ret_line =
            snap.source.iter().position(|l| l.contains("RETURN total")).unwrap() as i32 + 1;
        let snap =
            eng.toggle_breakpoint(oid, ret_line, snap.frame.clone()).await.expect("point d'arrêt");
        assert!(snap.breakpoints.contains(&(oid, ret_line)));

        // Pas à pas : entrer dans double().
        let mut entered = false;
        for _ in 0..6 {
            match eng.step(StepKind::Into).await.unwrap() {
                StepOutcome::Paused(s) => {
                    if s.frame.func != oid {
                        entered = true;
                        assert_eq!(s.stack.len(), 2, "{:?}", s.stack);
                        assert!(s.vars.iter().any(|v| v.name == "x"));
                        break;
                    }
                }
                StepOutcome::Finished(r) => panic!("fin prématurée {r:?}"),
            }
        }
        assert!(entered, "pas d'entrée dans double() (ligne de départ {first_line})");

        // Continuer : arrêt sur RETURN total, total = 2+4+6 = 12.
        // Au retour de double(), le plugin s'arrête d'abord dans l'appelant.
        let StepOutcome::Paused(s) = eng.step(StepKind::Continue).await.unwrap() else {
            panic!("pause attendue")
        };
        assert_eq!((s.frame.func, s.frame.line), (oid, ret_line - 2), "{:?}", s.frame);
        let StepOutcome::Paused(s) = eng.step(StepKind::Continue).await.unwrap() else {
            panic!("pause attendue")
        };
        assert_eq!(s.frame.line, ret_line);
        assert!(
            s.vars.iter().any(|v| v.name == "total" && v.value.as_deref() == Some("12")),
            "{:?}",
            s.vars
        );

        // Modifier total puis terminer : la fonction renvoie la nouvelle valeur.
        let s = eng.deposit("total", "100", s.frame.clone()).await.expect("dépôt");
        assert!(s.vars.iter().any(|v| v.name == "total" && v.value.as_deref() == Some("100")));
        match eng.step(StepKind::Continue).await.unwrap() {
            StepOutcome::Finished(Ok(r)) => assert_eq!(r.rows[0][0].as_deref(), Some("100")),
            other => panic!("fin attendue : {other:?}"),
        }
        admin.run(&format!("DROP SCHEMA {schema} CASCADE")).await.unwrap();
    }

    /// Débogage indirect : une autre session appelle la fonction.
    #[tokio::test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 avec plugin_debugger"]
    async fn integration_debogage_indirect() {
        let s = srv();
        let admin = Db::connect_with_password(&s, "demo", Some("postgres")).await.unwrap();
        let schema = format!("dbg_ind_{}", std::process::id());
        admin
            .run(&format!(
                "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};
                 CREATE FUNCTION {schema}.triple(x int) RETURNS int LANGUAGE plpgsql AS $$
                 BEGIN
                   x := x * 3;
                   RETURN x;
                 END $$;"
            ))
            .await
            .unwrap();
        let oid: u32 = admin
            .scalar(&format!("SELECT '{schema}.triple(int)'::regprocedure::oid"))
            .await
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        let proxy = Db::connect_with_password(&s, "demo", Some("postgres")).await.unwrap();
        let caller = Db::connect_with_password(&s, "demo", Some("postgres")).await.unwrap();
        let sql = format!("SELECT {schema}.triple(5)");
        let call = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            caller.run(&sql).await
        });
        let started =
            tokio::time::timeout(Duration::from_secs(10), Engine::start_indirect(proxy, oid, None))
                .await;
        let (mut eng, out) = started.expect("délai dépassé").expect("démarrage");
        let StepOutcome::Paused(snap) = out else { panic!("pause attendue : {out:?}") };
        assert_eq!(snap.frame.func, oid);
        assert!(
            snap.vars.iter().any(|v| v.name == "x" && v.value.as_deref() == Some("5")),
            "{:?}",
            snap.vars
        );
        let out = eng.step(StepKind::Continue).await.unwrap();
        assert!(matches!(out, StepOutcome::Finished(_)), "{out:?}");
        let r = call.await.unwrap().unwrap();
        assert_eq!(r.rows[0][0].as_deref(), Some("15"));
        admin.run(&format!("DROP SCHEMA {schema} CASCADE")).await.unwrap();
    }
}
