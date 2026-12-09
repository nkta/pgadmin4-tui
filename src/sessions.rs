//! Actions sur les sessions du tableau de bord (inspiré de pgAdmin4).
//!
//! - Conservation de la sélection par `pid` lors du rafraîchissement automatique.
//! - Annulation de requête (`K` → `pg_cancel_backend(pid)`) et arrêt de session
//!   (`X` → `pg_terminate_backend(pid)`) avec confirmation `o`/`n` et protection
//!   contre l'action sur la propre session du TUI (`pg_backend_pid()`).
//! - Panneau de détail (`Entrée`) affichant la requête complète et toutes les
//!   métadonnées de `pg_stat_activity` (dont `pg_blocking_pids`), fermé par `Échap`.

use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::dashboard::Tab;
use crate::db::{Db, QueryResult};
use crate::templates::Templates;

/// Durée pendant laquelle le résultat d'un signal reste affiché dans la barre d'état
/// malgré les rafraîchissements automatiques du tableau de bord.
const STICKY_STATUS_TTL: Duration = Duration::from_secs(5);

/// Longueur maximale de l'aperçu de requête dans la boîte de confirmation.
const CONFIRM_QUERY_MAX_CHARS: usize = 64;

/// Signal PostgreSQL à envoyer à une session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSignal {
    /// `pg_cancel_backend(pid)` (`K`).
    Cancel,
    /// `pg_terminate_backend(pid)` (`X`).
    Terminate,
}

impl SessionSignal {
    pub fn template(self) -> &'static str {
        match self {
            SessionSignal::Cancel => "cancel_query.sql",
            SessionSignal::Terminate => "terminate_session.sql",
        }
    }

    pub fn verb_infinitive(self) -> &'static str {
        match self {
            SessionSignal::Cancel => "annuler la requête",
            SessionSignal::Terminate => "terminer la session",
        }
    }

    pub fn busy_label(self, pid: i32) -> String {
        match self {
            SessionSignal::Cancel => format!("Annulation requête PID {pid}"),
            SessionSignal::Terminate => format!("Arrêt session PID {pid}"),
        }
    }

    fn fn_name(self) -> &'static str {
        match self {
            SessionSignal::Cancel => "pg_cancel_backend",
            SessionSignal::Terminate => "pg_terminate_backend",
        }
    }
}

/// Résumé d'une session affiché dans la confirmation `o`/`n`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub pid: i32,
    pub user: Option<String>,
    pub database: Option<String>,
    pub query: Option<String>,
}

impl SessionSummary {
    /// Aperçu sur une ligne du début de la requête.
    pub fn query_preview(&self, max_chars: usize) -> String {
        format_query_preview(self.query.as_deref(), max_chars)
    }
}

/// Détails complets d'une session (`pg_stat_activity` + `pg_blocking_pids`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionDetail {
    pub pid: i32,
    pub datname: Option<String>,
    pub usename: Option<String>,
    pub application_name: Option<String>,
    pub client_addr: Option<String>,
    pub client_port: Option<String>,
    pub backend_start: Option<String>,
    pub xact_start: Option<String>,
    pub query_start: Option<String>,
    pub state_change: Option<String>,
    pub state: Option<String>,
    pub wait_event_type: Option<String>,
    pub wait_event: Option<String>,
    pub backend_type: Option<String>,
    pub blocked_by: Option<String>,
    pub query: Option<String>,
    pub is_own_session: bool,
}

impl SessionDetail {
    pub fn to_summary(&self) -> SessionSummary {
        SessionSummary {
            pid: self.pid,
            user: self.usename.clone(),
            database: self.datname.clone(),
            query: self.query.clone(),
        }
    }
}

/// Résultat renvoyé par PostgreSQL après un appel à `pg_cancel_backend` ou `pg_terminate_backend`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalOutcome {
    /// La fonction a renvoyé `true` (signal envoyé).
    Accepted,
    /// La fonction a renvoyé `false` (session absente ou processus non signalable).
    Rejected,
    /// Erreur de privilèges PostgreSQL.
    PermissionDenied(String),
    /// Autre erreur (connexion, SQL, ou garde interne).
    Error(String),
}

/// Résultat complet d'une action sur session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalResult {
    pub signal: SessionSignal,
    pub pid: i32,
    pub outcome: SignalOutcome,
}

