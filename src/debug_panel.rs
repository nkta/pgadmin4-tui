//! Écran du débogueur PL/pgSQL (touche `B` sur une fonction ou procédure).
//!
//! Le moteur ([`crate::debugger::Engine`]) tourne dans une tâche tokio dédiée ;
//! l'écran lui envoie des commandes et reçoit les états (pause, fin, erreur).

use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::config::Server;
use crate::db::{Canceller, Db, QueryResult};
use crate::debugger::{Engine, Frame as DbgFrame, Snapshot, StepKind, StepOutcome};

/// Argument d'une fonction à déboguer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncArg {
    pub name: String,
    /// `i` IN, `o` OUT, `b` INOUT, `v` VARIADIC, `t` TABLE.
    pub mode: char,
    pub dtype: String,
}

impl FuncArg {
    /// L'argument se saisit-il à l'appel ?
    fn is_input(&self) -> bool {
        matches!(self.mode, 'i' | 'b' | 'v')
    }
}

/// Description de la fonction lue au démarrage.
#[derive(Debug, Clone)]
pub struct FuncInfo {
    /// Nom qualifié et protégé (`"schema"."nom"`).
    pub qualified: String,
    pub language: String,
    pub is_procedure: bool,
    pub is_trigger: bool,
    pub args: Vec<FuncArg>,
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn quote_literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Valeur saisie → expression SQL : vide = `NULL`, préfixe `=` = expression brute,
/// sinon littéral converti dans le type de l'argument.
pub fn arg_expr(value: &str, dtype: &str) -> String {
    let v = value.trim_end();
    if v.trim().is_empty() {
        format!("NULL::{dtype}")
    } else if let Some(expr) = v.strip_prefix('=') {
        expr.trim().to_string()
    } else {
        format!("{}::{dtype}", quote_literal(v))
    }
}

/// Construit l'appel SQL (`SELECT * FROM f(...)` ou `CALL p(...)`).
pub fn build_call(info: &FuncInfo, values: &[String]) -> String {
    let mut parts = Vec::new();
    for (i, a) in info.args.iter().enumerate() {
        if a.is_input() {
            let e = arg_expr(values.get(i).map(String::as_str).unwrap_or(""), &a.dtype);
            parts.push(if a.mode == 'v' { format!("VARIADIC {e}") } else { e });
        } else if info.is_procedure && a.mode == 'o' {
            parts.push(format!("NULL::{}", a.dtype));
        }
    }
    if info.is_procedure {
        format!("CALL {}({})", info.qualified, parts.join(", "))
    } else {
        format!("SELECT * FROM {}({})", info.qualified, parts.join(", "))
    }
}

/// Lit le nom, le langage et les arguments d'une fonction.
pub async fn fetch_info(db: &Db, oid: u32) -> Result<FuncInfo> {
    let head = db
        .run(&format!(
            "SELECT n.nspname, p.proname, l.lanname, \
                    coalesce(to_jsonb(p)->>'prokind', CASE WHEN (to_jsonb(p)->>'proisagg')::bool THEN 'a' ELSE 'f' END), \
                    p.prorettype = 'pg_catalog.trigger'::regtype \
             FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
             WHERE p.oid = {oid}"
        ))
        .await?;
    let row = head.rows.first().ok_or_else(|| anyhow!("fonction {oid} introuvable"))?;
    let c = |i: usize| row.get(i).cloned().flatten().unwrap_or_default();
    let args = db
        .run(&format!(
            "SELECT coalesce(p.proargnames[i], ''), coalesce(p.proargmodes[i], 'i'), \
                    pg_catalog.format_type(coalesce(p.proallargtypes[i], p.proargtypes[i - 1]), NULL) \
             FROM pg_catalog.pg_proc p, \
                  generate_series(1, coalesce(array_length(p.proallargtypes, 1), p.pronargs)) AS i \
             WHERE p.oid = {oid} ORDER BY i"
        ))
        .await?
        .rows
        .iter()
        .map(|r| FuncArg {
            name: r.first().cloned().flatten().unwrap_or_default(),
            mode: r.get(1).cloned().flatten().and_then(|m| m.chars().next()).unwrap_or('i'),
            dtype: r.get(2).cloned().flatten().unwrap_or_default(),
        })
        .collect();
    Ok(FuncInfo {
        qualified: format!("{}.{}", quote_ident(&c(0)), quote_ident(&c(1))),
        language: c(2),
        is_procedure: c(3) == "p",
        is_trigger: c(4) == "t",
        args,
    })
}

enum Cmd {
    Start { call: Option<String> },
    Step(StepKind),
    Toggle { func: u32, line: i32, frame: DbgFrame },
    Deposit { var: String, value: String, frame: DbgFrame },
    Frame(i32),
    Abort,
}

enum Event {
    Info(Box<FuncInfo>),
    Waiting(Canceller),
    Paused(Box<Snapshot>),
    Finished(std::result::Result<QueryResult, String>),
    /// Erreur sur une commande : l'état précédent reste valable.
    Error(String),
    /// Erreur fatale : retour au formulaire (ou fermeture si `Info` n'est jamais arrivé).
    StartFailed(String),
}

async fn worker(
    server: Server,
    db: String,
    oid: u32,
    mut cmds: UnboundedReceiver<Cmd>,
    ev: Sender<Event>,
) {
    let connect = || Db::connect_with_password(&server, &db, None);
    let proxy = match connect().await {
        Ok(p) => p,
        Err(e) => {
            let _ = ev.send(Event::StartFailed(format!("{e:#}")));
            return;
        }
    };
    let info = match async {
        crate::debugger::extension_schema(&proxy).await?;
        fetch_info(&proxy, oid).await
    }
    .await
    {
        Ok(i) => i,
        Err(e) => {
            let _ = ev.send(Event::StartFailed(format!("{e:#}")));
            return;
        }
    };
    if info.language != "plpgsql" {
        let _ = ev.send(Event::StartFailed(format!(
            "Seules les fonctions PL/pgSQL se déboguent (langage : {}).",
            info.language
        )));
        return;
    }
    let _ = ev.send(Event::Info(Box::new(info)));
    let mut proxy = Some(proxy);
    // Points d'arrêt de l'utilisateur, reposés à chaque lancement.
    let mut user_bps: BTreeSet<(u32, i32)> = BTreeSet::new();

    while let Some(cmd) = cmds.recv().await {
        let Cmd::Start { call } = cmd else { continue };
        let p = match proxy.take() {
            Some(p) => p,
            None => match connect().await {
                Ok(p) => p,
                Err(e) => {
                    let _ = ev.send(Event::StartFailed(format!("{e:#}")));
                    continue;
                }
            },
        };
        let _ = ev.send(Event::Waiting(p.canceller()));
        let started = match call {
            Some(sql) => match connect().await {
                Ok(target) => Engine::start_direct(target, p, oid, sql).await,
                Err(e) => Err(e),
            },
            None => Engine::start_indirect(p, oid, None).await,
        };
        let (mut eng, mut out) = match started {
            Ok(x) => x,
            Err(e) => {
                let _ = ev.send(Event::StartFailed(format!("{e:#}")));
                continue;
            }
        };
        // Reposer les points d'arrêt.
        if let StepOutcome::Paused(snap) = &out {
            let mut snap = snap.clone();
            for &(f, l) in &user_bps {
                if let Ok(s) = eng.toggle_breakpoint(f, l, snap.frame.clone()).await {
                    snap = Box::new(s);
                }
            }
            out = StepOutcome::Paused(snap);
        }
        let mut finished = false;
        match out {
            StepOutcome::Paused(s) => {
                let _ = ev.send(Event::Paused(s));
            }
            StepOutcome::Finished(r) => {
                let _ = ev.send(Event::Finished(r));
                finished = true;
            }
        }
        while !finished {
            let Some(cmd) = cmds.recv().await else { return };
            let res: Result<StepOutcome> = match cmd {
                Cmd::Start { .. } => continue,
                Cmd::Step(k) => eng.step(k).await,
                Cmd::Toggle { func, line, frame } => {
                    let r = eng.toggle_breakpoint(func, line, frame).await;
                    if r.is_ok() && !user_bps.remove(&(func, line)) {
                        user_bps.insert((func, line));
                    }
                    r.map(|s| StepOutcome::Paused(Box::new(s)))
                }
                Cmd::Deposit { var, value, frame } => {
                    eng.deposit(&var, &value, frame).await.map(|s| StepOutcome::Paused(Box::new(s)))
                }
                Cmd::Frame(level) => {
                    eng.select_frame(level).await.map(|s| StepOutcome::Paused(Box::new(s)))
                }
                Cmd::Abort => {
                    let r = eng.abort().await;
                    let _ = ev.send(Event::Finished(match r {
                        StepOutcome::Finished(r) => r,
                        StepOutcome::Paused(_) => Err("exécution interrompue".into()),
                    }));
                    break;
                }
            };
            match res {
                Ok(StepOutcome::Paused(s)) => {
                    let _ = ev.send(Event::Paused(s));
                }
                Ok(StepOutcome::Finished(r)) => {
                    let _ = ev.send(Event::Finished(r));
                    finished = true;
                }
                Err(e) => {
                    let _ = ev.send(Event::Error(format!("{e:#}")));
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Source,
    Vars,
    Stack,
}

enum Phase {
    Loading,
    /// Saisie des arguments ; `field` = indice dans `values`, `len` = choix du mode.
    Args,
    Running,
    Paused,
    Finished,
}

/// Session de débogage affichée.
pub struct DebugPanel {
    title: String,
    phase: Phase,
    info: Option<FuncInfo>,
    values: Vec<String>,
    /// Ligne sélectionnée du formulaire (arguments puis mode).
    field: usize,
    indirect: bool,
    snap: Option<Box<Snapshot>>,
    result: Option<std::result::Result<QueryResult, String>>,
    message: String,
    error: bool,
    focus: Focus,
    cursor: usize,
    var_sel: usize,
    stack_sel: usize,
    /// Édition de la valeur d'une variable : (nom, saisie).
    edit: Option<(String, String)>,
    canceller: Option<Canceller>,
    rt: tokio::runtime::Handle,
    cmd_tx: UnboundedSender<Cmd>,
    ev_rx: Receiver<Event>,
    /// Coloration de la source courante (clé : oid de la fonction).
    highlighted: Option<(u32, Vec<Line<'static>>)>,
}

impl DebugPanel {
    /// Ouvre une session : `server` doit déjà porter le mot de passe et l'adresse du tunnel.
    pub fn open(
        rt: &tokio::runtime::Handle,
        server: Server,
        db: String,
        oid: u32,
        title: String,
    ) -> Self {
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ev_tx, ev_rx) = channel();
        rt.spawn(worker(server, db, oid, cmd_rx, ev_tx));
        DebugPanel {
            title,
            phase: Phase::Loading,
            info: None,
            values: Vec::new(),
            field: 0,
            indirect: false,
            snap: None,
            result: None,
            message: "Connexion…".into(),
            error: false,
            focus: Focus::Source,
            cursor: 0,
            var_sel: 0,
            stack_sel: 0,
            edit: None,
            canceller: None,
            rt: rt.clone(),
            cmd_tx,
            ev_rx,
            highlighted: None,
        }
    }

    fn set_msg(&mut self, msg: impl Into<String>, error: bool) {
        self.message = msg.into();
        self.error = error;
    }

    fn input_fields(&self) -> usize {
        self.info.as_ref().map_or(0, |i| i.args.len())
    }

    /// Traite les messages du moteur.
    pub fn tick(&mut self) {
        while let Ok(ev) = self.ev_rx.try_recv() {
            match ev {
                Event::Info(info) => {
                    self.values = vec![String::new(); info.args.len()];
                    self.indirect = info.is_trigger;
                    self.field =
                        info.args.iter().position(FuncArg::is_input).unwrap_or(info.args.len());
                    self.info = Some(*info);
                    self.phase = Phase::Args;
                    self.set_msg(
                        if self.indirect {
                            "Fonction trigger : débogage indirect (attente d'un appel par une autre session)."
                        } else {
                            "Saisir les arguments puis Entrée (vide = NULL, « = » devant = expression SQL)."
                        },
                        false,
                    );
                }
                Event::Waiting(c) => {
                    self.canceller = Some(c);
                    self.phase = Phase::Running;
                    self.set_msg(
                        if self.indirect {
                            "En attente d'un appel de la fonction par une autre session… (Échap pour annuler)"
                        } else {
                            "Démarrage…"
                        },
                        false,
                    );
                }
                Event::Paused(s) => {
                    let new_pos = self.snap.as_ref().map(|o| (o.frame.func, o.frame.line))
                        != Some((s.frame.func, s.frame.line));
                    if new_pos {
                        self.cursor = usize::try_from(s.frame.line - 1).unwrap_or(0);
                    }
                    if self.stack_sel >= s.stack.len() {
                        self.stack_sel = 0;
                    }
                    self.var_sel = self.var_sel.min(s.vars.len().saturating_sub(1));
                    self.snap = Some(s);
                    self.phase = Phase::Paused;
                    if !self.error {
                        self.set_msg("", false);
                    }
                }
                Event::Finished(r) => {
                    self.set_msg(
                        match &r {
                            Ok(_) => {
                                "Exécution terminée. r : relancer · Échap : fermer".to_string()
                            }
                            Err(e) => format!("Exécution terminée avec erreur : {e}"),
                        },
                        r.is_err(),
                    );
                    self.result = Some(r);
                    self.phase = Phase::Finished;
                    self.canceller = None;
                }
                Event::Error(e) => {
                    self.set_msg(e, true);
                    if matches!(self.phase, Phase::Running) && self.snap.is_some() {
                        self.phase = Phase::Paused;
                    }
                }
                Event::StartFailed(e) => {
                    let e = if e.contains("canceling statement due to user request") {
                        "Attente annulée.".to_string()
                    } else {
                        e
                    };
                    if self.info.is_none() {
                        self.set_msg(e, true);
                        self.phase = Phase::Finished;
                    } else {
                        self.set_msg(e, true);
                        self.phase = Phase::Args;
                    }
                    self.canceller = None;
                }
            }
        }
    }

    fn send(&mut self, cmd: Cmd) {
        self.phase = Phase::Running;
        self.error = false;
        self.message = "…".into();
        let _ = self.cmd_tx.send(cmd);
    }

    fn start(&mut self) {
        let Some(info) = &self.info else { return };
        let call = (!self.indirect).then(|| build_call(info, &self.values));
        self.snap = None;
        self.result = None;
        self.highlighted = None;
        self.send(Cmd::Start { call });
    }

    /// Cadre affiché : celui sélectionné dans la pile (ou le cadre courant).
    fn shown_frame(&self) -> Option<DbgFrame> {
        self.snap.as_ref().map(|s| s.frame.clone())
    }

    /// Gère une touche ; renvoie `true` pour fermer l'écran.
    pub fn on_key(&mut self, key: KeyEvent) -> bool {
        if let Some((name, buf)) = &mut self.edit {
            match key.code {
                KeyCode::Esc => self.edit = None,
                KeyCode::Enter => {
                    let (var, value) = (name.clone(), buf.clone());
                    self.edit = None;
                    if let Some(frame) = self.shown_frame() {
                        self.send(Cmd::Deposit { var, value, frame });
                    }
                }
                KeyCode::Backspace => {
                    buf.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => buf.push(c),
                _ => {}
            }
            return false;
        }
        match self.phase {
            Phase::Loading => key.code == KeyCode::Esc,
            Phase::Args => self.on_args_key(key),
            Phase::Running => {
                if key.code == KeyCode::Esc {
                    if let Some(c) = &self.canceller {
                        let c = c.clone();
                        self.rt.spawn(async move {
                            let _ = c.cancel().await;
                        });
                    }
                    if self.snap.is_some() {
                        let _ = self.cmd_tx.send(Cmd::Abort);
                    }
                    self.set_msg("Arrêt demandé…", false);
                }
                false
            }
            Phase::Paused => self.on_paused_key(key),
            Phase::Finished => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => true,
                KeyCode::Char('r') if self.info.is_some() => {
                    self.phase = Phase::Args;
                    self.set_msg("Relancer : Entrée", false);
                    false
                }
                _ => false,
            },
        }
    }

    fn on_args_key(&mut self, key: KeyEvent) -> bool {
        let n = self.input_fields();
        let Some(info) = &self.info else { return key.code == KeyCode::Esc };
        let inputs: Vec<usize> = info
            .args
            .iter()
            .enumerate()
            .filter(|(_, a)| a.is_input())
            .map(|(i, _)| i)
            .chain(std::iter::once(n))
            .collect();
        let pos = inputs.iter().position(|&i| i == self.field).unwrap_or(inputs.len() - 1);
        match key.code {
            KeyCode::Esc => return true,
            KeyCode::Up | KeyCode::BackTab => self.field = inputs[pos.saturating_sub(1)],
            KeyCode::Down | KeyCode::Tab => self.field = inputs[(pos + 1).min(inputs.len() - 1)],
            KeyCode::Enter => self.start(),
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if self.field == n => {
                if !info.is_trigger {
                    self.indirect = !self.indirect;
                }
            }
            KeyCode::Backspace if self.field < n => {
                self.values[self.field].pop();
            }
            KeyCode::Char(c)
                if self.field < n && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.values[self.field].push(c);
            }
            _ => {}
        }
        false
    }

    fn on_paused_key(&mut self, key: KeyEvent) -> bool {
        let Some(snap) = &self.snap else { return false };
        let src_len = snap.source.len();
        let (nvars, nstack) = (snap.vars.len(), snap.stack.len());
        match key.code {
            KeyCode::F(7) | KeyCode::Char('i') => self.send(Cmd::Step(StepKind::Into)),
            KeyCode::F(8) | KeyCode::Char('o') => self.send(Cmd::Step(StepKind::Over)),
            KeyCode::F(5) | KeyCode::Char('c') => self.send(Cmd::Step(StepKind::Continue)),
            KeyCode::F(9) | KeyCode::Char('b') => {
                let frame = snap.frame.clone();
                let (func, line) = (frame.func, self.cursor as i32 + 1);
                self.send(Cmd::Toggle { func, line, frame });
            }
            KeyCode::Esc => self.send(Cmd::Abort),
            KeyCode::Tab => {
                self.focus = match self.focus {
                    Focus::Source => Focus::Vars,
                    Focus::Vars => Focus::Stack,
                    Focus::Stack => Focus::Source,
                }
            }
            KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Source => Focus::Stack,
                    Focus::Vars => Focus::Source,
                    Focus::Stack => Focus::Vars,
                }
            }
            KeyCode::Up | KeyCode::Char('k') => match self.focus {
                Focus::Source => self.cursor = self.cursor.saturating_sub(1),
                Focus::Vars => self.var_sel = self.var_sel.saturating_sub(1),
                Focus::Stack => self.stack_sel = self.stack_sel.saturating_sub(1),
            },
            KeyCode::Down | KeyCode::Char('j') => match self.focus {
                Focus::Source => self.cursor = (self.cursor + 1).min(src_len.saturating_sub(1)),
                Focus::Vars => self.var_sel = (self.var_sel + 1).min(nvars.saturating_sub(1)),
                Focus::Stack => self.stack_sel = (self.stack_sel + 1).min(nstack.saturating_sub(1)),
            },
            KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(10),
            KeyCode::PageDown => self.cursor = (self.cursor + 10).min(src_len.saturating_sub(1)),
            KeyCode::Enter => match self.focus {
                Focus::Vars => {
                    if let Some(v) = snap.vars.get(self.var_sel) {
                        if v.is_const {
                            self.set_msg(format!("« {} » est une constante.", v.name), true);
                        } else {
                            self.edit = Some((v.name.clone(), v.value.clone().unwrap_or_default()));
                        }
                    }
                }
                Focus::Stack => {
                    if let Some(fr) = snap.stack.get(self.stack_sel) {
                        let level = fr.level;
                        self.send(Cmd::Frame(level));
                    }
                }
                Focus::Source => {}
            },
            _ => {}
        }
        false
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        crate::mouse::popup(f, area);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(format!(" Débogueur · {} ", self.title))
            .border_style(Style::default().fg(Color::Magenta));
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [body, status, help] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(1), Constraint::Length(1)])
                .areas(inner);

        match self.phase {
            Phase::Loading => {}
            Phase::Args => self.draw_args(f, body),
            _ if self.snap.is_some() || self.result.is_some() => self.draw_session(f, body),
            _ => {}
        }
        let style = if self.error {
            Style::default().fg(Color::Red)
        } else {
            Style::default().fg(Color::Yellow)
        };
        f.render_widget(Paragraph::new(self.message.as_str()).style(style), status);
        let keys = match (&self.phase, &self.edit) {
            (_, Some(_)) => "Entrée valider · Échap annuler",
            (Phase::Args, _) => "↑↓ champ · Espace mode · Entrée lancer · Échap fermer",
            (Phase::Paused, _) => {
                "F7/i entrer · F8/o passer · F5/c continuer · F9/b point d'arrêt · Tab panneau · Entrée modifier/cadre · Échap arrêter"
            }
            (Phase::Running, _) => "Échap arrêter",
            (Phase::Finished, _) => "r relancer · Échap fermer",
            (Phase::Loading, _) => "Échap fermer",
        };
        f.render_widget(Paragraph::new(keys).style(Style::default().fg(Color::DarkGray)), help);
        if self.edit.is_none() {
            let items: &[(&str, KeyCode)] = match self.phase {
                Phase::Args => &[("Entrée lancer", KeyCode::Enter), ("Échap fermer", KeyCode::Esc)],
                Phase::Paused => &[
                    ("F7/i entrer", KeyCode::F(7)),
                    ("F8/o passer", KeyCode::F(8)),
                    ("F5/c continuer", KeyCode::F(5)),
                    ("F9/b point d'arrêt", KeyCode::F(9)),
                    ("Échap arrêter", KeyCode::Esc),
                ],
                Phase::Running => &[("Échap arrêter", KeyCode::Esc)],
                Phase::Finished => {
                    &[("r relancer", KeyCode::Char('r')), ("Échap fermer", KeyCode::Esc)]
                }
                Phase::Loading => &[("Échap fermer", KeyCode::Esc)],
            };
            crate::mouse::help_bar(help, keys, items);
        }
    }

