//! Mode transaction manuelle par onglet de requête (comme « Auto commit » de pgAdmin4).
//!
//! # Architecture et isolation
//!
//! - **Connexion dédiée par onglet** : chaque onglet de requête (`TabId`) obtient sa propre
//!   connexion PostgreSQL (`TxManager::conns`) lors de l'exécution de requêtes SQL (`F5`) ou de
//!   commandes transactionnelles (`F9` = `COMMIT`, `F10` = `ROLLBACK`). Deux onglets pointant
//!   vers la même base disposent donc de deux sessions backend distinctes (`pg_backend_pid()`
//!   différents) : leurs transactions sont totalement isolées.
//! - **Protection des opérations annexes** : l'arbre, les propriétés (`p`), les statistiques (`S`),
//!   les droits (`g`), l'assistant `GRANT`/`REVOKE` (`G` qui exécute son propre `BEGIN`/`COMMIT`),
//!   les formulaires DDL (`n`/`F2`/`Suppr`), la recherche (`/`), le tableau de bord (`d`),
//!   l'aperçu de table (`Entrée`), l'édition/suppression/insertion dans la grille (`e`/`D`/`a`/`i`),
//!   le catalogue d'autocomplétion et `EXPLAIN` / `EXPLAIN ANALYZE` (`F7`/`F8` qui exécute
//!   `BEGIN`/`ROLLBACK`) utilisent la connexion utilitaire partagée (`App::conns`), jamais la
//!   connexion transactionnelle de l'onglet. Aucune de ces fonctions ne peut donc casser ni
//!   annuler la transaction ouverte par l'utilisateur.
//!
//! # Suivi de l'état de transaction PostgreSQL
//!
//! `tokio-postgres` 0.7 n'expose pas l'octet d'état du message protocole `ReadyForQuery`
//! (`'I'` = inactif, `'T'` = en transaction, `'E'` = transaction en erreur).
//! De son côté, `SELECT pg_current_xact_id_if_assigned()` (ou `txid_current_if_assigned()`)
//! renvoie `NULL` pour une transaction en lecture seule (`BEGIN; SELECT 1;`) et échoue avec
//! `25P02` sur une transaction en erreur.
//!
//! Ce module combine donc deux mécanismes complémentaires :
//! 1. **Machine d'états déterministe côté client** : analyse lexicale des instructions envoyées
//!    (`BEGIN`, `START TRANSACTION`, `COMMIT`, `END`, `ROLLBACK`, `ROLLBACK TO [SAVEPOINT]`,
//!    `ABORT`, `PREPARE TRANSACTION`, en ignorant commentaires, chaînes et dollar-quoting) +
//!    inspection des erreurs PostgreSQL (`SQLSTATE 25P02`, `42601`, perte de connexion).
//! 2. **Vérification serveur non intrusive** : lorsque la connexion utilitaire du serveur est
//!    disponible, interroge `pg_catalog.pg_stat_activity.state` pour le `backend_pid` de la
//!    connexion d'onglet (`'idle'` → `Idle`, `'idle in transaction'` → `Open`,
//!    `'idle in transaction (aborted)'` → `Aborted`). Cela reflète fidèlement `ReadyForQuery`
//!    même pour une transaction en lecture seule ou un `CALL` de procédure, sans jamais perturber
//!    la connexion transactionnelle de l'onglet.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::db::{Db, QueryResult};
use crate::tabs::{ConnKey, TabId};

// ---------- Modèle d'état transactionnel ----------

/// Mode de validation d'un onglet de requête.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TxMode {
    /// Mode par défaut : chaque requête est validée automatiquement par PostgreSQL.
    #[default]
    AutoCommit,
    /// Mode transaction manuelle : la première requête ouvre implicitement `BEGIN`.
    Manual,
}

/// État courant de la transaction sur la connexion dédiée de l'onglet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TxStatus {
    /// Aucune transaction ouverte (équivalent `ReadyForQuery = 'I'`).
    #[default]
    Idle,
    /// Transaction ouverte en cours (équivalent `ReadyForQuery = 'T'`).
    Open,
    /// Transaction en erreur : PostgreSQL attend `ROLLBACK` (équivalent `ReadyForQuery = 'E'`).
    Aborted,
}

/// État transactionnel complet d'un onglet de requête.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TxState {
    pub mode: TxMode,
    pub status: TxStatus,
}

impl TxState {
    /// Vrai si l'onglet est en mode transaction manuelle (`Ctrl+K`).
    pub fn is_manual(&self) -> bool {
        self.mode == TxMode::Manual
    }

    /// Vrai si une transaction est actuellement ouverte (saine ou en erreur).
    pub fn has_open_tx(&self) -> bool {
        matches!(self.status, TxStatus::Open | TxStatus::Aborted)
    }

    /// Vrai si la transaction est en erreur et attend un `ROLLBACK`.
    pub fn is_aborted(&self) -> bool {
        self.status == TxStatus::Aborted
    }

    /// Indique s'il faut envoyer un `BEGIN` implicite avant d'exécuter `sql`.
    ///
    /// En mode manuel et à l'état `Idle`, un `BEGIN` implicite est ouvert sauf si le script
    /// est vide ou commence déjà par une commande de contrôle de transaction (`BEGIN`,
    /// `START TRANSACTION`, `COMMIT`, `END`, `ROLLBACK`, `ABORT`).
    pub fn needs_implicit_begin(&self, sql: &str) -> bool {
        if self.mode != TxMode::Manual || self.status != TxStatus::Idle {
            return false;
        }
        let cmds = classify_statements(sql);
        let Some(first) = cmds.first() else {
            return false;
        };
        !matches!(
            first,
            TxCmd::Begin | TxCmd::Commit | TxCmd::Rollback | TxCmd::RollbackToSavepoint
        )
    }

    /// Calcule le nouvel état après exécution réussie de `sql` (éventuellement précédé d'un `BEGIN` implicite).
    pub fn after_ok(&self, implicit_begin: bool, sql: &str) -> Self {
        let mut status = if implicit_begin {
            TxStatus::Open
        } else {
            self.status
        };
        for cmd in classify_statements(sql) {
            status = step_cmd_ok(status, cmd);
        }
        Self { mode: self.mode, status }
    }

    /// Calcule le nouvel état après échec de `sql` (éventuellement précédé d'un `BEGIN` implicite).
    pub fn after_err(&self, implicit_begin: bool, sql: &str, err: &PgErrorInfo) -> Self {
        if err.connection_closed {
            return Self { mode: self.mode, status: TxStatus::Idle };
        }
        if err.sqlstate.as_deref() == Some("25P02") {
            return Self { mode: self.mode, status: TxStatus::Aborted };
        }
        let cmds = classify_statements(sql);
        let was_in_tx = implicit_begin || self.has_open_tx();
        let status = if was_in_tx {
            // Dans PostgreSQL, un `COMMIT` qui échoue (ex. contrainte différée) annule
            // automatiquement la transaction et remet la session à l'état Idle.
            if cmds.len() == 1 && cmds[0] == TxCmd::Commit {
                TxStatus::Idle
            } else {
                TxStatus::Aborted
            }
        } else if cmds.first() == Some(&TxCmd::Begin)
            && cmds.len() > 1
            && err.sqlstate.as_deref() != Some("42601")
        {
            // Script multi-instructions `BEGIN; ...;` en auto-commit échouant à l'exécution
            // (hors erreur de syntaxe qui empêche toute exécution) : la transaction reste avortée.
            TxStatus::Aborted
        } else {
            TxStatus::Idle
        };
        Self { mode: self.mode, status }
    }