impl SignalResult {
    /// Message prêt à afficher dans la barre d'état.
    pub fn status_message(&self) -> String {
        let fn_name = self.signal.fn_name();
        let pid = self.pid;
        match (&self.signal, &self.outcome) {
            (SessionSignal::Cancel, SignalOutcome::Accepted) => {
                format!("Requête du PID {pid} annulée ({fn_name} = true).")
            }
            (SessionSignal::Cancel, SignalOutcome::Rejected) => {
                format!(
                    "Annulation refusée pour le PID {pid} ({fn_name} = false : session terminée ou non annulable)."
                )
            }
            (SessionSignal::Terminate, SignalOutcome::Accepted) => {
                format!("Session PID {pid} terminée ({fn_name} = true).")
            }
            (SessionSignal::Terminate, SignalOutcome::Rejected) => {
                format!(
                    "Arrêt refusé pour le PID {pid} ({fn_name} = false : session terminée ou non terminable)."
                )
            }
            (_, SignalOutcome::PermissionDenied(msg)) => {
                format!(
                    "Droits insuffisants pour {} (PID {pid}) : {msg}",
                    self.signal.verb_infinitive()
                )
            }
            (_, SignalOutcome::Error(msg)) => {
                format!("Échec ({}, PID {pid}) : {msg}", self.signal.verb_infinitive())
            }
        }
    }
}

/// Issue du traitement d'une touche dans la grille du tableau de bord (`K`, `X`, `Entrée`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashboardKeyAction {
    /// Touche non concernée par les actions de session.
    NotHandled,
    /// Touche traitée localement (message à afficher dans la barre d'état).
    Status(String),
    /// Charger les détails complets de la session `pid` puis ouvrir le panneau.
    FetchDetail { pid: i32 },
    /// Charger les informations de la session `pid` (depuis l'onglet Verrous) avant confirmation.
    FetchForConfirm { signal: SessionSignal, pid: i32 },
}

/// Issue du traitement d'une touche lorsque le panneau de détail ou de confirmation est ouvert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionAction {
    /// Touche consommée sans changement de barre d'état.
    Consumed,
    /// Touche consommée avec un message pour la barre d'état.
    Status(String),
    /// Panneau ou confirmation fermé.
    Closed(Option<String>),
    /// Confirmation acceptée : exécuter le signal en tâche de fond.
    ExecuteSignal { signal: SessionSignal, pid: i32 },
}

#[derive(Default)]
enum PanelMode {
    #[default]
    Idle,
    Confirm {
        signal: SessionSignal,
        summary: SessionSummary,
    },
    Detail {
        detail: Box<SessionDetail>,
        scroll: u16,
    },
}

/// État des panneaux et confirmations d'actions sur les sessions du tableau de bord.
#[derive(Default)]
pub struct SessionPanel {
    mode: PanelMode,
    sticky_status: Option<(String, Instant)>,
}

impl SessionPanel {
    /// Vrai si le panneau de détail ou la boîte de confirmation est ouvert.
    pub fn is_open(&self) -> bool {
        !matches!(self.mode, PanelMode::Idle)
    }

    /// Ferme tout panneau ou confirmation ouvert et efface le statut persistant.
    pub fn close(&mut self) {
        self.mode = PanelMode::Idle;
        self.sticky_status = None;
    }

    /// Mémorise temporairement un message (résultat de `K`/`X`) pour qu'il ne soit
    /// pas immédiatement écrasé par le rafraîchissement du tableau de bord.
    pub fn keep_status(&mut self, msg: String) {
        self.sticky_status = Some((msg, Instant::now() + STICKY_STATUS_TTL));
    }

    /// Renvoie le message persistant s'il est encore valide.
    pub fn active_status(&mut self) -> Option<String> {
        let Some((msg, until)) = &self.sticky_status else {
            return None;
        };
        if Instant::now() <= *until {
            Some(msg.clone())
        } else {
            self.sticky_status = None;
            None
        }
    }

    /// Ouvre le panneau de détail pour la session récupérée depuis PostgreSQL.
    pub fn open_detail(&mut self, detail: SessionDetail) -> String {
        let pid = detail.pid;
        self.sticky_status = None;
        self.mode = PanelMode::Detail { detail: Box::new(detail), scroll: 0 };
        format!(
            "Détail de la session PID {pid} · ↑/↓ : défiler · K : annuler · X : terminer · Échap : fermer"
        )
    }

    /// Ouvre la boîte de confirmation pour le signal demandé.
    pub fn open_confirm(&mut self, signal: SessionSignal, summary: SessionSummary) -> String {
        let prompt =
            format!("Confirmer : {} du PID {} ? (o/n)", signal.verb_infinitive(), summary.pid);
        self.sticky_status = None;
        self.mode = PanelMode::Confirm { signal, summary };
        prompt
    }