    /// Touches `Tab` pour passer du panneau actif à `to` (souris).
    fn tabs_to(&self, to: Focus) -> Vec<KeyCode> {
        let idx = |f: Focus| match f {
            Focus::Source => 0,
            Focus::Vars => 1,
            Focus::Stack => 2,
        };
        vec![KeyCode::Tab; (idx(to) + 3 - idx(self.focus)) % 3]
    }

    /// Lignes cliquables d'un panneau en pause : clic = sélectionner, double-clic = `extra`.
    #[allow(clippy::too_many_arguments)]
    fn mouse_rows(
        &self,
        inner: Rect,
        panel: Focus,
        top: usize,
        len: usize,
        sel: usize,
        double: &[KeyCode],
    ) {
        if !matches!(self.phase, Phase::Paused) || self.edit.is_some() {
            return;
        }
        let tabs = self.tabs_to(panel);
        crate::mouse::wheel(inner, tabs.clone());
        for i in top..len.min(top + inner.height as usize) {
            let row = Rect::new(inner.x, inner.y + (i - top) as u16, inner.width, 1);
            let mut keys = tabs.clone();
            keys.extend(crate::mouse::steps(sel, i, KeyCode::Up, KeyCode::Down));
            if panel == Focus::Source {
                // Gouttière (● ▶) : point d'arrêt sur la ligne.
                crate::mouse::keys(row, keys.clone());
                keys.push(KeyCode::F(9));
                crate::mouse::keys(Rect { width: 2.min(row.width), ..row }, keys);
            } else {
                crate::mouse::keys_double(row, keys, double.to_vec());
            }
        }
    }