    /// Calcule le nouvel état après un `COMMIT` explicite (`F9`).
    pub fn after_commit(&self, ok: bool, err: Option<&PgErrorInfo>) -> Self {
        if ok {
            Self { mode: self.mode, status: TxStatus::Idle }
        } else if let Some(info) = err {
            if info.connection_closed {
                Self { mode: self.mode, status: TxStatus::Idle }
            } else {
                // Un COMMIT en erreur (ex. contrainte DEFERRABLE) referme la transaction dans PostgreSQL.
                Self { mode: self.mode, status: TxStatus::Idle }
            }
        } else {
            Self { mode: self.mode, status: TxStatus::Idle }
        }
    }

    /// Calcule le nouvel état après un `ROLLBACK` explicite (`F10`).
    pub fn after_rollback(&self, ok: bool, err: Option<&PgErrorInfo>) -> Self {
        if ok || err.is_some_and(|e| e.connection_closed) {
            Self { mode: self.mode, status: TxStatus::Idle }
        } else {
            *self
        }
    }
}

fn step_cmd_ok(status: TxStatus, cmd: TxCmd) -> TxStatus {
    match cmd {
        TxCmd::Begin => match status {
            TxStatus::Idle => TxStatus::Open,
            TxStatus::Open | TxStatus::Aborted => status,
        },
        TxCmd::Commit | TxCmd::Rollback | TxCmd::PrepareTransaction => TxStatus::Idle,
        TxCmd::RollbackToSavepoint => match status {
            TxStatus::Idle => TxStatus::Idle,
            TxStatus::Open | TxStatus::Aborted => TxStatus::Open,
        },
        TxCmd::Other => status,
    }
}

/// Informations extraites d'une erreur PostgreSQL pour faire évoluer la machine d'états.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PgErrorInfo {
    /// Code SQLSTATE PostgreSQL (ex. `"25P02"`, `"42601"`, `"57014"`), s'il existe.
    pub sqlstate: Option<String>,
    /// Vrai si la connexion au serveur a été interrompue ou fermée.
    pub connection_closed: bool,
}

impl PgErrorInfo {
    pub fn from_anyhow(err: &anyhow::Error) -> Self {
        if let Some(pg) = err.downcast_ref::<tokio_postgres::Error>() {
            let sqlstate = pg.as_db_error().map(|db| db.code().code().to_string());
            let connection_closed = pg.is_closed() || sqlstate.is_none();
            Self { sqlstate, connection_closed }
        } else {
            Self::default()
        }
    }
}

// ---------- Analyse lexicale SQL ----------

/// Catégorie transactionnelle d'une instruction SQL de premier niveau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxCmd {
    Begin,
    Commit,
    Rollback,
    RollbackToSavepoint,
    PrepareTransaction,
    Other,
}