    /// Traite `K`, `X` et `Entrée` dans la grille du tableau de bord.
    pub fn handle_dashboard_key(
        &mut self,
        key: KeyEvent,
        tab: Tab,
        res: &QueryResult,
        selected_row: Option<usize>,
        own_pids: &[i32],
    ) -> DashboardKeyAction {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            || key.modifiers.contains(KeyModifiers::ALT)
        {
            return DashboardKeyAction::NotHandled;
        }
        let kind = match key.code {
            KeyCode::Char('K') => Some(Err(SessionSignal::Cancel)),
            KeyCode::Char('X') => Some(Err(SessionSignal::Terminate)),
            KeyCode::Enter => Some(Ok(())),
            _ => None,
        };
        let Some(kind) = kind else {
            return DashboardKeyAction::NotHandled;
        };

        if !tab_supports_sessions(tab) {
            let msg = match kind {
                Err(_) => {
                    "Action disponible dans l'onglet Activité (1) ou Verrous (2) du tableau de bord.".to_string()
                }
                Ok(()) => {
                    "Détail de session disponible dans l'onglet Activité (1) ou Verrous (2).".to_string()
                }
            };
            self.keep_status(msg.clone());
            return DashboardKeyAction::Status(msg);
        }

        let Some(row_idx) = selected_row else {
            let msg = "Aucune session sélectionnée.".to_string();
            self.keep_status(msg.clone());
            return DashboardKeyAction::Status(msg);
        };
        let Some(pid) = extract_pid(res, row_idx) else {
            let msg = "Aucune session valide sélectionnée.".to_string();
            self.keep_status(msg.clone());
            return DashboardKeyAction::Status(msg);
        };

        match kind {
            Ok(()) => DashboardKeyAction::FetchDetail { pid },
            Err(signal) => {
                if let Err(msg) = check_not_own_session(pid, own_pids) {
                    self.keep_status(msg.clone());
                    return DashboardKeyAction::Status(msg);
                }
                if tab == Tab::Activity
                    && let Some(summary) = extract_summary_from_row(res, row_idx)
                {
                    let prompt = self.open_confirm(signal, summary);
                    return DashboardKeyAction::Status(prompt);
                }
                // Sur l'onglet Verrous, on récupère l'utilisateur, la base et la requête dans pg_stat_activity.
                DashboardKeyAction::FetchForConfirm { signal, pid }
            }
        }
    }

    /// Traite une touche lorsque la confirmation ou le panneau de détail est ouvert.
    pub fn on_key(&mut self, key: KeyEvent) -> SessionAction {
        match &mut self.mode {
            PanelMode::Idle => SessionAction::Consumed,
            PanelMode::Confirm { signal, summary } => match key.code {
                KeyCode::Char('o' | 'O') => {
                    let signal = *signal;
                    let pid = summary.pid;
                    self.mode = PanelMode::Idle;
                    SessionAction::ExecuteSignal { signal, pid }
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    self.mode = PanelMode::Idle;
                    let msg = "Action sur la session annulée.".to_string();
                    self.keep_status(msg.clone());
                    SessionAction::Closed(Some(msg))
                }
                _ => SessionAction::Consumed,
            },
            PanelMode::Detail { detail, scroll } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.mode = PanelMode::Idle;
                    SessionAction::Closed(None)
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *scroll = scroll.saturating_sub(1);
                    SessionAction::Consumed
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *scroll = scroll.saturating_add(1);
                    SessionAction::Consumed
                }
                KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(10);
                    SessionAction::Consumed
                }
                KeyCode::PageDown => {
                    *scroll = scroll.saturating_add(10);
                    SessionAction::Consumed
                }
                KeyCode::Home => {
                    *scroll = 0;
                    SessionAction::Consumed
                }
                KeyCode::Char('K') | KeyCode::Char('X')
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    let signal = if key.code == KeyCode::Char('K') {
                        SessionSignal::Cancel
                    } else {
                        SessionSignal::Terminate
                    };
                    if detail.is_own_session {
                        let pid = detail.pid;
                        return SessionAction::Status(own_session_refusal_message(pid));
                    }
                    let summary = detail.to_summary();
                    let prompt = self.open_confirm(signal, summary);
                    SessionAction::Status(prompt)
                }
                _ => SessionAction::Consumed,
            },
        }
    }

    /// Dessine la boîte de confirmation ou le panneau de détail par-dessus la zone principale.
    pub fn draw(&self, f: &mut Frame, area: Rect) {
        match &self.mode {
            PanelMode::Idle => {}
            PanelMode::Confirm { signal, summary } => draw_confirm(f, area, *signal, summary),
            PanelMode::Detail { detail, scroll } => draw_detail(f, area, detail, *scroll),
        }
    }
}

// ---------- Logique pure ----------

/// Vrai si l'onglet du tableau de bord affiche des lignes identifiées par un `pid` de session.
pub fn tab_supports_sessions(tab: Tab) -> bool {
    matches!(tab, Tab::Activity | Tab::Locks)
}

/// Ligne d'aide contextuelle affichée sous le résumé du tableau de bord.
pub fn dashboard_hint(tab: Tab) -> Option<&'static str> {
    if tab_supports_sessions(tab) {
        Some("Entrée : détail · K : annuler requête · X : terminer")
    } else {
        None
    }
}

/// Indice de la colonne `pid` dans un résultat, s'il en possède une.
fn pid_column_index(res: &QueryResult) -> Option<usize> {
    res.columns.iter().position(|c| c.eq_ignore_ascii_case("pid"))
}

/// Indice d'une colonne par nom (insensible à la casse).
fn column_index(res: &QueryResult, name: &str) -> Option<usize> {
    res.columns.iter().position(|c| c.eq_ignore_ascii_case(name))
}