    fn draw_args(&self, f: &mut Frame, area: Rect) {
        let Some(info) = &self.info else { return };
        let n = info.args.len();
        crate::mouse::arrow_nav();
        let mut lines = vec![
            Line::from(vec![
                Span::styled(
                    if info.is_procedure { "Procédure " } else { "Fonction " },
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(info.qualified.clone(), Style::default().add_modifier(Modifier::BOLD)),
            ]),
            Line::default(),
        ];
        if !self.indirect {
            if info.args.iter().all(|a| !a.is_input()) {
                lines
                    .push(Line::styled("  (aucun argument)", Style::default().fg(Color::DarkGray)));
            }
            for (i, a) in info.args.iter().enumerate().filter(|(_, a)| a.is_input()) {
                let sel = self.field == i;
                let y = area.y.saturating_add(lines.len() as u16);
                if y < area.bottom() {
                    crate::mouse::auto_field(Rect::new(area.x, y, area.width, 1), sel, None);
                }
                let name = if a.name.is_empty() { format!("${}", i + 1) } else { a.name.clone() };
                let mode = match a.mode {
                    'b' => " INOUT",
                    'v' => " VARIADIC",
                    _ => "",
                };
                lines.push(Line::from(vec![
                    Span::raw(if sel { "▸ " } else { "  " }),
                    Span::styled(format!("{name:<20}"), Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format!("{:<22}", format!("{}{mode}", a.dtype)),
                        Style::default().fg(Color::DarkGray),
                    ),
                    Span::styled(
                        if self.values[i].is_empty() && !sel {
                            "NULL".to_string()
                        } else {
                            self.values[i].clone()
                        },
                        if sel {
                            Style::default().add_modifier(Modifier::REVERSED)
                        } else if self.values[i].is_empty() {
                            Style::default().fg(Color::DarkGray)
                        } else {
                            Style::default()
                        },
                    ),
                    Span::raw(if sel { "▏" } else { "" }),
                ]));
            }
            lines.push(Line::default());
        }
        let sel = self.field == n;
        let y = area.y.saturating_add(lines.len() as u16);
        if y < area.bottom() {
            let act = (!info.is_trigger).then_some(KeyCode::Char(' '));
            crate::mouse::auto_field(Rect::new(area.x, y, area.width, 1), sel, act);
        }
        lines.push(Line::from(vec![
            Span::raw(if sel { "▸ " } else { "  " }),
            Span::styled(format!("{:<20}", "Mode"), Style::default().fg(Color::Cyan)),
            Span::styled(
                if self.indirect {
                    "indirect (attendre un appel d'une autre session)"
                } else {
                    "direct (exécuter la fonction ici)"
                },
                if sel {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default()
                },
            ),
        ]));
        if !self.indirect {
            lines.push(Line::default());
            lines.push(Line::styled(
                build_call(info, &self.values),
                Style::default().fg(Color::Green),
            ));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
    }

    fn draw_session(&mut self, f: &mut Frame, area: Rect) {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)])
                .areas(area);
        let [vars_a, stack_a] =
            Layout::vertical([Constraint::Percentage(65), Constraint::Percentage(35)]).areas(right);
        let border = |focus: Focus, title: String, me: &Self| {
            Block::bordered().title(title).border_style(
                if me.focus == focus && matches!(me.phase, Phase::Paused) {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                },
            )
        };