/// Découpe un script SQL en instructions de premier niveau (séparées par `;`) et classe chacune
/// selon son effet sur la transaction.
///
/// Ignore les commentaires `--` et `/* … */` (y compris imbriqués), les chaînes `'…'` / `E'…'`,
/// les identifiants quotés `"…"` et le dollar-quoting `$$…$$` / `$tag$…$tag$`.
pub fn classify_statements(sql: &str) -> Vec<TxCmd> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut cmds = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut has_tokens = false;

    let flush = |words: &mut Vec<String>, has_tokens: &mut bool, cmds: &mut Vec<TxCmd>| {
        if *has_tokens {
            cmds.push(classify_words(words));
            words.clear();
            *has_tokens = false;
        }
    };

    while i < len {
        let b = bytes[i];
        // Espaces
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Commentaire ligne `--`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Commentaire bloc imbriqué `/* … */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Séparateur d'instruction `;`
        if b == b';' {
            flush(&mut words, &mut has_tokens, &mut cmds);
            i += 1;
            continue;
        }
        // Chaîne E'…' avec échappement antislash
        if (b == b'e' || b == b'E') && i + 1 < len && bytes[i + 1] == b'\'' {
            has_tokens = true;
            i += 2;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    i += 1;
                    if i < len && bytes[i] == b'\'' {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Chaîne simple `'…'`
        if b == b'\'' {
            has_tokens = true;
            i += 1;
            while i < len {
                if bytes[i] == b'\'' {
                    i += 1;
                    if i < len && bytes[i] == b'\'' {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Identifiant quoté `"…"`
        if b == b'"' {
            has_tokens = true;
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Dollar-quoting `$$…$$` ou `$tag$…$tag$`
        if b == b'$'
            && let Some((tag_end, tag)) = parse_dollar_tag(bytes, i)
        {
            has_tokens = true;
            i = tag_end;
            let tag_len = tag.len();
            while i + tag_len <= len {
                if &bytes[i..i + tag_len] == tag {
                    i += tag_len;
                    break;
                }
                i += 1;
            }
            if i + tag_len > len && i < len {
                i = len;
            }
            continue;
        }
        // Mot-clé / identifiant ASCII
        if b.is_ascii_alphabetic() || b == b'_' {
            has_tokens = true;
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                i += 1;
            }
            if words.len() < 3 {
                words.push(sql[start..i].to_ascii_uppercase());
            }
            continue;
        }
        // Tout autre jeton (chiffre, opérateur, parenthèse, caractère UTF-8…)
        has_tokens = true;
        i += 1;
    }

    flush(&mut words, &mut has_tokens, &mut cmds);
    cmds
}

fn parse_dollar_tag(bytes: &[u8], start: usize) -> Option<(usize, &[u8])> {
    let len = bytes.len();
    if start >= len || bytes[start] != b'$' {
        return None;
    }
    let mut j = start + 1;
    if j < len && bytes[j] == b'$' {
        return Some((j + 1, &bytes[start..=j]));
    }
    if j >= len || !(bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
        return None;
    }
    j += 1;
    while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    if j < len && bytes[j] == b'$' {
        Some((j + 1, &bytes[start..=j]))
    } else {
        None
    }
}

fn classify_words(words: &[String]) -> TxCmd {
    let w1 = words.first().map(String::as_str);
    let w2 = words.get(1).map(String::as_str);
    match (w1, w2) {
        (Some("BEGIN"), _) => TxCmd::Begin,
        (Some("START"), Some("TRANSACTION")) => TxCmd::Begin,
        (Some("COMMIT"), Some("PREPARED")) => TxCmd::Other,
        (Some("COMMIT"), _) => TxCmd::Commit,
        (Some("END"), None | Some("WORK" | "TRANSACTION" | "AND")) => TxCmd::Commit,
        (Some("ROLLBACK"), Some("TO")) => TxCmd::RollbackToSavepoint,
        (Some("ROLLBACK"), Some("PREPARED")) => TxCmd::Other,
        (Some("ROLLBACK"), _) => TxCmd::Rollback,
        (Some("ABORT"), _) => TxCmd::Rollback,
        (Some("PREPARE"), Some("TRANSACTION")) => TxCmd::PrepareTransaction,
        _ => TxCmd::Other,
    }
}

// ---------- Vérification serveur via pg_stat_activity ----------

/// Convertit la colonne `state` de `pg_catalog.pg_stat_activity` en [`TxStatus`].
pub fn parse_pg_stat_activity_state(state: &str) -> Option<TxStatus> {
    match state.trim() {
        "idle" => Some(TxStatus::Idle),
        "idle in transaction" => Some(TxStatus::Open),
        "idle in transaction (aborted)" => Some(TxStatus::Aborted),
        _ => None,
    }
}

/// Interroge `pg_stat_activity` depuis une connexion utilitaire distincte pour vérifier
/// l'état réel de la session transactionnelle `tab_backend_pid` côté PostgreSQL.
///
/// Ne touche jamais à la connexion de l'onglet et renvoie `None` en cas d'indisponibilité
/// (droits insuffisants, état transitoire `active`, etc.), laissant la machine d'états
/// côté client faire foi.
pub async fn probe_server_tx_status(util_conn: &Db, tab_backend_pid: i32) -> Option<TxStatus> {
    let sql = format!(
        "SELECT state FROM pg_catalog.pg_stat_activity WHERE pid = {tab_backend_pid}"
    );
    let state = util_conn.scalar(&sql).await.ok().flatten()?;
    parse_pg_stat_activity_state(&state)
}

// ---------- Exécution asynchrone transactionnelle ----------

/// Résultat d'une exécution SQL dans un onglet (avec `BEGIN` implicite éventuel et suivi d'état).
pub struct TxQueryOutcome {
    pub result: Result<QueryResult>,
    pub next_state: TxState,
    pub implicit_begin: bool,
    pub connection_closed: bool,
    pub elapsed_ms: u64,
}

/// Exécute une requête utilisateur sur la connexion dédiée de l'onglet en gérant le `BEGIN`
/// implicite (en mode manuel) et la mise à jour de [`TxState`].
pub async fn execute_query(
    conn: &Db,
    util_conn: Option<&Db>,
    sql: &str,
    state: TxState,
) -> TxQueryOutcome {
    let start = std::time::Instant::now();
    let implicit_begin = state.needs_implicit_begin(sql);

    if implicit_begin
        && let Err(e) = conn.run("BEGIN").await
    {
        let info = PgErrorInfo::from_anyhow(&e);
        let mut next_state = state.after_err(false, "BEGIN", &info);
        if !info.connection_closed
            && let Some(u) = util_conn
            && let Some(srv_status) = probe_server_tx_status(u, conn.backend_pid).await
        {
            next_state.status = srv_status;
        }
        return TxQueryOutcome {
            result: Err(e),
            next_state,
            implicit_begin: false,
            connection_closed: info.connection_closed,
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
    }

    match conn.run_capped(sql).await {
        Ok(res) => {
            let mut next_state = state.after_ok(implicit_begin, sql);
            if let Some(u) = util_conn
                && let Some(srv_status) = probe_server_tx_status(u, conn.backend_pid).await
            {
                next_state.status = srv_status;
            }
            TxQueryOutcome {
                result: Ok(res),
                next_state,
                implicit_begin,
                connection_closed: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
        Err(e) => {
            let info = PgErrorInfo::from_anyhow(&e);
            let mut next_state = state.after_err(implicit_begin, sql, &info);
            if !info.connection_closed
                && let Some(u) = util_conn
                && let Some(srv_status) = probe_server_tx_status(u, conn.backend_pid).await
            {
                next_state.status = srv_status;
            }
            TxQueryOutcome {
                result: Err(e),
                next_state,
                implicit_begin,
                connection_closed: info.connection_closed,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
    }
}

/// Commande transactionnelle explicite (`COMMIT` ou `ROLLBACK`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxFinishOp {
    Commit,
    Rollback,
}

impl TxFinishOp {
    pub fn sql(self) -> &'static str {
        match self {
            TxFinishOp::Commit => "COMMIT",
            TxFinishOp::Rollback => "ROLLBACK",
        }
    }

    pub fn busy_label(self) -> &'static str {
        match self {
            TxFinishOp::Commit => "COMMIT",
            TxFinishOp::Rollback => "ROLLBACK",
        }
    }

    pub fn done_label(self) -> &'static str {
        match self {
            TxFinishOp::Commit => "Transaction validée (COMMIT)",
            TxFinishOp::Rollback => "Transaction annulée (ROLLBACK)",
        }
    }
}

/// Action à effectuer après un `COMMIT` / `ROLLBACK` réussi sur un onglet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxPostAction {
    /// Rester sur l'onglet (`F9` / `F10`).
    None,
    /// Passer l'onglet en mode auto-commit (`Ctrl+K` alors qu'une tx était ouverte).
    SwitchToAutoCommit,
    /// Fermer l'onglet (`Ctrl+W` alors qu'une tx était ouverte).
    CloseTab,
}

/// Résultat d'une commande `COMMIT` / `ROLLBACK` sur un onglet.
pub struct TxControlOutcome {
    pub op: TxFinishOp,
    pub post: TxPostAction,
    pub result: Result<()>,
    pub next_state: TxState,
    pub connection_closed: bool,
    pub elapsed_ms: u64,
}

/// Exécute `COMMIT` ou `ROLLBACK` sur la connexion dédiée d'un onglet.
pub async fn execute_control(
    conn: &Db,
    util_conn: Option<&Db>,
    state: TxState,
    op: TxFinishOp,
    post: TxPostAction,
) -> TxControlOutcome {
    let start = std::time::Instant::now();
    match conn.run(op.sql()).await {
        Ok(_) => {
            let mut next_state = match op {
                TxFinishOp::Commit => state.after_commit(true, None),
                TxFinishOp::Rollback => state.after_rollback(true, None),
            };
            if let Some(u) = util_conn
                && let Some(srv_status) = probe_server_tx_status(u, conn.backend_pid).await
            {
                next_state.status = srv_status;
            }
            if post == TxPostAction::SwitchToAutoCommit && !next_state.has_open_tx() {
                next_state.mode = TxMode::AutoCommit;
            }
            TxControlOutcome {
                op,
                post,
                result: Ok(()),
                next_state,
                connection_closed: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
        Err(e) => {
            let info = PgErrorInfo::from_anyhow(&e);
            let mut next_state = match op {
                TxFinishOp::Commit => state.after_commit(false, Some(&info)),
                TxFinishOp::Rollback => state.after_rollback(false, Some(&info)),
            };
            if !info.connection_closed
                && let Some(u) = util_conn
                && let Some(srv_status) = probe_server_tx_status(u, conn.backend_pid).await
            {
                next_state.status = srv_status;
            }
            TxControlOutcome {
                op,
                post,
                result: Err(e),
                next_state,
                connection_closed: info.connection_closed,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
    }
}

/// Entrée à finaliser lors de la sortie avec plusieurs transactions ouvertes.
pub struct BatchFinishItem {
    pub tab_id: TabId,
    pub title: String,
    pub conn: Arc<Db>,
    pub op: TxFinishOp,
}

/// Résultat d'une finalisation groupée de transactions avant de quitter l'application.
pub struct BatchFinishOutcome {
    /// Onglets dont la transaction a bien été terminée.
    pub finished: Vec<TabId>,
    /// Première erreur rencontrée (empêche la fermeture pour ne pas masquer un échec de `COMMIT`).
    pub error: Option<(TabId, String, String)>,
    pub op: TxFinishOp,
}

/// Exécute `COMMIT` ou `ROLLBACK` sur chaque onglet ayant une transaction ouverte avant de quitter.
pub async fn execute_batch_finish(
    items: Vec<BatchFinishItem>,
    requested_op: TxFinishOp,
) -> BatchFinishOutcome {
    let mut finished = Vec::new();
    for item in items {
        match item.conn.run(item.op.sql()).await {
            Ok(_) => finished.push(item.tab_id),
            Err(e) => {
                return BatchFinishOutcome {
                    finished,
                    error: Some((item.tab_id, item.title, format!("{e:#}"))),
                    op: requested_op,
                };
            }
        }
    }
    BatchFinishOutcome { finished, error: None, op: requested_op }
}

// ---------- Raccourcis clavier ----------

/// Raccourci transactionnel global (utilisable depuis toute zone hors modale).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxShortcut {
    /// `Ctrl+K` : bascule auto-commit ON/OFF sur l'onglet courant.
    ToggleAutoCommit,
    /// `F9` : `COMMIT` de la transaction ouverte sur l'onglet courant.
    Commit,
    /// `F10` : `ROLLBACK` de la transaction ouverte (ou en erreur) sur l'onglet courant.
    Rollback,
}

/// Reconnaît `Ctrl+K`, `F9` et `F10`.
pub fn match_shortcut(key: KeyEvent) -> Option<TxShortcut> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match (ctrl, alt, key.code) {
        (true, false, KeyCode::Char('k' | 'K')) => Some(TxShortcut::ToggleAutoCommit),
        (false, false, KeyCode::F(9)) => Some(TxShortcut::Commit),
        (false, false, KeyCode::F(10)) => Some(TxShortcut::Rollback),
        _ => None,
    }
}

// ---------- Modale de confirmation (fermeture d'onglet / sortie / bascule auto-commit) ----------

/// Description d'un onglet ayant une transaction ouverte (pour la modale de sortie).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTxTab {
    pub tab_id: TabId,
    pub title: String,
    pub status: TxStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConfirmPurpose {
    CloseTab {
        tab_id: TabId,
        title: String,
        status: TxStatus,
        has_unsaved: bool,
    },
    SwitchAutoCommit {
        tab_id: TabId,
        title: String,
        status: TxStatus,
    },
    QuitApp {
        tabs: Vec<OpenTxTab>,
    },
}

/// Décision prise par l'utilisateur dans la modale de confirmation transactionnelle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxConfirmAction {
    /// Touche ignorée, la modale reste ouverte.
    Consumed,
    /// Annulé par l'utilisateur (`Échap` / `a` / `n`).
    Cancelled(String),
    /// Exécuter `COMMIT` ou `ROLLBACK` sur un onglet, puis effectuer `post`.
    FinishTab {
        tab_id: TabId,
        op: TxFinishOp,
        post: TxPostAction,
    },
    /// Exécuter `COMMIT` ou `ROLLBACK` sur tous les onglets listés, puis quitter.
    FinishQuit {
        tabs: Vec<OpenTxTab>,
        op: TxFinishOp,
    },
}

/// Gestionnaire des connexions dédiées par onglet et de la modale de confirmation transactionnelle.
#[derive(Default)]
pub struct TxManager {
    /// Connexion PostgreSQL dédiée par onglet (`TabId -> (ConnKey, Arc<Db>)`).
    conns: HashMap<TabId, (ConnKey, Arc<Db>)>,
    /// Modale de confirmation ouverte (fermeture d'onglet, sortie ou passage en auto-commit).
    confirm: Option<ConfirmPurpose>,
}

impl TxManager {
    pub fn new() -> Self {
        Self::default()
    }

    // ---------- Connexions dédiées par onglet ----------

    /// Renvoie la connexion dédiée de l'onglet si elle correspond toujours à `key`.
    pub fn get_conn(&self, tab_id: TabId, key: &ConnKey) -> Option<Arc<Db>> {
        self.conns
            .get(&tab_id)
            .filter(|(k, _)| k == key)
            .map(|(_, db)| db.clone())
    }

    /// Renvoie la connexion dédiée de l'onglet (quelle que soit sa cible).
    pub fn get_any_conn(&self, tab_id: TabId) -> Option<(ConnKey, Arc<Db>)> {
        self.conns.get(&tab_id).cloned()
    }

    /// Enregistre la connexion dédiée de l'onglet.
    pub fn set_conn(&mut self, tab_id: TabId, key: ConnKey, conn: Arc<Db>) {
        self.conns.insert(tab_id, (key, conn));
    }

    /// Libère la connexion dédiée d'un onglet (fermeture d'onglet ou connexion rompue).
    pub fn remove_tab(&mut self, tab_id: TabId) {
        self.conns.remove(&tab_id);
    }

    /// Version et état TLS de la connexion dédiée de l'onglet (si connectée sur `key`).
    pub fn conn_info(&self, tab_id: TabId, key: &ConnKey) -> Option<(u32, bool)> {
        self.get_conn(tab_id, key).map(|d| (d.version_num, d.ssl))
    }

    /// PIDs backend de toutes les connexions d'onglets ouvertes sur le serveur `srv`
    /// (utilisé par le tableau de bord pour empêcher de tuer ses propres sessions).
    pub fn pids_for_server(&self, srv: usize) -> Vec<i32> {
        self.conns
            .values()
            .filter(|((s, _), _)| *s == srv)
            .map(|(_, d)| d.backend_pid)
            .collect()
    }

    /// Invalide les connexions dédiées d'un serveur modifié et renvoie les `TabId` affectés.
    pub fn invalidate_server(&mut self, srv: usize) -> Vec<TabId> {
        let affected: Vec<TabId> = self
            .conns
            .iter()
            .filter(|(_, ((s, _), _))| *s == srv)
            .map(|(&id, _)| id)
            .collect();
        for id in &affected {
            self.conns.remove(id);
        }
        affected
    }

    /// Remappe les indices serveur des connexions dédiées après suppression du serveur `removed_idx`.
    /// Renvoie les `TabId` dont la connexion a été supprimée.
    pub fn remap_server_removed(&mut self, removed_idx: usize) -> Vec<TabId> {
        let mut removed_tabs = Vec::new();
        let mut next = HashMap::new();
        for (id, ((s, db), conn)) in self.conns.drain() {
            if s == removed_idx {
                removed_tabs.push(id);
            } else if s > removed_idx {
                next.insert(id, ((s - 1, db), conn));
            } else {
                next.insert(id, ((s, db), conn));
            }
        }
        self.conns = next;
        removed_tabs
    }

    // ---------- Modale de confirmation ----------

    pub fn is_open(&self) -> bool {
        self.confirm.is_some()
    }

    pub fn is_confirming_quit(&self) -> bool {
        matches!(self.confirm, Some(ConfirmPurpose::QuitApp { .. }))
    }

    /// Ouvre la confirmation de fermeture d'un onglet ayant une transaction ouverte.
    pub fn open_close_tab(
        &mut self,
        tab_id: TabId,
        title: String,
        status: TxStatus,
        has_unsaved: bool,
    ) -> String {
        let msg = if status == TxStatus::Aborted {
            format!("Transaction en erreur dans « {title} » : r (ROLLBACK et fermer) · Échap (annuler)")
        } else {
            format!(
                "Transaction ouverte dans « {title} » : c (COMMIT et fermer) · r (ROLLBACK et fermer) · Échap (annuler)"
            )
        };
        self.confirm = Some(ConfirmPurpose::CloseTab { tab_id, title, status, has_unsaved });
        msg
    }

    /// Ouvre la confirmation avant de repasser en auto-commit alors qu'une transaction est ouverte.
    pub fn open_switch_autocommit(
        &mut self,
        tab_id: TabId,
        title: String,
        status: TxStatus,
    ) -> String {
        let msg = if status == TxStatus::Aborted {
            format!(
                "Transaction en erreur dans « {title} » : r (ROLLBACK puis auto-commit) · Échap (annuler)"
            )
        } else {
            format!(
                "Transaction ouverte dans « {title} » : c (COMMIT puis auto-commit) · r (ROLLBACK puis auto-commit) · Échap (annuler)"
            )
        };
        self.confirm = Some(ConfirmPurpose::SwitchAutoCommit { tab_id, title, status });
        msg
    }

    /// Ouvre la confirmation de sortie avec une ou plusieurs transactions ouvertes.
    pub fn open_quit(&mut self, tabs: Vec<OpenTxTab>) -> String {
        let all_aborted = tabs.iter().all(|t| t.status == TxStatus::Aborted);
        let msg = if all_aborted {
            format!(
                "{} transaction(s) en erreur : r (ROLLBACK et quitter) · Échap (annuler)",
                tabs.len()
            )
        } else {
            format!(
                "{} transaction(s) ouverte(s) : c (COMMIT et quitter) · r (ROLLBACK et quitter) · Échap (annuler)",
                tabs.len()
            )
        };
        self.confirm = Some(ConfirmPurpose::QuitApp { tabs });
        msg
    }

    /// Traite une touche lorsque la modale de confirmation transactionnelle est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> TxConfirmAction {
        let Some(purpose) = self.confirm.clone() else {
            return TxConfirmAction::Consumed;
        };
        let commit_allowed = match &purpose {
            ConfirmPurpose::CloseTab { status, .. }
            | ConfirmPurpose::SwitchAutoCommit { status, .. } => *status != TxStatus::Aborted,
            ConfirmPurpose::QuitApp { tabs } => tabs.iter().any(|t| t.status == TxStatus::Open),
        };
        match key.code {
            KeyCode::Char('c' | 'C') | KeyCode::F(9) if commit_allowed => {
                self.confirm = None;
                match purpose {
                    ConfirmPurpose::CloseTab { tab_id, .. } => TxConfirmAction::FinishTab {
                        tab_id,
                        op: TxFinishOp::Commit,
                        post: TxPostAction::CloseTab,
                    },
                    ConfirmPurpose::SwitchAutoCommit { tab_id, .. } => TxConfirmAction::FinishTab {
                        tab_id,
                        op: TxFinishOp::Commit,
                        post: TxPostAction::SwitchToAutoCommit,
                    },
                    ConfirmPurpose::QuitApp { tabs } => {
                        TxConfirmAction::FinishQuit { tabs, op: TxFinishOp::Commit }
                    }
                }
            }
            KeyCode::Char('r' | 'R') | KeyCode::F(10) => {
                self.confirm = None;
                match purpose {
                    ConfirmPurpose::CloseTab { tab_id, .. } => TxConfirmAction::FinishTab {
                        tab_id,
                        op: TxFinishOp::Rollback,
                        post: TxPostAction::CloseTab,
                    },
                    ConfirmPurpose::SwitchAutoCommit { tab_id, .. } => TxConfirmAction::FinishTab {
                        tab_id,
                        op: TxFinishOp::Rollback,
                        post: TxPostAction::SwitchToAutoCommit,
                    },
                    ConfirmPurpose::QuitApp { tabs } => {
                        TxConfirmAction::FinishQuit { tabs, op: TxFinishOp::Rollback }
                    }
                }
            }
            KeyCode::Esc | KeyCode::Char('a' | 'A' | 'n' | 'N') => {
                self.confirm = None;
                let msg = match purpose {
                    ConfirmPurpose::CloseTab { .. } => "Fermeture de l'onglet annulée.",
                    ConfirmPurpose::SwitchAutoCommit { .. } => {
                        "Passage en auto-commit annulé (transaction conservée)."
                    }
                    ConfirmPurpose::QuitApp { .. } => "Sortie annulée.",
                };
                TxConfirmAction::Cancelled(msg.into())
            }
            _ => TxConfirmAction::Consumed,
        }
    }

    /// Dessine la fenêtre modale de confirmation transactionnelle.
    pub fn draw(&self, f: &mut Frame, area: Rect) {
        let Some(purpose) = &self.confirm else {
            return;
        };
        let (title, border_color, body_lines, hint) = match purpose {
            ConfirmPurpose::CloseTab { title, status, has_unsaved, .. } => {
                let extra = if *has_unsaved {
                    " (+ modifications non enregistrées)"
                } else {
                    ""
                };
                if *status == TxStatus::Aborted {
                    (
                        " Transaction en erreur — Fermer l'onglet ",
                        Color::Red,
                        vec![
                            Line::from(format!(
                                "L'onglet « {title} » a une transaction en erreur{extra}."
                            )),
                            Line::from(Span::styled(
                                "PostgreSQL exige un ROLLBACK (COMMIT impossible).",
                                Style::default().fg(Color::LightRed),
                            )),
                        ],
                        "r / F10 : ROLLBACK et fermer · Échap / a : annuler",
                    )
                } else {
                    (
                        " Transaction ouverte — Fermer l'onglet ",
                        Color::Yellow,
                        vec![Line::from(format!(
                            "L'onglet « {title} » a une transaction ouverte{extra}. Que faire ?"
                        ))],
                        "c / F9 : COMMIT et fermer · r / F10 : ROLLBACK et fermer · Échap / a : annuler",
                    )
                }
            }
            ConfirmPurpose::SwitchAutoCommit { title, status, .. } => {
                if *status == TxStatus::Aborted {
                    (
                        " Transaction en erreur — Mode auto-commit ",
                        Color::Red,
                        vec![
                            Line::from(format!(
                                "L'onglet « {title} » a une transaction en erreur."
                            )),
                            Line::from(Span::styled(
                                "Annule la transaction avant de repasser en auto-commit.",
                                Style::default().fg(Color::LightRed),
                            )),
                        ],
                        "r / F10 : ROLLBACK puis auto-commit · Échap / a : annuler",
                    )
                } else {
                    (
                        " Transaction ouverte — Mode auto-commit ",
                        Color::Yellow,
                        vec![Line::from(format!(
                            "L'onglet « {title} » a une transaction ouverte. Valider ou annuler avant l'auto-commit ?"
                        ))],
                        "c / F9 : COMMIT puis auto-commit · r / F10 : ROLLBACK puis auto-commit · Échap / a : annuler",
                    )
                }
            }
            ConfirmPurpose::QuitApp { tabs } => {
                let any_aborted = tabs.iter().any(|t| t.status == TxStatus::Aborted);
                let any_open = tabs.iter().any(|t| t.status == TxStatus::Open);
                let list = tabs
                    .iter()
                    .map(|t| {
                        let st = if t.status == TxStatus::Aborted {
                            "tx en erreur"
                        } else {
                            "tx ouverte"
                        };
                        format!("{} ({st})", t.title)
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let (title, color) = if any_aborted {
                    (" Transaction(s) en erreur — Quitter ", Color::Red)
                } else {
                    (" Transaction(s) ouverte(s) — Quitter ", Color::Yellow)
                };
                let mut lines = vec![Line::from(format!(
                    "Transaction(s) non terminée(s) : {list}"
                ))];
                let hint = if !any_open {
                    lines.push(Line::from(Span::styled(
                        "Les transactions en erreur ne peuvent qu'être annulées (ROLLBACK).",
                        Style::default().fg(Color::LightRed),
                    )));
                    "r / F10 : ROLLBACK et quitter · Échap / a : annuler (2e Ctrl+C force)"
                } else if any_aborted {
                    lines.push(Line::from(Span::styled(
                        "Note : « c » valide les tx ouvertes et fait ROLLBACK sur les tx en erreur.",
                        Style::default().fg(Color::Yellow),
                    )));
                    "c / F9 : COMMIT (+ ROLLBACK erreurs) · r / F10 : ROLLBACK tout · Échap / a : annuler"
                } else {
                    "c / F9 : COMMIT tout et quitter · r / F10 : ROLLBACK tout et quitter · Échap / a : annuler"
                };
                (title, color, lines, hint)
            }
        };

        let height = (body_lines.len() as u16 + 4).min(area.height);
        let popup = centered_rect(area, 82, height.max(5));
        if popup.width < 10 || popup.height < 4 {
            return;
        }
        f.render_widget(Clear, popup);
        let block = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color))
            .title(title);
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let mut lines = body_lines;
        lines.push(Line::from(Span::styled(
            hint,
            Style::default().fg(Color::DarkGray),
        )));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}

fn centered_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

// ---------- Mise en forme UI (titre de l'éditeur et bordure) ----------

/// Construit la ligne de titre de l'éditeur avec l'indicateur de mode et d'état transactionnel :
/// - `auto-commit` ou `TRANSACTION` (en jaune gras),
/// - `tx ouverte` (en jaune) lorsqu'une transaction est active,
/// - `tx en erreur (F10 : ROLLBACK)` (en rouge vif) lorsqu'elle est avortée.
pub fn editor_title_line(base: String, tx: &TxState) -> Line<'static> {
    let trimmed = base.trim_end().to_string();
    let mut spans = vec![Span::raw(trimmed), Span::raw(" · ")];

    match tx.mode {
        TxMode::AutoCommit => {
            spans.push(Span::styled("auto-commit", Style::default().fg(Color::DarkGray)));
        }
        TxMode::Manual => {
            let style = if tx.is_aborted() {
                Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled("TRANSACTION", style));
        }
    }

    match tx.status {
        TxStatus::Idle => {
            spans.push(Span::raw(" "));
        }
        TxStatus::Open => {
            spans.push(Span::raw(" · "));
            spans.push(Span::styled(
                "tx ouverte",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(" "));
        }
        TxStatus::Aborted => {
            spans.push(Span::raw(" · "));
            spans.push(Span::styled(
                " tx en erreur (F10 : ROLLBACK) ",
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(" "));
        }
    }

    Line::from(spans)
}

/// Couleur de la bordure du bloc éditeur : rouge vif si la transaction est en erreur,
/// cyan si l'éditeur a le focus, gris foncé sinon.
pub fn editor_border_color(tx: &TxState, focused: bool) -> Color {
    if tx.is_aborted() {
        Color::Red
    } else if focused {
        Color::Cyan
    } else {
        Color::DarkGray
    }
}

/// Construit la barre d'état après une requête exécutée en mode transactionnel.
pub fn format_query_status(base: String, state: &TxState, implicit_begin: bool) -> String {
    match state.status {
        TxStatus::Open if implicit_begin => {
            format!("{base} · BEGIN (tx ouverte · F9 : COMMIT · F10 : ROLLBACK)")
        }
        TxStatus::Open => format!("{base} · tx ouverte (F9 : COMMIT · F10 : ROLLBACK)"),
        TxStatus::Aborted => format!("{base} · tx en erreur (F10 : ROLLBACK requis)"),
        TxStatus::Idle => base,
    }
}

// ---------- Tests ----------

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn sql_classifier_handles_comments_quotes_and_dollar_quoting() {
        assert_eq!(
            classify_statements("-- ROLLBACK;\n/* BEGIN; /* nested COMMIT; */ */\nSELECT 'BEGIN; COMMIT;';"),
            vec![TxCmd::Other]
        );
        assert_eq!(
            classify_statements("DO $$ BEGIN PERFORM 1; END; $$;"),
            vec![TxCmd::Other]
        );
        assert_eq!(
            classify_statements("CREATE FUNCTION f() RETURNS void AS $fn$ BEGIN COMMIT; END; $fn$ LANGUAGE plpgsql;"),
            vec![TxCmd::Other]
        );
        assert_eq!(
            classify_statements("BEGIN; INSERT INTO t VALUES (E'it\\'s; COMMIT'); COMMIT;"),
            vec![TxCmd::Begin, TxCmd::Other, TxCmd::Commit]
        );
        assert_eq!(
            classify_statements("START TRANSACTION ISOLATION LEVEL SERIALIZABLE;"),
            vec![TxCmd::Begin]
        );
        assert_eq!(
            classify_statements("ROLLBACK TO SAVEPOINT sp1; ROLLBACK TO sp2; ROLLBACK WORK;"),
            vec![TxCmd::RollbackToSavepoint, TxCmd::RollbackToSavepoint, TxCmd::Rollback]
        );
        assert_eq!(
            classify_statements("ABORT; END TRANSACTION; PREPARE TRANSACTION 'gid1';"),
            vec![TxCmd::Rollback, TxCmd::Commit, TxCmd::PrepareTransaction]
        );
        assert_eq!(
            classify_statements("COMMIT PREPARED 'gid1'; ROLLBACK PREPARED 'gid2';"),
            vec![TxCmd::Other, TxCmd::Other]
        );
        assert_eq!(classify_statements("  ; ; -- vide\n "), vec![]);
    }

    #[test]
    fn state_machine_manual_implicit_begin_commit_rollback_and_errors() {
        let mut st = TxState { mode: TxMode::Manual, status: TxStatus::Idle };

        // Première requête en mode manuel -> BEGIN implicite.
        assert!(st.needs_implicit_begin("SELECT 1;"));
        assert!(!st.needs_implicit_begin("BEGIN; SELECT 1;"));
        assert!(!st.needs_implicit_begin("START TRANSACTION;"));
        assert!(!st.needs_implicit_begin("COMMIT;"));
        assert!(!st.needs_implicit_begin("ROLLBACK;"));
        assert!(!st.needs_implicit_begin("   "));

        // SELECT 1 réussit -> tx ouverte.
        st = st.after_ok(true, "SELECT 1;");
        assert_eq!(st.status, TxStatus::Open);
        assert!(st.has_open_tx());
        assert!(!st.needs_implicit_begin("INSERT INTO t VALUES (1);"));

        // Requête suivante en erreur -> tx en erreur (Aborted).
        let sql_err = PgErrorInfo { sqlstate: Some("22012".into()), connection_closed: false };
        st = st.after_err(false, "SELECT 1/0;", &sql_err);
        assert_eq!(st.status, TxStatus::Aborted);
        assert!(st.is_aborted());
        assert!(st.has_open_tx());

        // Nouvelle requête pendant tx en erreur -> 25P02, reste Aborted.
        let aborted_err = PgErrorInfo { sqlstate: Some("25P02".into()), connection_closed: false };
        st = st.after_err(false, "SELECT 2;", &aborted_err);
        assert_eq!(st.status, TxStatus::Aborted);

        // ROLLBACK TO SAVEPOINT rétablit Open.
        let recovered = st.after_ok(false, "ROLLBACK TO SAVEPOINT sp1;");
        assert_eq!(recovered.status, TxStatus::Open);

        // F10 ROLLBACK remet à Idle en conservant mode Manual.
        st = st.after_rollback(true, None);
        assert_eq!(st.status, TxStatus::Idle);
        assert_eq!(st.mode, TxMode::Manual);
        assert!(!st.has_open_tx());

        // Nouvelle requête ouvre à nouveau une tx, puis F9 COMMIT la ferme.
        st = st.after_ok(true, "INSERT INTO t VALUES (2);");
        assert_eq!(st.status, TxStatus::Open);
        st = st.after_commit(true, None);
        assert_eq!(st.status, TxStatus::Idle);
        assert_eq!(st.mode, TxMode::Manual);
    }

    #[test]
    fn state_machine_autocommit_and_connection_loss() {
        let auto = TxState::default();
        assert!(!auto.is_manual());
        assert!(!auto.needs_implicit_begin("SELECT 1;"));

        // Requête normale en auto-commit reste Idle.
        let s1 = auto.after_ok(false, "INSERT INTO t VALUES (1);");
        assert_eq!(s1.status, TxStatus::Idle);

        // BEGIN explicite en auto-commit ouvre la transaction.
        let s2 = auto.after_ok(false, "BEGIN; INSERT INTO t VALUES (1);");
        assert_eq!(s2.status, TxStatus::Open);

        // COMMIT explicite dans l'éditeur la referme.
        let s3 = s2.after_ok(false, "COMMIT;");
        assert_eq!(s3.status, TxStatus::Idle);

        // Perte de connexion remet toujours à Idle.
        let closed = PgErrorInfo { sqlstate: None, connection_closed: true };
        let s4 = s2.after_err(false, "SELECT 1;", &closed);
        assert_eq!(s4.status, TxStatus::Idle);

        // Script multi-instructions `BEGIN; SELECT 1/0;` en auto-commit -> Aborted,
        // mais erreur de syntaxe `42601` -> reste Idle.
        let div_err = PgErrorInfo { sqlstate: Some("22012".into()), connection_closed: false };
        assert_eq!(auto.after_err(false, "BEGIN; SELECT 1/0;", &div_err).status, TxStatus::Aborted);
        let syntax_err = PgErrorInfo { sqlstate: Some("42601".into()), connection_closed: false };
        assert_eq!(auto.after_err(false, "BEGIN; SELEC 1;", &syntax_err).status, TxStatus::Idle);

        // Échec d'un COMMIT (ex. contrainte différée) referme la tx dans PostgreSQL.
        let defer_err = PgErrorInfo { sqlstate: Some("23503".into()), connection_closed: false };
        assert_eq!(s2.after_err(false, "COMMIT;", &defer_err).status, TxStatus::Idle);
    }

    #[test]
    fn parse_pg_stat_activity_maps_all_states() {
        assert_eq!(parse_pg_stat_activity_state("idle"), Some(TxStatus::Idle));
        assert_eq!(parse_pg_stat_activity_state("idle in transaction"), Some(TxStatus::Open));
        assert_eq!(
            parse_pg_stat_activity_state("idle in transaction (aborted)"),
            Some(TxStatus::Aborted)
        );
        assert_eq!(parse_pg_stat_activity_state("active"), None);
        assert_eq!(parse_pg_stat_activity_state(""), None);
    }

    #[test]
    fn shortcuts_match_ctrl_k_f9_f10_only() {
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            Some(TxShortcut::ToggleAutoCommit)
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Char('K'), KeyModifiers::CONTROL)),
            Some(TxShortcut::ToggleAutoCommit)
        );
        assert_eq!(match_shortcut(key(KeyCode::F(9))), Some(TxShortcut::Commit));
        assert_eq!(match_shortcut(key(KeyCode::F(10))), Some(TxShortcut::Rollback));
        assert_eq!(match_shortcut(key(KeyCode::Char('k'))), None);
        assert_eq!(match_shortcut(key_mod(KeyCode::Char('k'), KeyModifiers::ALT)), None);
        assert_eq!(match_shortcut(key(KeyCode::F(5))), None);
    }

    #[test]
    fn confirm_modal_handles_open_and_aborted_for_close_switch_and_quit() {
        let mut mgr = TxManager::new();
        assert!(!mgr.is_open());

        // Fermeture d'onglet avec tx ouverte : c -> COMMIT, r -> ROLLBACK, Échap -> annulé.
        let prompt = mgr.open_close_tab(7, "demo".into(), TxStatus::Open, false);
        assert!(prompt.contains("COMMIT"));
        assert!(mgr.is_open());
        assert_eq!(mgr.on_key(key(KeyCode::Char('x'))), TxConfirmAction::Consumed);
        assert_eq!(
            mgr.on_key(key(KeyCode::Char('c'))),
            TxConfirmAction::FinishTab {
                tab_id: 7,
                op: TxFinishOp::Commit,
                post: TxPostAction::CloseTab,
            }
        );
        assert!(!mgr.is_open());

        // Fermeture d'onglet avec tx en erreur : c ignoré, r accepté.
        mgr.open_close_tab(7, "demo".into(), TxStatus::Aborted, true);
        assert_eq!(mgr.on_key(key(KeyCode::Char('c'))), TxConfirmAction::Consumed);
        assert_eq!(
            mgr.on_key(key(KeyCode::Char('r'))),
            TxConfirmAction::FinishTab {
                tab_id: 7,
                op: TxFinishOp::Rollback,
                post: TxPostAction::CloseTab,
            }
        );

        // Bascule auto-commit avec tx ouverte : Échap annule.
        mgr.open_switch_autocommit(3, "ventes".into(), TxStatus::Open);
        assert!(matches!(mgr.on_key(key(KeyCode::Esc)), TxConfirmAction::Cancelled(_)));
        assert!(!mgr.is_open());

        // Quitter avec 2 onglets (un ouvert, un en erreur).
        let open_tabs = vec![
            OpenTxTab { tab_id: 1, title: "demo".into(), status: TxStatus::Open },
            OpenTxTab { tab_id: 2, title: "autre".into(), status: TxStatus::Aborted },
        ];
        mgr.open_quit(open_tabs.clone());
        assert!(mgr.is_confirming_quit());

        // Rendu sur terminal standard et minuscule sans panique.
        let mut term = Terminal::new(TestBackend::new(90, 20)).unwrap();
        term.draw(|f| mgr.draw(f, f.area())).unwrap();
        let mut tiny = Terminal::new(TestBackend::new(8, 3)).unwrap();
        tiny.draw(|f| mgr.draw(f, f.area())).unwrap();

        assert_eq!(
            mgr.on_key(key(KeyCode::Char('r'))),
            TxConfirmAction::FinishQuit { tabs: open_tabs, op: TxFinishOp::Rollback }
        );
        assert!(!mgr.is_open());
    }

    #[test]
    fn editor_title_and_border_reflect_all_tx_states() {
        let auto = TxState { mode: TxMode::AutoCommit, status: TxStatus::Idle };
        let line_auto = editor_title_line(" Requête · demo ".into(), &auto);
        let text_auto: String = line_auto.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text_auto.contains("auto-commit"), "{text_auto}");
        assert!(!text_auto.contains("TRANSACTION"), "{text_auto}");
        assert_eq!(editor_border_color(&auto, true), Color::Cyan);

        let man_idle = TxState { mode: TxMode::Manual, status: TxStatus::Idle };
        let text_man: String = editor_title_line(" Requête · demo ".into(), &man_idle)
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text_man.contains("TRANSACTION"), "{text_man}");
        assert!(!text_man.contains("tx ouverte"), "{text_man}");

        let man_open = TxState { mode: TxMode::Manual, status: TxStatus::Open };
        let text_open: String = editor_title_line(" Requête · demo ".into(), &man_open)
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text_open.contains("TRANSACTION"), "{text_open}");
        assert!(text_open.contains("tx ouverte"), "{text_open}");

        let man_err = TxState { mode: TxMode::Manual, status: TxStatus::Aborted };
        let line_err = editor_title_line(" Requête · demo ".into(), &man_err);
        let text_err: String = line_err.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text_err.contains("tx en erreur"), "{text_err}");
        assert_eq!(editor_border_color(&man_err, true), Color::Red);
        assert_eq!(editor_border_color(&man_err, false), Color::Red);
    }

    #[test]
    fn app_tx_toggle_confirm_close_quit_and_ui_render() {
        use crate::app::App;
        use crate::config::{Config, Server};

        let cfg = Config {
            servers: vec![Server { group: None,
                name: "local".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
                user: "postgres".into(),
                password: Some("postgres".into()),
                dbname: "demo".into(),
                sslmode: Default::default(),
                sslrootcert: None,
                sslcert: None,
                sslkey: None,
                pg_bin_dir: None,
                color: None,
                read_only: false,
                ssh_host: None,
                ssh_port: 22,
                ssh_user: None,
                ssh_key: None,
                ssh_password: None,
                ssh_key_passphrase: None,
            }],
        };
        let mut app = App::new(cfg).unwrap();
        app.tabs.active_mut().target = Some((0, "demo".into()));

        // Ctrl+K bascule auto-commit -> TRANSACTION, puis retour auto-commit (Idle).
        assert_eq!(app.tabs.active().tx.mode, TxMode::AutoCommit);
        app.on_key(key_mod(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(app.tabs.active().tx.mode, TxMode::Manual);
        assert!(app.status.contains("transaction manuelle"));

        // F9 et F10 à l'état Idle n'ouvrent rien et informent l'utilisateur.
        app.on_key(key(KeyCode::F(9)));
        assert!(app.status.contains("Aucune transaction ouverte"));
        app.on_key(key(KeyCode::F(10)));
        assert!(app.status.contains("Aucune transaction ouverte"));

        // Simule une tx ouverte sur onglet 1 et ouvre onglet 2.
        app.tabs.active_mut().tx.status = TxStatus::Open;
        app.tabs.open(Some((0, "demo".into())));
        assert_eq!(app.tabs.active().tx.mode, TxMode::AutoCommit);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Idle);

        // Retour sur onglet 1 : Ctrl+W ouvre la modale COMMIT / ROLLBACK / annuler.
        app.on_key(key_mod(KeyCode::Char('1'), KeyModifiers::ALT));
        assert_eq!(app.tabs.active().tx.status, TxStatus::Open);
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(app.transactions.is_open());

        let mut term = Terminal::new(TestBackend::new(110, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Échap annule la fermeture.
        app.on_key(key(KeyCode::Esc));
        assert!(!app.transactions.is_open());
        assert_eq!(app.tabs.len(), 2);

        // Passe la tx en erreur : F9 est refusé avec message clair, rendu en rouge.
        app.tabs.active_mut().tx.status = TxStatus::Aborted;
        app.on_key(key(KeyCode::F(9)));
        assert!(app.status.contains("F10"));
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Quitter (`q`) ouvre la modale de confirmation transactionnelle.
        app.on_key(key(KeyCode::Char('q')));
        assert!(app.transactions.is_confirming_quit());
        assert!(!app.quit);
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // 2e Ctrl+C force la sortie.
        app.on_key(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.quit);
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn integration_postgres_manual_tx_isolation_error_rollback_commit_and_explain() {
        use std::time::{Duration, Instant};
        use crate::app::{App, Focus, NodeKind};
        use crate::config::{Config, Server};

        let srv = Server { group: None,
            name: "local".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "demo".into(),
            sslmode: Default::default(),
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
        };

        // Prépare un schéma isolé `tx_test` (sans jamais toucher au schéma `ventes`).
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let setup = Db::connect_with_password(&srv, "demo", Some("postgres")).await.unwrap();
            setup.run("DROP SCHEMA IF EXISTS tx_test CASCADE;").await.unwrap();
            setup.run("CREATE SCHEMA tx_test;").await.unwrap();
            setup
                .run("CREATE TABLE tx_test.items (id int PRIMARY KEY, nom text NOT NULL);")
                .await
                .unwrap();
            setup
                .run("INSERT INTO tx_test.items VALUES (1, 'initial');")
                .await
                .unwrap();
        });

        let cfg = Config { servers: vec![srv.clone()] };
        let mut app = App::new(cfg).unwrap();

        let wait_idle = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                app.tick();
                if app.busy.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            panic!("tâche de fond bloquée : {}", app.status);
        };

        // Déplie le serveur et la base `demo` (alimente aussi la connexion utilitaire).
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        let demo_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .expect("base demo introuvable");
        app.selected = demo_idx;
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);

        // Ouvre 2 onglets sur la même base `demo`.
        app.selected = demo_idx;
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
        let tab1 = app.tabs.active_id();
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
        let tab2 = app.tabs.active_id();

        // Onglet 1 : passe en mode transaction manuelle (`Ctrl+K`) et insère une ligne sans COMMIT.
        app.on_key(key_mod(KeyCode::Left, KeyModifiers::ALT));
        assert_eq!(app.tabs.active_id(), tab1);
        app.on_key(key_mod(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(app.tabs.active().tx.mode, TxMode::Manual);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Idle);

        app.tabs
            .active_mut()
            .set_editor_text("INSERT INTO tx_test.items VALUES (2, 'en_cours');");
        app.focus = Focus::Editor;
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Open);

        // Vérifie que EXPLAIN ANALYZE (F8, qui fait BEGIN/ROLLBACK) ne casse PAS la tx de l'onglet 1 !
        app.tabs
            .active_mut()
            .set_editor_text("SELECT * FROM tx_test.items;");
        app.on_key(key(KeyCode::F(8)));
        wait_idle(&mut app);
        assert!(app.explain.open, "EXPLAIN ANALYZE doit s'ouvrir : {}", app.status);
        app.on_key(key(KeyCode::Esc)); // ferme EXPLAIN
        assert_eq!(
            app.tabs.active().tx.status,
            TxStatus::Open,
            "EXPLAIN ANALYZE ne doit pas fermer la transaction utilisateur"
        );

        // Dans l'onglet 1, la ligne (2) est bien visible (tx toujours intacte !).
        app.tabs
            .active_mut()
            .set_editor_text("SELECT count(*) FROM tx_test.items;");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().result.rows[0][0].as_deref(), Some("2"));
        assert_eq!(app.tabs.active().tx.status, TxStatus::Open);

        // Dans l'onglet 2 (connexion isolée !), la ligne non validée ne doit PAS être visible.
        app.on_key(key_mod(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.tabs.active_id(), tab2);
        app.tabs
            .active_mut()
            .set_editor_text("SELECT count(*) FROM tx_test.items;");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(
            app.tabs.active().result.rows[0][0].as_deref(),
            Some("1"),
            "onglet 2 ne doit pas voir la transaction non validée de l'onglet 1"
        );
        // Vérifie que les deux onglets ont bien des backend_pid différents.
        let pid1 = app.transactions.get_any_conn(tab1).unwrap().1.backend_pid;
        let pid2 = app.transactions.get_any_conn(tab2).unwrap().1.backend_pid;
        assert_ne!(pid1, pid2, "chaque onglet doit avoir sa propre connexion PostgreSQL");

        // Retour sur l'onglet 1 : provoque une erreur SQL -> tx en erreur (`Aborted`).
        app.on_key(key_mod(KeyCode::Left, KeyModifiers::ALT));
        app.tabs.active_mut().set_editor_text("SELECT 1 / 0;");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Aborted);

        // Requête suivante dans la tx en erreur échoue avec 25P02 et reste `Aborted`.
        app.tabs.active_mut().set_editor_text("SELECT 1;");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Aborted);

        // F9 (COMMIT) est refusé tant que la tx est en erreur.
        app.on_key(key(KeyCode::F(9)));
        assert_eq!(app.tabs.active().tx.status, TxStatus::Aborted);

        // F10 (ROLLBACK) annule la tx -> retour à Idle, et la ligne (2) n'existe pas.
        app.on_key(key(KeyCode::F(10)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Idle);
        assert_eq!(app.tabs.active().tx.mode, TxMode::Manual);

        // Nouvelle transaction manuelle : INSERT + F9 (COMMIT) -> visible depuis l'onglet 2 !
        app.tabs
            .active_mut()
            .set_editor_text("INSERT INTO tx_test.items VALUES (3, 'valide');");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Open);

        app.on_key(key(KeyCode::F(9)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Idle);

        // Onglet 2 voit maintenant 2 lignes (id=1 et id=3, pas id=2 qui a été annulée).
        app.on_key(key_mod(KeyCode::Right, KeyModifiers::ALT));
        app.tabs
            .active_mut()
            .set_editor_text("SELECT id FROM tx_test.items ORDER BY id;");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        let ids: Vec<&str> = app
            .tabs
            .active()
            .result
            .rows
            .iter()
            .filter_map(|r| r[0].as_deref())
            .collect();
        assert_eq!(ids, vec!["1", "3"]);

        // Test transaction en lecture seule (pg_stat_activity doit détecter `idle in transaction`).
        app.on_key(key_mod(KeyCode::Left, KeyModifiers::ALT));
        app.tabs.active_mut().set_editor_text("SELECT 42;");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().tx.status, TxStatus::Open);

        // Fermeture d'onglet avec tx ouverte -> modale -> 'r' (ROLLBACK et fermer).
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(app.transactions.is_open());
        app.on_key(key(KeyCode::Char('r')));
        wait_idle(&mut app);
        assert!(app.tabs.get_by_id(tab1).is_none());
        assert!(app.transactions.get_any_conn(tab1).is_none());

        // Nettoyage du schéma `tx_test`.
        rt.block_on(async {
            let cleanup = Db::connect_with_password(&srv, "demo", Some("postgres")).await.unwrap();
            cleanup.run("DROP SCHEMA IF EXISTS tx_test CASCADE;").await.unwrap();
        });
    }
}