/// Extrait le `pid` entier d'une ligne de résultat.
pub fn extract_pid(res: &QueryResult, row_idx: usize) -> Option<i32> {
    let col = pid_column_index(res)?;
    res.rows.get(row_idx)?.get(col)?.as_deref()?.trim().parse::<i32>().ok()
}

/// Extrait le résumé d'une session (`pid`, `usename`, `datname`, `query`) depuis la grille Activité.
pub fn extract_summary_from_row(res: &QueryResult, row_idx: usize) -> Option<SessionSummary> {
    let pid = extract_pid(res, row_idx)?;
    let row = res.rows.get(row_idx)?;
    let get = |name: &str| {
        column_index(res, name)
            .and_then(|c| row.get(c))
            .and_then(|v| v.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Some(SessionSummary {
        pid,
        user: get("usename"),
        database: get("datname"),
        query: column_index(res, "query").and_then(|c| row.get(c)).and_then(Clone::clone),
    })
}

/// Message standard lors d'un refus d'action sur la propre session du TUI.
pub fn own_session_refusal_message(pid: i32) -> String {
    format!("Action refusée : le PID {pid} correspond à la propre session de pgadmin4-tui.")
}

/// Vérifie que le `pid` ciblé n'est pas l'une des sessions propres du TUI (`pg_backend_pid()`).
pub fn check_not_own_session(pid: i32, own_pids: &[i32]) -> std::result::Result<(), String> {
    if own_pids.contains(&pid) { Err(own_session_refusal_message(pid)) } else { Ok(()) }
}

/// Calcule la nouvelle ligne sélectionnée après un rafraîchissement du tableau de bord,
/// en conservant la sélection sur le même `pid` (y compris lorsqu'un même `pid` apparaît
/// plusieurs fois, comme dans l'onglet Verrous).
pub fn preserve_selection_by_pid(
    old_res: &QueryResult,
    old_selected: Option<usize>,
    new_res: &QueryResult,
) -> Option<usize> {
    if new_res.rows.is_empty() {
        return None;
    }
    let Some(old_idx) = old_selected else {
        return Some(0);
    };
    if let Some(old_pid) = extract_pid(old_res, old_idx)
        && let Some(old_pid_col) = pid_column_index(old_res)
        && let Some(new_pid_col) = pid_column_index(new_res)
    {
        // Rang de cette ligne parmi celles partageant le même PID (utile dans l'onglet Verrous).
        let occurrence = old_res
            .rows
            .iter()
            .take(old_idx)
            .filter(|r| {
                r.get(old_pid_col)
                    .and_then(|v| v.as_deref())
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    == Some(old_pid)
            })
            .count();

        let mut matching = new_res.rows.iter().enumerate().filter_map(|(i, r)| {
            let p = r.get(new_pid_col)?.as_deref()?.trim().parse::<i32>().ok()?;
            (p == old_pid).then_some(i)
        });

        let mut found = None;
        for (seen, row_i) in matching.by_ref().enumerate() {
            found = Some(row_i);
            if seen == occurrence {
                break;
            }
        }
        if let Some(row_i) = found {
            return Some(row_i);
        }
    }
    Some(old_idx.min(new_res.rows.len() - 1))
}

/// Met en forme le début d'une requête sur une seule ligne pour la boîte de confirmation.
pub fn format_query_preview(query: Option<&str>, max_chars: usize) -> String {
    let Some(raw) = query else {
        return "(aucune requête)".into();
    };
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "(aucune requête)".into();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = collapsed.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let trimmed: String = taken.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{trimmed}…")
    } else {
        taken
    }
}

/// Interprète le booléen renvoyé par `pg_cancel_backend` / `pg_terminate_backend` en protocole texte.
pub fn parse_signal_bool(val: Option<&str>) -> bool {
    matches!(val.map(str::trim), Some("t" | "true" | "TRUE" | "1"))
}

/// Détecte si un message d'erreur PostgreSQL indique un manque de privilèges.
pub fn is_permission_error(msg: &str) -> bool {
    let lower = msg.to_lowercase();
    lower.contains("permission denied")
        || lower.contains("must be a member of")
        || lower.contains("must be a superuser")
        || lower.contains("pg_signal_backend")
        || lower.contains("droits insuffisants")
        || lower.contains("42501")
}

/// Parse la ligne renvoyée par `session_detail.sql` en [`SessionDetail`].
pub fn parse_detail_row(res: &QueryResult, is_own_session: bool) -> Option<SessionDetail> {
    let row = res.rows.first()?;
    let pid = extract_pid(res, 0)?;
    let get = |name: &str| {
        column_index(res, name)
            .and_then(|c| row.get(c))
            .and_then(|v| v.as_deref())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Some(SessionDetail {
        pid,
        datname: get("datname"),
        usename: get("usename"),
        application_name: get("application_name"),
        client_addr: get("client_addr"),
        client_port: get("client_port"),
        backend_start: get("backend_start"),
        xact_start: get("xact_start"),
        query_start: get("query_start"),
        state_change: get("state_change"),
        state: get("state"),
        wait_event_type: get("wait_event_type"),
        wait_event: get("wait_event"),
        backend_type: get("backend_type"),
        blocked_by: get("blocked_by"),
        query: column_index(res, "query").and_then(|c| row.get(c)).and_then(Clone::clone),
        is_own_session,
    })
}

/// Formate le couple `wait_event_type / wait_event`.
pub fn format_wait_event(wait_type: Option<&str>, wait_event: Option<&str>) -> String {
    match (wait_type, wait_event) {
        (Some(t), Some(e)) => format!("{t} / {e}"),
        (Some(t), None) => t.to_string(),
        (None, Some(e)) => e.to_string(),
        (None, None) => "—".into(),
    }
}

/// Formate l'adresse client (`client_addr` + `client_port`).
pub fn format_client(addr: Option<&str>, port: Option<&str>) -> String {
    match (addr, port) {
        (Some(a), Some(p)) if p != "-1" => format!("{a}:{p}"),
        (Some(a), _) => a.to_string(),
        (None, Some("-1")) => "socket local".into(),
        (None, _) => "—".into(),
    }
}

// ---------- Accès PostgreSQL ----------

/// Charge les détails complets d'une session via `templates/dashboard/*/session_detail.sql`.
pub async fn fetch_detail(
    db: &Db,
    tpl: &Templates,
    pid: i32,
    own_pids: &[i32],
) -> Result<Option<SessionDetail>> {
    let sql =
        tpl.render("dashboard", "session_detail.sql", db.version_num, minijinja::context! { pid })?;
    let res = db.run(&sql).await?;
    let is_own = pid == db.backend_pid || own_pids.contains(&pid);
    Ok(parse_detail_row(&res, is_own))
}

/// Exécute `pg_cancel_backend(pid)` ou `pg_terminate_backend(pid)` via les templates dashboard.
pub async fn send_signal(
    db: &Db,
    tpl: &Templates,
    signal: SessionSignal,
    pid: i32,
) -> SignalResult {
    if pid == db.backend_pid {
        return SignalResult {
            signal,
            pid,
            outcome: SignalOutcome::Error(own_session_refusal_message(pid)),
        };
    }
    let sql = match tpl.render(
        "dashboard",
        signal.template(),
        db.version_num,
        minijinja::context! { pid },
    ) {
        Ok(s) => s,
        Err(e) => {
            return SignalResult { signal, pid, outcome: SignalOutcome::Error(format!("{e:#}")) };
        }
    };
    match db.scalar(&sql).await {
        Ok(val) => {
            let outcome = if parse_signal_bool(val.as_deref()) {
                SignalOutcome::Accepted
            } else {
                SignalOutcome::Rejected
            };
            SignalResult { signal, pid, outcome }
        }
        Err(err) => {
            let msg = extract_pg_message(&err);
            let outcome = if is_permission_error(&msg) {
                SignalOutcome::PermissionDenied(msg)
            } else {
                SignalOutcome::Error(msg)
            };
            SignalResult { signal, pid, outcome }
        }
    }
}

fn extract_pg_message(err: &anyhow::Error) -> String {
    if let Some(pg) = err.downcast_ref::<tokio_postgres::Error>()
        && let Some(db_err) = pg.as_db_error()
    {
        return match db_err.detail() {
            Some(detail) => format!("{} ({detail})", db_err.message()),
            None => db_err.message().to_string(),
        };
    }
    format!("{err:#}")
}

// ---------- Affichage ----------

fn draw_confirm(f: &mut Frame, area: Rect, signal: SessionSignal, summary: &SessionSummary) {
    let popup = centered_rect(area, 78, 10);
    if popup.width < 12 || popup.height < 6 {
        return;
    }
    f.render_widget(Clear, popup);

    let (title, border_color, question) = match signal {
        SessionSignal::Cancel => (
            " Confirmer : Annuler la requête (pg_cancel_backend) ",
            Color::Yellow,
            "Annuler la requête en cours pour cette session ?",
        ),
        SessionSignal::Terminate => (
            " Confirmer : Terminer la session (pg_terminate_backend) ",
            Color::Red,
            "Terminer la session PostgreSQL sélectionnée ?",
        ),
    };

    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let max_query =
        inner.width.saturating_sub(14).clamp(16, CONFIRM_QUERY_MAX_CHARS as u16) as usize;
    let user = summary.user.as_deref().unwrap_or("—");
    let db = summary.database.as_deref().unwrap_or("—");
    let query_preview = summary.query_preview(max_query);

    let label = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let lines = vec![
        Line::from(Span::styled(question, Style::default().add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![Span::styled("PID         : ", label), Span::raw(summary.pid.to_string())]),
        Line::from(vec![Span::styled("Utilisateur : ", label), Span::raw(user)]),
        Line::from(vec![Span::styled("Base        : ", label), Span::raw(db)]),
        Line::from(vec![Span::styled("Requête     : ", label), Span::raw(query_preview)]),
        Line::from(""),
        Line::from(Span::styled(
            "o : confirmer · n / Échap : annuler",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_detail(f: &mut Frame, area: Rect, detail: &SessionDetail, scroll: u16) {
    let w = area.width.saturating_sub(4).clamp(20, 108);
    let h = area.height.saturating_sub(2).clamp(12, 34);
    let popup = centered_rect(area, w, h);
    if popup.width < 20 || popup.height < 10 {
        return;
    }
    f.render_widget(Clear, popup);

    let title = if detail.is_own_session {
        format!(" Détail de la session · PID {} [session TUI] ", detail.pid)
    } else {
        format!(" Détail de la session · PID {} ", detail.pid)
    };
    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title);
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);

    let label = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let mut meta_lines = Vec::new();

    let mut pid_spans =
        vec![Span::styled("PID              : ", label), Span::raw(detail.pid.to_string())];
    if detail.is_own_session {
        pid_spans.push(Span::styled(
            "  (propre session de pgadmin4-tui)",
            Style::default().fg(Color::Yellow),
        ));
    }
    meta_lines.push(Line::from(pid_spans));

    fn opt(v: &Option<String>) -> &str {
        v.as_deref().unwrap_or("—")
    }
    meta_lines.push(kv_line("Base             : ", opt(&detail.datname), label));
    meta_lines.push(kv_line("Utilisateur      : ", opt(&detail.usename), label));
    meta_lines.push(kv_line("État             : ", opt(&detail.state), label));
    meta_lines.push(kv_line("Application      : ", opt(&detail.application_name), label));
    meta_lines.push(kv_line(
        "Client           : ",
        &format_client(detail.client_addr.as_deref(), detail.client_port.as_deref()),
        label,
    ));
    meta_lines.push(kv_line("Type backend     : ", opt(&detail.backend_type), label));
    meta_lines.push(kv_line(
        "Attente          : ",
        &format_wait_event(detail.wait_event_type.as_deref(), detail.wait_event.as_deref()),
        label,
    ));

    let blocked_line = match &detail.blocked_by {
        Some(pids) if !pids.trim().is_empty() => Line::from(vec![
            Span::styled("Bloqué par (PID) : ", label),
            Span::styled(
                pids.clone(),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ),
        ]),
        _ => kv_line("Bloqué par (PID) : ", "aucun", label),
    };
    meta_lines.push(blocked_line);

    meta_lines.push(kv_line("Début session    : ", opt(&detail.backend_start), label));
    meta_lines.push(kv_line("Début tx         : ", opt(&detail.xact_start), label));
    meta_lines.push(kv_line("Début requête    : ", opt(&detail.query_start), label));
    meta_lines.push(kv_line("Changement état  : ", opt(&detail.state_change), label));

    let meta_height = (meta_lines.len() as u16).min(inner.height.saturating_sub(5));
    let [meta_area, query_area, hint_area] = Layout::vertical([
        Constraint::Length(meta_height),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(inner);

    f.render_widget(Paragraph::new(meta_lines), meta_area);

    let query_block = Block::bordered()
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Requête complète ");
    let query_text = match detail.query.as_deref() {
        Some(q) if !q.is_empty() => q,
        _ => "(aucune requête)",
    };
    let query_para = Paragraph::new(query_text)
        .block(query_block)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    f.render_widget(query_para, query_area);

    let hint = if detail.is_own_session {
        "↑/↓ : défiler · (propre session protégée) · Échap : fermer"
    } else {
        "↑/↓ : défiler · K : annuler requête · X : terminer · Échap : fermer"
    };
    f.render_widget(Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)), hint_area);
}

fn kv_line<'a>(key: &'a str, val: &str, label_style: Style) -> Line<'a> {
    Line::from(vec![Span::styled(key, label_style), Span::raw(val.to_string())])
}

fn centered_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activity_result(rows: &[(&str, &str, &str, &str)]) -> QueryResult {
        QueryResult {
            columns: vec!["pid".into(), "datname".into(), "usename".into(), "query".into()],
            rows: rows
                .iter()
                .map(|(p, d, u, q)| {
                    vec![Some((*p).into()), Some((*d).into()), Some((*u).into()), Some((*q).into())]
                })
                .collect(),
            ..QueryResult::default()
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn preserve_selection_tracks_same_pid_when_rows_shift() {
        let old = activity_result(&[
            ("101", "demo", "postgres", "SELECT 1"),
            ("102", "demo", "alice", "SELECT pg_sleep(300)"),
            ("103", "demo", "bob", "SELECT 2"),
        ]);
        // Nouvelle session PID 99 insérée avant, PID 101 disparu, PID 102 déplacé en indice 2.
        let new = activity_result(&[
            ("99", "demo", "admin", "SELECT 0"),
            ("100", "demo", "carol", "SELECT 0"),
            ("102", "demo", "alice", "SELECT pg_sleep(300)"),
            ("103", "demo", "bob", "SELECT 2"),
        ]);
        assert_eq!(preserve_selection_by_pid(&old, Some(1), &new), Some(2));
    }

    #[test]
    fn preserve_selection_clamps_when_pid_disappears() {
        let old = activity_result(&[
            ("101", "demo", "postgres", "SELECT 1"),
            ("102", "demo", "alice", "SELECT pg_sleep(300)"),
            ("103", "demo", "bob", "SELECT 2"),
        ]);
        // PID 103 (indice 2) a disparu, il ne reste que 2 lignes.
        let new = activity_result(&[
            ("101", "demo", "postgres", "SELECT 1"),
            ("102", "demo", "alice", "SELECT pg_sleep(300)"),
        ]);
        assert_eq!(preserve_selection_by_pid(&old, Some(2), &new), Some(1));
    }

    #[test]
    fn preserve_selection_empty_and_initial() {
        let empty =
            QueryResult { columns: vec!["pid".into()], rows: vec![], ..QueryResult::default() };
        let populated = activity_result(&[("101", "demo", "postgres", "SELECT 1")]);
        assert_eq!(preserve_selection_by_pid(&populated, Some(0), &empty), None);
        assert_eq!(preserve_selection_by_pid(&empty, None, &populated), Some(0));
    }

    #[test]
    fn preserve_selection_handles_duplicate_pids_in_locks() {
        let make = |rows: &[(&str, &str)]| QueryResult {
            columns: vec!["pid".into(), "locktype".into()],
            rows: rows.iter().map(|(p, l)| vec![Some((*p).into()), Some((*l).into())]).collect(),
            ..QueryResult::default()
        };
        let old = make(&[("200", "relation"), ("200", "transactionid"), ("201", "relation")]);
        let new = make(&[
            ("199", "relation"),
            ("200", "relation"),
            ("200", "transactionid"),
            ("201", "relation"),
        ]);
        // 2e verrou du PID 200 (indice 1) → se retrouve à l'indice 2.
        assert_eq!(preserve_selection_by_pid(&old, Some(1), &new), Some(2));
    }

    #[test]
    fn preserve_selection_falls_back_without_pid_column() {
        let old = QueryResult {
            columns: vec!["name".into(), "setting".into()],
            rows: vec![
                vec![Some("a".into()), Some("1".into())],
                vec![Some("b".into()), Some("2".into())],
            ],
            ..QueryResult::default()
        };
        let new = QueryResult {
            columns: vec!["name".into(), "setting".into()],
            rows: vec![vec![Some("a".into()), Some("1".into())]],
            ..QueryResult::default()
        };
        assert_eq!(preserve_selection_by_pid(&old, Some(1), &new), Some(0));
    }

    #[test]
    fn refuse_own_session_pid() {
        let own = [4242, 4243];
        let err = check_not_own_session(4242, &own).unwrap_err();
        assert!(err.contains("4242"));
        assert!(err.contains("propre session"));
        assert!(check_not_own_session(4243, &own).is_err());
        assert!(check_not_own_session(9999, &own).is_ok());
    }

    #[test]
    fn dashboard_keys_refuse_own_session_without_opening_modal() {
        let res = activity_result(&[("500", "demo", "postgres", "SELECT 1")]);
        let mut panel = SessionPanel::default();

        let act_k = panel.handle_dashboard_key(
            key(KeyCode::Char('K')),
            Tab::Activity,
            &res,
            Some(0),
            &[500],
        );
        assert!(matches!(act_k, DashboardKeyAction::Status(msg) if msg.contains("500")));
        assert!(!panel.is_open());

        let act_x = panel.handle_dashboard_key(
            key(KeyCode::Char('X')),
            Tab::Activity,
            &res,
            Some(0),
            &[500],
        );
        assert!(matches!(act_x, DashboardKeyAction::Status(msg) if msg.contains("500")));
        assert!(!panel.is_open());
    }

    #[test]
    fn dashboard_keys_open_confirm_and_execute_or_cancel() {
        let res = activity_result(&[("777", "demo", "alice", "SELECT pg_sleep(300)")]);
        let mut panel = SessionPanel::default();

        let act = panel.handle_dashboard_key(
            key(KeyCode::Char('K')),
            Tab::Activity,
            &res,
            Some(0),
            &[500],
        );
        assert!(matches!(act, DashboardKeyAction::Status(msg) if msg.contains("777")));
        assert!(panel.is_open());

        // Annulation avec 'n'
        assert!(matches!(panel.on_key(key(KeyCode::Char('n'))), SessionAction::Closed(Some(_))));
        assert!(!panel.is_open());

        // Confirmation avec 'o' sur X
        let _ = panel.handle_dashboard_key(
            key(KeyCode::Char('X')),
            Tab::Activity,
            &res,
            Some(0),
            &[500],
        );
        assert_eq!(
            panel.on_key(key(KeyCode::Char('o'))),
            SessionAction::ExecuteSignal { signal: SessionSignal::Terminate, pid: 777 }
        );
        assert!(!panel.is_open());
    }

    #[test]
    fn dashboard_keys_on_locks_and_other_tabs() {
        let locks = QueryResult {
            columns: vec!["pid".into(), "locktype".into()],
            rows: vec![vec![Some("888".into()), Some("relation".into())]],
            ..QueryResult::default()
        };
        let mut panel = SessionPanel::default();

        assert_eq!(
            panel.handle_dashboard_key(
                key(KeyCode::Char('K')),
                Tab::Locks,
                &locks,
                Some(0),
                &[500]
            ),
            DashboardKeyAction::FetchForConfirm { signal: SessionSignal::Cancel, pid: 888 }
        );
        assert_eq!(
            panel.handle_dashboard_key(key(KeyCode::Enter), Tab::Locks, &locks, Some(0), &[500]),
            DashboardKeyAction::FetchDetail { pid: 888 }
        );
        assert!(matches!(
            panel.handle_dashboard_key(key(KeyCode::Char('K')), Tab::Config, &locks, Some(0), &[500]),
            DashboardKeyAction::Status(msg) if msg.contains("Activité")
        ));
    }

    #[test]
    fn detail_panel_scroll_and_own_session_guard() {
        let mut panel = SessionPanel::default();
        let detail = SessionDetail {
            pid: 500,
            datname: Some("demo".into()),
            usename: Some("postgres".into()),
            application_name: Some("pgadmin4-tui".into()),
            client_addr: Some("127.0.0.1".into()),
            client_port: Some("54321".into()),
            backend_start: Some("2026-01-01 10:00:00 UTC".into()),
            xact_start: None,
            query_start: Some("2026-01-01 10:01:00 UTC".into()),
            state_change: Some("2026-01-01 10:01:00 UTC".into()),
            state: Some("active".into()),
            wait_event_type: Some("Activity".into()),
            wait_event: Some("ClientRead".into()),
            backend_type: Some("client backend".into()),
            blocked_by: None,
            query: Some("SELECT 1".into()),
            is_own_session: true,
        };
        panel.open_detail(detail);
        assert!(panel.is_open());

        assert!(matches!(
            panel.on_key(key(KeyCode::Char('X'))),
            SessionAction::Status(msg) if msg.contains("propre session")
        ));
        assert!(panel.is_open());

        assert_eq!(panel.on_key(key(KeyCode::Esc)), SessionAction::Closed(None));
        assert!(!panel.is_open());
    }

    #[test]
    fn query_preview_collapses_and_truncates_utf8() {
        assert_eq!(format_query_preview(None, 20), "(aucune requête)");
        assert_eq!(format_query_preview(Some("   \n\t  "), 20), "(aucune requête)");
        assert_eq!(
            format_query_preview(Some("SELECT  *\n  FROM  ventes.clients"), 40),
            "SELECT * FROM ventes.clients"
        );
        assert_eq!(format_query_preview(Some("SELECT 'éàüôî' FROM t"), 12), "SELECT 'éàü…");
    }

    #[test]
    fn signal_status_messages_and_bool_parsing() {
        assert!(parse_signal_bool(Some("t")));
        assert!(parse_signal_bool(Some("true")));
        assert!(!parse_signal_bool(Some("f")));
        assert!(!parse_signal_bool(None));

        let ok = SignalResult {
            signal: SessionSignal::Cancel,
            pid: 123,
            outcome: SignalOutcome::Accepted,
        };
        assert!(ok.status_message().contains("true"));
        assert!(ok.status_message().contains("123"));

        let nope = SignalResult {
            signal: SessionSignal::Terminate,
            pid: 123,
            outcome: SignalOutcome::Rejected,
        };
        assert!(nope.status_message().contains("false"));

        let perm = SignalResult {
            signal: SessionSignal::Cancel,
            pid: 123,
            outcome: SignalOutcome::PermissionDenied("permission denied".into()),
        };
        assert!(perm.status_message().contains("Droits insuffisants"));
        assert!(is_permission_error("must be a member of the role whose query is being canceled"));
        assert!(is_permission_error("ERROR: permission denied for function pg_terminate_backend"));
        assert!(!is_permission_error("connection closed"));
    }

    #[test]
    fn templates_render_valid_sql() {
        let tpl = Templates::new();
        let cancel = tpl
            .render("dashboard", "cancel_query.sql", 170000, minijinja::context! { pid => 12345 })
            .unwrap();
        assert!(cancel.contains("pg_cancel_backend(12345)"));

        let term = tpl
            .render(
                "dashboard",
                "terminate_session.sql",
                170000,
                minijinja::context! { pid => 12345 },
            )
            .unwrap();
        assert!(term.contains("pg_terminate_backend(12345)"));

        let detail = tpl
            .render("dashboard", "session_detail.sql", 170000, minijinja::context! { pid => 12345 })
            .unwrap();
        assert!(detail.contains("pg_blocking_pids(pid)"));
        assert!(detail.contains("WHERE"));
        assert!(detail.contains("12345"));
    }
}