        // Source.
        if let Some(snap) = self.snap.clone() {
            let func = snap.frame.func;
            if self.highlighted.as_ref().map(|(f, _)| *f) != Some(func) {
                self.highlighted =
                    Some((func, crate::highlight::highlight_sql_lines(&snap.source.join("\n"))));
            }
            let hl = &self.highlighted.as_ref().unwrap().1;
            let b = border(Focus::Source, format!(" {} ", snap.frame.target), self);
            let inner = b.inner(left);
            f.render_widget(b, left);
            let h = inner.height as usize;
            let top = self.cursor.saturating_sub(h / 2).min(snap.source.len().saturating_sub(h));
            let finished = matches!(self.phase, Phase::Finished);
            let lines: Vec<Line> = (top..snap.source.len().min(top + h))
                .map(|i| {
                    let lnum = i as i32 + 1;
                    let current = !finished && lnum == snap.frame.line;
                    let bp = snap.breakpoints.contains(&(func, lnum));
                    let mut spans = vec![
                        Span::styled(if bp { "●" } else { " " }, Style::default().fg(Color::Red)),
                        Span::styled(
                            if current { "▶" } else { " " },
                            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{lnum:>4} "), Style::default().fg(Color::DarkGray)),
                    ];
                    spans.extend(hl.get(i).map(|l| l.spans.clone()).unwrap_or_default());
                    let mut line = Line::from(spans);
                    if current {
                        line = line.style(Style::default().bg(Color::Rgb(60, 60, 20)));
                    }
                    if i == self.cursor && self.focus == Focus::Source && !finished {
                        line = line.style(Style::default().add_modifier(Modifier::REVERSED));
                    }
                    line
                })
                .collect();
            f.render_widget(Paragraph::new(lines), inner);
            if !finished {
                self.mouse_rows(inner, Focus::Source, top, snap.source.len(), self.cursor, &[]);
            }
        } else {
            f.render_widget(Block::bordered().title(" Source "), left);
        }

        // Variables ou résultat.
        if let Some(res) = self.result.as_ref().filter(|_| matches!(self.phase, Phase::Finished)) {
            let b = Block::bordered().title(" Résultat ");
            let inner = b.inner(vars_a);
            f.render_widget(b, vars_a);
            let lines: Vec<Line> = match res {
                Err(e) => vec![Line::styled(e.clone(), Style::default().fg(Color::Red))],
                Ok(r) if r.columns.is_empty() => vec![Line::raw(r.message.clone())],
                Ok(r) => r
                    .rows
                    .iter()
                    .take(50)
                    .flat_map(|row| {
                        r.columns
                            .iter()
                            .zip(row)
                            .map(|(c, v)| {
                                Line::from(vec![
                                    Span::styled(
                                        format!("{c} = "),
                                        Style::default().fg(Color::Cyan),
                                    ),
                                    Span::raw(v.clone().unwrap_or_else(|| "NULL".into())),
                                ])
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect(),
            };
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        } else if let Some(snap) = &self.snap {
            let b = border(Focus::Vars, " Variables ".into(), self);
            let inner = b.inner(vars_a);
            f.render_widget(b, vars_a);
            let h = inner.height as usize;
            let top = self.var_sel.saturating_sub(h.saturating_sub(1));
            let lines: Vec<Line> = snap
                .vars
                .iter()
                .enumerate()
                .skip(top)
                .take(h)
                .map(|(i, v)| {
                    let value = match &self.edit {
                        Some((n, buf)) if i == self.var_sel && *n == v.name => format!("{buf}▏"),
                        _ => v.value.clone().unwrap_or_else(|| "NULL".into()),
                    };
                    let class = match v.class.as_str() {
                        "A" => "arg",
                        "P" => "par",
                        _ => "   ",
                    };
                    let mut line = Line::from(vec![
                        Span::styled(format!("{class} "), Style::default().fg(Color::DarkGray)),
                        Span::styled(v.name.clone(), Style::default().fg(Color::Cyan)),
                        Span::styled(
                            format!(" {} ", v.dtype),
                            Style::default().fg(Color::DarkGray),
                        ),
                        Span::raw("= "),
                        Span::styled(
                            value,
                            if v.value.is_none() {
                                Style::default().fg(Color::DarkGray)
                            } else {
                                Style::default()
                            },
                        ),
                    ]);
                    if i == self.var_sel && self.focus == Focus::Vars {
                        line = line.style(Style::default().add_modifier(Modifier::REVERSED));
                    }
                    line
                })
                .collect();
            f.render_widget(Paragraph::new(lines), inner);
            let n = snap.vars.len();
            self.mouse_rows(inner, Focus::Vars, top, n, self.var_sel, &[KeyCode::Enter]);
        }

        // Pile.
        if let Some(snap) = &self.snap {
            let b = border(Focus::Stack, " Pile d'appels ".into(), self);
            let inner = b.inner(stack_a);
            f.render_widget(b, stack_a);
            let lines: Vec<Line> = snap
                .stack
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let mut line = Line::from(vec![
                        Span::styled(
                            format!("#{} ", s.level),
                            Style::default().fg(Color::DarkGray),
                        ),
                        Span::styled(s.target.clone(), Style::default().fg(Color::Cyan)),
                        Span::raw(format!(" ligne {}", s.line)),
                        Span::styled(
                            if s.args.is_empty() {
                                String::new()
                            } else {
                                format!("  ({})", s.args)
                            },
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]);
                    if i == self.stack_sel && self.focus == Focus::Stack {
                        line = line.style(Style::default().add_modifier(Modifier::REVERSED));
                    }
                    line
                })
                .collect();
            f.render_widget(Paragraph::new(lines), inner);
            let n = snap.stack.len();
            self.mouse_rows(inner, Focus::Stack, 0, n, self.stack_sel, &[KeyCode::Enter]);
        }
    }
}

impl Drop for DebugPanel {
    /// Fermeture pendant une attente (mode indirect, cible en cours) : annule la requête
    /// du proxy. Sans cela, le processus serveur resterait bloqué dans
    /// `pldbg_wait_for_target` et garderait le point d'arrêt global.
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Cmd::Abort);
        if let Some(c) = self.canceller.take() {
            let _ = self.rt.block_on(async move {
                tokio::time::timeout(std::time::Duration::from_secs(2), c.cancel()).await
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(proc_: bool) -> FuncInfo {
        FuncInfo {
            qualified: "\"s\".\"f\"".into(),
            language: "plpgsql".into(),
            is_procedure: proc_,
            is_trigger: false,
            args: vec![
                FuncArg { name: "a".into(), mode: 'i', dtype: "integer".into() },
                FuncArg { name: "b".into(), mode: 'o', dtype: "text".into() },
                FuncArg { name: "c".into(), mode: 'v', dtype: "integer[]".into() },
            ],
        }
    }

    #[test]
    fn expressions_arguments() {
        assert_eq!(arg_expr("", "integer"), "NULL::integer");
        assert_eq!(arg_expr("l'été", "text"), "'l''été'::text");
        assert_eq!(arg_expr("=now()", "date"), "now()");
    }

    #[test]
    fn appel_fonction_et_procedure() {
        let v = vec!["3".to_string(), String::new(), "{1,2}".to_string()];
        assert_eq!(
            build_call(&info(false), &v),
            "SELECT * FROM \"s\".\"f\"('3'::integer, VARIADIC '{1,2}'::integer[])"
        );
        assert_eq!(
            build_call(&info(true), &v),
            "CALL \"s\".\"f\"('3'::integer, NULL::text, VARIADIC '{1,2}'::integer[])"
        );
    }
}
