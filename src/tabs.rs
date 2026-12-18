//! Onglets de requête (comme les onglets « Query Tool » de pgAdmin4).
//!
//! Chaque [`QueryTab`] encapsule son propre éditeur SQL, sa connexion cible
//! `(serveur, base)`, son résultat, son état de grille (sélection, défilement,
//! curseur de cellule et édition) ainsi que son état d'exécution (`⟳`) ou
//! d'erreur (`✗`).
//!
//! [`TabManager`] gère la liste des onglets, la navigation, la fermeture avec
//! confirmation (`o`/`n`) si l'éditeur n'est pas vide (sans jamais fermer le
//! dernier onglet), et le routage des résultats asynchrones par [`TabId`].

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, TableState};
use ratatui_textarea::TextArea;

use crate::db::QueryResult;
use crate::depends::DependsView;
use crate::edit::GridEdit;
use crate::files::TabFile;
use crate::gridview::GridView;
use crate::insert::ColumnInfo;
use crate::transaction::{OpenTxTab, TxState, TxStatus};

/// Identifiant unique et stable d'un onglet (ne change jamais à la fermeture d'autres onglets).
pub type TabId = u64;

/// Cible de connexion d'un onglet : `(indice_serveur, nom_base)`.
pub type ConnKey = (usize, String);

const EDITOR_PLACEHOLDER: &str = "Tape ta requête SQL, puis F5 pour l'exécuter.";
const MAX_TAB_TITLE_CHARS: usize = 24;

/// Un onglet de requête indépendant.
pub struct QueryTab {
    pub id: TabId,
    /// Numéro séquentiel d'ouverture (`1`, `2`, …) utilisé pour le titre par défaut « Requête N ».
    pub number: usize,
    /// Titre personnalisé éventuel ; sinon nom de la base cible ou « Requête N ».
    pub custom_title: Option<String>,
    /// Connexion cible `(serveur, base)` associée à cet onglet.
    pub target: Option<ConnKey>,
    /// Éditeur SQL propre à l'onglet.
    pub editor: TextArea<'static>,
    /// Fichier SQL associé à cet onglet et suivi des modifications non enregistrées.
    pub file: TabFile,
    /// Résultat affiché dans la grille de cet onglet.
    pub result: QueryResult,
    /// Sélection de ligne et défilement vertical de la grille.
    pub result_state: TableState,
    /// Première colonne visible (défilement horizontal de la grille).
    pub col_offset: usize,
    /// Curseur de cellule et état d'édition/insertion de la grille.
    pub edit: GridEdit,
    /// Modifications en attente (mode lot, `L`).
    pub pending: crate::pending::PendingChanges,
    /// Tri et filtre côté client sur la grille de résultats.
    pub grid_view: GridView,
    /// Métadonnées de navigation (touche `Entrée`) lorsque la grille affiche des dépendances (`D`).
    pub depends: Option<DependsView>,
    /// Rapport Schema Diff affiché dans la grille (`Ctrl+D` sur un schéma).
    pub schema_diff: Option<crate::schema_diff::SchemaDiffReport>,
    /// Résultats multiples et panneau Messages issus d'un script SQL.
    pub script_results: crate::script::ScriptResults,
    /// Vrai tant qu'une requête lancée depuis cet onglet est en cours.
    pub running: bool,
    /// Vrai si la dernière requête lancée depuis cet onglet a échoué.
    pub has_error: bool,
    /// Dernier message d'erreur reçu sur cet onglet.
    pub last_error: Option<String>,
    /// Mode et état de la transaction manuelle propres à cet onglet.
    pub tx: TxState,
    /// État du chargement progressif via curseur serveur (`src/pager.rs`).
    pub pager: crate::pager::PagerState,
}

impl QueryTab {
    pub fn new(id: TabId, number: usize, target: Option<ConnKey>) -> Self {
        Self {
            id,
            number,
            custom_title: None,
            target,
            editor: new_editor(),
            file: TabFile::default(),
            result: QueryResult::default(),
            result_state: TableState::default(),
            col_offset: 0,
            edit: GridEdit::default(),
            pending: Default::default(),
            grid_view: GridView::default(),
            depends: None,
            schema_diff: None,
            script_results: crate::script::ScriptResults::default(),
            running: false,
            has_error: false,
            last_error: None,
            tx: TxState::default(),
            pager: crate::pager::PagerState::default(),
        }
    }

    /// Titre affiché dans la barre d'onglets (nom du fichier, nom de la base ou « Requête N »).
    pub fn title(&self) -> String {
        if let Some(title) = &self.custom_title {
            title.clone()
        } else if let Some(name) = self.file.file_name() {
            name.to_string()
        } else if let Some((_, db)) = &self.target {
            db.clone()
        } else {
            format!("Requête {}", self.number)
        }
    }

    /// Vrai si l'éditeur contient des modifications non enregistrées.
    pub fn is_modified(&self) -> bool {
        self.file.is_modified(&self.editor_sql())
    }

    /// Charge un fichier SQL dans l'éditeur et le marque propre (sans modifications non enregistrées).
    pub fn open_file(&mut self, path: std::path::PathBuf, content: &str) {
        self.set_editor_text(content);
        let normalized = self.editor_sql();
        self.file.mark_saved(path, normalized);
        self.clear_error();
    }

    /// Enregistre le chemin et le contenu sauvegardés pour marquer l'onglet propre.
    pub fn mark_file_saved(&mut self, path: std::path::PathBuf, content: String) {
        self.file.mark_saved(path, content);
    }

    /// Texte complet de l'éditeur SQL.
    pub fn editor_sql(&self) -> String {
        self.editor.lines().join("\n")
    }

    /// Vrai si l'éditeur ne contient que du vide ou des espaces.
    pub fn is_editor_empty(&self) -> bool {
        self.editor.lines().iter().all(|l| l.trim().is_empty())
    }

    /// Remplace le contenu de l'éditeur tout en conservant le texte indicatif.
    pub fn set_editor_text(&mut self, text: &str) {
        let mut editor = if text.is_empty() {
            TextArea::default()
        } else {
            TextArea::from(text.split('\n').map(str::to_string).collect::<Vec<_>>())
        };
        editor.set_placeholder_text(EDITOR_PLACEHOLDER);
        self.editor = editor;
    }

    /// Nombre de lignes actuellement visibles dans la grille (après filtre).
    pub fn visible_row_count(&self) -> usize {
        self.grid_view.visible_len(&self.result)
    }

    /// Indice dans `self.result.rows` de la ligne actuellement sélectionnée (en tenant compte du tri/filtre).
    pub fn selected_original_row(&self) -> Option<usize> {
        self.grid_view.original_row(&self.result, self.result_state.selected())
    }

    /// Réinitialise le défilement, le curseur de cellule, le tri/filtre et la sélection de ligne.
    pub fn reset_result_view(&mut self) {
        self.col_offset = 0;
        self.edit.reset_cursor();
        self.grid_view.reset();
        self.depends = None;
        self.schema_diff = None;
        self.pager.reset();
        self.result_state = TableState::default();
        if !self.result.rows.is_empty() {
            self.result_state.select(Some(0));
        }
    }

    /// Ajoute un lot de lignes issues du curseur serveur en préservant le tri, le filtre
    /// et la sélection courante (ou en sautant à la dernière ligne si `jump_to_end` est vrai).
    pub fn append_pager_rows(&mut self, rows: Vec<Vec<Option<String>>>, jump_to_end: bool) {
        self.clear_error();
        let orig_row = self.selected_original_row();
        if !rows.is_empty() {
            self.result.rows.extend(rows);
            self.result.message = format!("{} ligne(s)", self.result.rows.len());
            if self.grid_view.is_active() {
                self.grid_view.rebuild_keeping_row(&self.result, orig_row, &mut self.result_state);
            } else if self.result_state.selected().is_none() {
                self.result_state.select(Some(0));
            }
        }
        if jump_to_end {
            let n = self.visible_row_count();
            if n > 0 {
                self.result_state.select(Some(n - 1));
            }
        }
    }

    /// Installe un nouveau résultat, efface l'indicateur d'erreur et remet la vue à zéro.
    pub fn set_result(&mut self, res: QueryResult) {
        self.has_error = false;
        self.last_error = None;
        self.script_results.clear();
        self.pending.reset();
        self.result = res;
        self.reset_result_view();
    }

    /// Affiche un jeu de résultats ou le panneau Messages issu de `self.script_results`
    /// sans effacer l'état multi-résultats de l'onglet.
    pub fn show_script_pane(&mut self, res: QueryResult) {
        self.result = res;
        self.reset_result_view();
    }

    /// Marque l'onglet en erreur avec son message.
    pub fn set_error(&mut self, msg: String) {
        self.running = false;
        self.has_error = true;
        self.last_error = Some(msg);
    }

    /// Efface l'état d'erreur de l'onglet.
    pub fn clear_error(&mut self) {
        self.has_error = false;
        self.last_error = None;
    }

    /// Applique une mise à jour de cellule dans la grille de cet onglet.
    pub fn apply_cell_updated(
        &mut self,
        row_idx: usize,
        row: Option<Vec<Option<String>>>,
    ) -> &'static str {
        self.clear_error();
        match (row, self.result.rows.get_mut(row_idx)) {
            (Some(updated), Some(slot)) => {
                *slot = updated;
                if self.grid_view.is_active() {
                    self.grid_view.rebuild_keeping_row(
                        &self.result,
                        Some(row_idx),
                        &mut self.result_state,
                    );
                }
                "Cellule mise à jour."
            }
            _ => "Aucune ligne modifiée (ligne supprimée ou clé modifiée).",
        }
    }

    /// Applique un lot enregistré : lignes relues puis suppressions (de la fin vers le début).
    pub fn apply_batch_saved(&mut self, saved: crate::pending::BatchSaved) -> String {
        self.pending.saved();
        let (n_upd, n_del) = (saved.updated.len(), saved.deleted.len());
        for (row_idx, row) in saved.updated {
            self.apply_cell_updated(row_idx, Some(row));
        }
        let mut deleted = saved.deleted;
        deleted.sort_unstable();
        for row_idx in deleted.into_iter().rev() {
            self.apply_row_deleted(row_idx, 1);
        }
        format!(
            "Lot enregistré : {n_upd} ligne(s) modifiée(s), {n_del} supprimée(s) (une transaction)."
        )
    }

    /// Applique une suppression de ligne dans la grille de cet onglet.
    pub fn apply_row_deleted(&mut self, row_idx: usize, affected: u64) -> String {
        self.clear_error();
        if affected == 0 {
            return "Aucune ligne supprimée (ligne introuvable).".into();
        }
        if row_idx < self.result.rows.len() {
            let prev_vis = self.result_state.selected();
            self.result.rows.remove(row_idx);
            if self.grid_view.is_active() {
                self.grid_view.rebuild_after_delete(&self.result, prev_vis, &mut self.result_state);
            } else if self.result.rows.is_empty() {
                self.result_state.select(None);
                self.result_state.select_column(None);
            } else {
                self.result_state.select(Some(row_idx.min(self.result.rows.len() - 1)));
            }
        }
        format!("Ligne supprimée ({affected} ligne(s)).")
    }

    /// Ajoute une ligne insérée à la fin de la grille de cet onglet et la sélectionne.
    pub fn apply_row_inserted(&mut self, row: Option<Vec<Option<String>>>) -> &'static str {
        self.clear_error();
        match row {
            Some(inserted) => {
                self.result.rows.push(inserted);
                let new_idx = self.result.rows.len() - 1;
                if self.grid_view.is_active() {
                    if self.grid_view.rebuild_after_insert(
                        &self.result,
                        new_idx,
                        &mut self.result_state,
                    ) {
                        "Ligne insérée."
                    } else {
                        "Ligne insérée (masquée par le filtre actif)."
                    }
                } else {
                    self.result_state.select(Some(new_idx));
                    "Ligne insérée."
                }
            }
            None => "Insertion effectuée, mais aucune ligne retournée.",
        }
    }
}

fn new_editor() -> TextArea<'static> {
    let mut editor = TextArea::default();
    editor.set_placeholder_text(EDITOR_PLACEHOLDER);
    editor
}

/// Raccourci global de gestion des onglets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabShortcut {
    /// `Ctrl+T` : nouvel onglet.
    New,
    /// `Ctrl+W` : fermer l'onglet courant.
    Close,
    /// `Ctrl+PageDown` ou `Alt+→` : onglet suivant.
    Next,
    /// `Ctrl+PageUp` ou `Alt+←` : onglet précédent.
    Prev,
    /// `Alt+1`…`Alt+9` : aller à l'onglet `n` (1-indexé).
    GoTo(usize),
}

/// Reconnaît un raccourci global de gestion d'onglets.
pub fn match_shortcut(key: KeyEvent) -> Option<TabShortcut> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match (ctrl, alt, key.code) {
        (true, false, KeyCode::Char('t' | 'T')) => Some(TabShortcut::New),
        (true, false, KeyCode::Char('w' | 'W')) => Some(TabShortcut::Close),
        (true, false, KeyCode::PageDown) | (false, true, KeyCode::Right) => Some(TabShortcut::Next),
        (true, false, KeyCode::PageUp) | (false, true, KeyCode::Left) => Some(TabShortcut::Prev),
        (false, true, KeyCode::Char(c @ '1'..='9')) => {
            Some(TabShortcut::GoTo((c as u8 - b'0') as usize))
        }
        _ => None,
    }
}

/// État de confirmation de fermeture d'un onglet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseConfirm {
    pub tab_id: TabId,
    pub title: String,
    pub running: bool,
}

/// Issue d'une demande de fermeture d'onglet (`Ctrl+W`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseOutcome {
    /// Onglet fermé immédiatement.
    Closed { closed_title: String, active_title: String },
    /// Refusé : on ne ferme jamais le dernier onglet.
    LastTab,
    /// Confirmation `o` / `n` requise (éditeur non vide ou requête en cours).
    NeedsConfirm { prompt: String },
}

/// Issue d'une touche reçue pendant la confirmation de fermeture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Touche ignorée, la boîte de confirmation reste ouverte.
    Consumed,
    /// Fermeture confirmée et exécutée.
    Closed(String),
    /// Fermeture annulée.
    Cancelled(String),
}

/// Résultat du routage d'une tâche terminée vers son onglet d'origine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routed {
    pub tab_title: String,
    pub is_active: bool,
}

/// Gestionnaire des onglets de requête.
pub struct TabManager {
    tabs: Vec<QueryTab>,
    active: usize,
    next_id: TabId,
    next_number: usize,
    confirm_close: Option<CloseConfirm>,
}

impl Default for TabManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TabManager {
    pub fn new() -> Self {
        Self {
            tabs: vec![QueryTab::new(1, 1, None)],
            active: 0,
            next_id: 2,
            next_number: 2,
            confirm_close: None,
        }
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active_id(&self) -> TabId {
        self.tabs[self.active].id
    }

    pub fn active(&self) -> &QueryTab {
        &self.tabs[self.active]
    }

    pub fn active_mut(&mut self) -> &mut QueryTab {
        &mut self.tabs[self.active]
    }

    pub fn tabs(&self) -> &[QueryTab] {
        &self.tabs
    }

    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    #[allow(dead_code)]
    pub fn get_by_id(&self, id: TabId) -> Option<&QueryTab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn get_mut_by_id(&mut self, id: TabId) -> Option<&mut QueryTab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Ouvre un nouvel onglet sur la cible donnée et le rend actif.
    pub fn open(&mut self, target: Option<ConnKey>) -> TabId {
        let id = self.next_id;
        let number = self.next_number;
        self.next_id += 1;
        self.next_number += 1;
        self.tabs.push(QueryTab::new(id, number, target));
        self.active = self.tabs.len() - 1;
        id
    }

    /// Passe à l'onglet suivant (en bouclant). Renvoie `true` si l'onglet actif a changé.
    pub fn next(&mut self) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        self.active = (self.active + 1) % self.tabs.len();
        true
    }

    /// Passe à l'onglet précédent (en bouclant). Renvoie `true` si l'onglet actif a changé.
    pub fn prev(&mut self) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        true
    }

    /// Active l'onglet numéro `n` (1-indexé, pour `Alt+1`…`Alt+9`).
    /// Renvoie `true` si `n` existe et change l'onglet actif (ou était déjà actif ? renvoie `true` si valide).
    pub fn select_one_based(&mut self, n: usize) -> bool {
        if n == 0 || n > self.tabs.len() {
            return false;
        }
        let idx = n - 1;
        if idx == self.active {
            return false;
        }
        self.active = idx;
        true
    }

    /// Titres des onglets contenant des modifications non enregistrées.
    pub fn modified_tab_titles(&self) -> Vec<String> {
        self.tabs.iter().filter(|t| t.is_modified()).map(QueryTab::title).collect()
    }

    /// Onglets possédant actuellement une transaction ouverte (saine ou en erreur).
    pub fn open_tx_tabs(&self) -> Vec<OpenTxTab> {
        self.tabs
            .iter()
            .filter(|t| t.tx.has_open_tx())
            .map(|t| OpenTxTab { tab_id: t.id, title: t.title(), status: t.tx.status })
            .collect()
    }

    /// Remet à `Idle` l'état transactionnel des onglets donnés (après invalidation de connexion).
    pub fn reset_tx_for_tabs(&mut self, ids: &[TabId]) {
        for &id in ids {
            if let Some(tab) = self.get_mut_by_id(id) {
                tab.tx.status = TxStatus::Idle;
                tab.pager.reset();
            }
        }
    }

    /// Demande la fermeture de l'onglet actif (`Ctrl+W`).
    pub fn request_close_active(&mut self) -> CloseOutcome {
        if self.tabs.len() <= 1 {
            return CloseOutcome::LastTab;
        }
        let tab = self.active();
        let tab_id = tab.id;
        let title = tab.title();
        let running = tab.running;
        if tab.is_modified() || running {
            let prompt = if running {
                format!("Requête en cours dans « {title} » : fermer l'onglet ? (o/n)")
            } else {
                format!(
                    "L'onglet « {title} » contient des modifications non enregistrées : fermer ? (o/n)"
                )
            };
            self.confirm_close = Some(CloseConfirm { tab_id, title, running });
            return CloseOutcome::NeedsConfirm { prompt };
        }
        let closed_title = self.close_by_id(tab_id).unwrap_or(title);
        let active_title = self.active().title();
        CloseOutcome::Closed { closed_title, active_title }
    }

    pub fn is_confirming_close(&self) -> bool {
        self.confirm_close.is_some()
    }

    pub fn close_confirm(&self) -> Option<&CloseConfirm> {
        self.confirm_close.as_ref()
    }

    /// Traite une touche lorsque la confirmation de fermeture (`o`/`n`) est ouverte.
    pub fn handle_confirm_key(&mut self, key: KeyEvent) -> ConfirmAction {
        let Some(confirm) = self.confirm_close.clone() else {
            return ConfirmAction::Consumed;
        };
        match key.code {
            KeyCode::Char('o' | 'O') => {
                self.confirm_close = None;
                match self.close_by_id(confirm.tab_id) {
                    Some(title) => ConfirmAction::Closed(format!("Onglet « {title} » fermé.")),
                    None => {
                        ConfirmAction::Cancelled("Impossible de fermer le dernier onglet.".into())
                    }
                }
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                self.confirm_close = None;
                ConfirmAction::Cancelled("Fermeture annulée.".into())
            }
            _ => ConfirmAction::Consumed,
        }
    }

    /// Ferme un onglet par son identifiant (ne ferme jamais le dernier onglet).
    pub fn close_by_id(&mut self, id: TabId) -> Option<String> {
        if self.tabs.len() <= 1 {
            return None;
        }
        let idx = self.index_of(id)?;
        let removed = self.tabs.remove(idx);
        if self.active > idx {
            self.active -= 1;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        Some(removed.title())
    }

    // ---------- Routage des tâches asynchrones ----------

    /// Met à jour l'indicateur « en cours » (`⟳`) d'un onglet.
    pub fn set_running(&mut self, id: TabId, running: bool) {
        if let Some(tab) = self.get_mut_by_id(id) {
            tab.running = running;
            if running {
                tab.clear_error();
            }
        }
    }

    /// Dépose un résultat de requête (`Outcome::Rows`) dans l'onglet d'origine.
    pub fn route_rows(&mut self, id: TabId, res: QueryResult) -> Option<Routed> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        tab.edit.clear_source();
        tab.set_result(res);
        Some(Routed { tab_title: tab.title(), is_active })
    }

    /// Dépose le résultat multi-instructions (`Outcome::ScriptQuery`) dans l'onglet d'origine,
    /// et place le curseur de l'éditeur sur la ligne fautive en cas d'erreur.
    pub fn route_script_outcome(
        &mut self,
        id: TabId,
        outcome: &crate::script::ScriptOutcome,
    ) -> Option<Routed> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        tab.edit.clear_source();
        let shown = tab.script_results.load_outcome(outcome);
        tab.show_script_pane(shown);
        if let Some(err) = &outcome.error {
            tab.has_error = true;
            tab.last_error = outcome.format_error_banner();
            crate::script::move_editor_cursor(&mut tab.editor, err.line, err.col);
        } else {
            tab.clear_error();
        }
        Some(Routed { tab_title: tab.title(), is_active })
    }

    /// Dépose un résultat de dépendances (`Outcome::Depends`) et sa table de navigation dans l'onglet.
    pub fn route_depends(
        &mut self,
        id: TabId,
        res: QueryResult,
        view: DependsView,
    ) -> Option<Routed> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        tab.edit.clear_source();
        tab.set_result(res);
        tab.depends = Some(view);
        Some(Routed { tab_title: tab.title(), is_active })
    }

    /// Dépose un rapport Schema Diff (`Outcome::SchemaDiffResult`) dans l'onglet d'origine.
    pub fn route_schema_diff(
        &mut self,
        id: TabId,
        report: crate::schema_diff::SchemaDiffReport,
    ) -> Option<Routed> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        tab.edit.clear_source();
        let res = report.to_query_result();
        tab.set_result(res);
        tab.schema_diff = Some(report);
        Some(Routed { tab_title: tab.title(), is_active })
    }

    /// Dépose un aperçu de table (`Outcome::TablePreview`) dans l'onglet d'origine.
    #[allow(clippy::too_many_arguments)]
    pub fn route_table_preview(
        &mut self,
        id: TabId,
        res: QueryResult,
        server: usize,
        db: String,
        schema: String,
        table: String,
        pk_cols: Vec<String>,
    ) -> Option<Routed> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        tab.set_result(res);
        tab.edit.set_table_source(server, db, schema, table, pk_cols, &tab.result.columns);
        Some(Routed { tab_title: tab.title(), is_active })
    }

    /// Dépose du texte SQL (`Outcome::Editor`) dans l'éditeur de l'onglet d'origine.
    pub fn route_editor_text(&mut self, id: TabId, text: &str) -> Option<Routed> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        tab.clear_error();
        tab.set_editor_text(text);
        Some(Routed { tab_title: tab.title(), is_active })
    }

    /// Enregistre une erreur sur l'onglet d'origine.
    pub fn route_error(&mut self, id: TabId, msg: String) -> Option<Routed> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.set_error(msg);
        Some(Routed { tab_title: tab.title(), is_active })
    }

    /// Applique une mise à jour de cellule dans l'onglet d'origine.
    pub fn route_cell_updated(
        &mut self,
        id: TabId,
        row_idx: usize,
        row: Option<Vec<Option<String>>>,
    ) -> Option<(Routed, &'static str)> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        let msg = tab.apply_cell_updated(row_idx, row);
        Some((Routed { tab_title: tab.title(), is_active }, msg))
    }

    /// Applique une suppression de ligne dans l'onglet d'origine.
    pub fn route_row_deleted(
        &mut self,
        id: TabId,
        row_idx: usize,
        affected: u64,
    ) -> Option<(Routed, String)> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        let msg = tab.apply_row_deleted(row_idx, affected);
        Some((Routed { tab_title: tab.title(), is_active }, msg))
    }

    /// Applique un lot enregistré (mode lot) dans l'onglet d'origine.
    pub fn route_batch_saved(
        &mut self,
        id: TabId,
        saved: crate::pending::BatchSaved,
    ) -> Option<(Routed, String)> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        let msg = tab.apply_batch_saved(saved);
        Some((Routed { tab_title: tab.title(), is_active }, msg))
    }

    /// Applique une insertion de ligne dans l'onglet d'origine.
    pub fn route_row_inserted(
        &mut self,
        id: TabId,
        row: Option<Vec<Option<String>>>,
    ) -> Option<(Routed, &'static str)> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        let msg = tab.apply_row_inserted(row);
        Some((Routed { tab_title: tab.title(), is_active }, msg))
    }

    /// Ouvre le formulaire d'insertion sur l'onglet d'origine.
    pub fn route_insert_form_ready(
        &mut self,
        id: TabId,
        expected: &(usize, String, String, String),
        columns: Vec<ColumnInfo>,
    ) -> Option<(Routed, std::result::Result<String, String>)> {
        let is_active = self.active_id() == id;
        let tab = self.get_mut_by_id(id)?;
        tab.running = false;
        tab.clear_error();
        let res = tab.edit.open_insert(expected, columns, &tab.result.columns);
        Some((Routed { tab_title: tab.title(), is_active }, res))
    }

    /// Remappe les connexions cibles des onglets après suppression du serveur `removed_idx`.
    pub fn remap_server_removed(&mut self, removed_idx: usize) {
        for tab in &mut self.tabs {
            match &mut tab.target {
                Some((s, _)) if *s == removed_idx => tab.target = None,
                Some((s, _)) if *s > removed_idx => *s -= 1,
                _ => {}
            }
            tab.edit.remap_server_removed(removed_idx);
            if let Some(view) = &mut tab.depends
                && !view.remap_server_removed(removed_idx)
            {
                tab.depends = None;
            }
        }
    }
}

// ---------- Affichage ----------

/// Formate le libellé court d'un onglet (numéro + titre tronqué + `*` si modifié + indicateur).
fn format_tab_parts(index: usize, tab: &QueryTab) -> (String, Option<&'static str>) {
    let modified = tab.is_modified();
    let max_chars = if modified { MAX_TAB_TITLE_CHARS - 1 } else { MAX_TAB_TITLE_CHARS };
    let mut title = truncate_chars(&tab.title(), max_chars);
    if modified {
        title.push('*');
    }
    let indicator = if tab.running {
        Some("⟳")
    } else if tab.has_error || tab.tx.is_aborted() {
        Some("✗")
    } else if tab.tx.status == TxStatus::Open {
        Some("TX")
    } else {
        None
    };
    (format!(" {} {} ", index + 1, title), indicator)
}

fn tab_display_width(label: &str, indicator: Option<&str>) -> usize {
    label.chars().count() + indicator.map_or(0, |s| s.chars().count() + 1)
}

/// Calcule la fenêtre d'onglets `[start..end)` à afficher pour que l'onglet actif soit toujours visible.
fn compute_visible_range(widths: &[usize], active: usize, max_width: usize) -> (usize, usize) {
    if widths.is_empty() || max_width == 0 {
        return (0, 0);
    }
    let sep = 1usize; // espace entre deux onglets
    let total: usize = widths.iter().sum::<usize>() + widths.len().saturating_sub(1) * sep;
    if total <= max_width {
        return (0, widths.len());
    }

    let mut start = active;
    let mut end = active + 1;
    let mut used = widths[active];

    loop {
        let mut grew = false;
        if end < widths.len() {
            let left_arrow = usize::from(start > 0) * 2;
            let right_arrow = usize::from(end + 1 < widths.len()) * 2;
            let cand = used + sep + widths[end] + left_arrow + right_arrow;
            if cand <= max_width {
                used += sep + widths[end];
                end += 1;
                grew = true;
            }
        }
        if start > 0 {
            let left_arrow = usize::from(start - 1 > 0) * 2;
            let right_arrow = usize::from(end < widths.len()) * 2;
            let cand = used + sep + widths[start - 1] + left_arrow + right_arrow;
            if cand <= max_width {
                used += sep + widths[start - 1];
                start -= 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    (start, end)
}

/// Dessine la barre d'onglets au-dessus de l'éditeur (sans couleur serveur).
#[allow(dead_code)]
pub fn draw_tab_bar(f: &mut Frame, manager: &TabManager, area: Rect) {
    draw_tab_bar_with_servers(f, manager, &[], area);
}

/// Dessine la barre d'onglets au-dessus de l'éditeur en appliquant la couleur du serveur connecté.
pub fn draw_tab_bar_with_servers(
    f: &mut Frame,
    manager: &TabManager,
    servers: &[crate::config::Server],
    area: Rect,
) -> Vec<(u16, u16, usize)> {
    let mut hits = Vec::new();
    if area.width == 0 || area.height == 0 {
        return hits;
    }

    let parts: Vec<(String, Option<&'static str>)> =
        manager.tabs().iter().enumerate().map(|(i, t)| format_tab_parts(i, t)).collect();
    let tab_servers: Vec<Option<&crate::config::Server>> = manager
        .tabs()
        .iter()
        .map(|t| t.target.as_ref().and_then(|(idx, _)| servers.get(*idx)))
        .collect();
    let widths: Vec<usize> = parts
        .iter()
        .enumerate()
        .map(|(i, (l, ind))| {
            let extra = if i != manager.active_index()
                && tab_servers[i].and_then(crate::server_meta::server_color).is_some()
            {
                2
            } else {
                0
            };
            tab_display_width(l, *ind) + extra
        })
        .collect();
    let (start, end) = compute_visible_range(&widths, manager.active_index(), area.width as usize);

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used_width = 0usize;

    if start > 0 {
        spans.push(Span::styled("◀ ", Style::default().fg(Color::DarkGray)));
        used_width += 2;
    }

    for i in start..end {
        if i > start {
            spans.push(Span::raw(" "));
            used_width += 1;
        }
        let tab = &manager.tabs()[i];
        let (label, indicator) = &parts[i];
        let is_active = i == manager.active_index();
        let server = tab_servers[i];
        let (pill_base, inactive_dot) = crate::server_meta::tab_pill_style(is_active, server);

        let (base_style, ind_style) = if is_active {
            let base = pill_base;
            let ind = if tab.running {
                base
            } else if tab.has_error || tab.tx.is_aborted() {
                if server.and_then(crate::server_meta::server_color).is_some() {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::LightRed)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Red).bg(Color::Cyan).add_modifier(Modifier::BOLD)
                }
            } else if tab.tx.status == TxStatus::Open {
                Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)
            } else {
                base
            };
            (base, ind)
        } else if tab.running {
            let s = Style::default().fg(Color::Yellow).bg(Color::DarkGray);
            (s, s.add_modifier(Modifier::BOLD))
        } else if tab.has_error || tab.tx.is_aborted() {
            let s = Style::default().fg(Color::LightRed).bg(Color::DarkGray);
            (s, s.add_modifier(Modifier::BOLD))
        } else if tab.tx.status == TxStatus::Open {
            let s = pill_base;
            let ind =
                Style::default().fg(Color::Yellow).bg(Color::DarkGray).add_modifier(Modifier::BOLD);
            (s, ind)
        } else {
            (pill_base, pill_base)
        };

        if let Some(dot) = inactive_dot {
            spans.push(dot);
        }

        if let Some(ind) = indicator {
            // Coupe l'espace final du label pour coller l'indicateur dans la pastille.
            let trimmed = label.strip_suffix(' ').unwrap_or(label);
            spans.push(Span::styled(trimmed.to_string(), base_style));
            spans.push(Span::styled(format!(" {ind} "), ind_style));
        } else {
            spans.push(Span::styled(label.clone(), base_style));
        }
        let x0 = area.x + used_width as u16;
        hits.push((x0, x0 + widths[i] as u16, i));
        used_width += widths[i];
    }

    if end < manager.len() {
        spans.push(Span::styled(" ▶", Style::default().fg(Color::DarkGray)));
        used_width += 2;
    }

    let hint = "  + Ctrl+T";
    if used_width + hint.chars().count() <= area.width as usize {
        spans.push(Span::styled(hint, Style::default().fg(Color::DarkGray)));
    }

    f.render_widget(Paragraph::new(Line::from(spans)), area);
    hits
}

/// Dessine la fenêtre de confirmation de fermeture d'onglet (`o` / `n`).
pub fn draw_close_confirm(f: &mut Frame, manager: &TabManager, area: Rect) {
    let Some(confirm) = manager.close_confirm() else {
        return;
    };
    let popup = centered_rect(area, 64, 5);
    if popup.width < 6 || popup.height < 3 {
        return;
    }
    crate::mouse::popup(f, popup);
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Yellow))
        .title(" Fermer l'onglet ");
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let question = if confirm.running {
        format!("Une requête est en cours dans « {} ». Fermer quand même ?", confirm.title)
    } else {
        format!(
            "L'onglet « {} » contient des modifications non enregistrées. Fermer quand même ?",
            confirm.title
        )
    };
    let lines = vec![
        Line::from(question),
        Line::from(Span::styled(
            "o : fermer · n / Échap : annuler",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

fn centered_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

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

    fn sample_result(col: &str, vals: &[&str]) -> QueryResult {
        QueryResult {
            columns: vec![col.into()],
            rows: vals.iter().map(|v| vec![Some((*v).into())]).collect(),
            message: format!("{} ligne(s)", vals.len()),
            truncated: false,
        }
    }

    #[test]
    fn open_and_titles_follow_target_or_sequence() {
        let mut mgr = TabManager::new();
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active().title(), "Requête 1");
        assert!(mgr.active().is_editor_empty());

        let id2 = mgr.open(Some((0, "demo".into())));
        assert_eq!(mgr.len(), 2);
        assert_eq!(mgr.active_index(), 1);
        assert_eq!(mgr.active_id(), id2);
        assert_eq!(mgr.active().title(), "demo");
        assert_eq!(mgr.active().target, Some((0, "demo".into())));

        let id3 = mgr.open(None);
        assert_eq!(mgr.len(), 3);
        assert_eq!(mgr.active_id(), id3);
        assert_eq!(mgr.active().title(), "Requête 3");
    }

    #[test]
    fn navigation_next_prev_and_alt_numbers() {
        let mut mgr = TabManager::new();
        // Avec un seul onglet, next/prev ne changent rien.
        assert!(!mgr.next());
        assert!(!mgr.prev());
        assert!(!mgr.select_one_based(1));
        assert!(!mgr.select_one_based(2));

        let id1 = mgr.active_id();
        let id2 = mgr.open(Some((0, "demo".into())));
        let id3 = mgr.open(Some((0, "postgres".into())));
        assert_eq!(mgr.active_id(), id3);

        // Boucle sur next : 3 -> 1 -> 2 -> 3.
        assert!(mgr.next());
        assert_eq!(mgr.active_id(), id1);
        assert!(mgr.next());
        assert_eq!(mgr.active_id(), id2);

        // Prev : 2 -> 1 -> 3.
        assert!(mgr.prev());
        assert_eq!(mgr.active_id(), id1);
        assert!(mgr.prev());
        assert_eq!(mgr.active_id(), id3);

        // Accès direct 1-indexé (Alt+1..Alt+9).
        assert!(mgr.select_one_based(1));
        assert_eq!(mgr.active_id(), id1);
        assert!(mgr.select_one_based(2));
        assert_eq!(mgr.active_id(), id2);
        assert!(!mgr.select_one_based(0));
        assert!(!mgr.select_one_based(9));
        assert_eq!(mgr.active_id(), id2);
    }

    #[test]
    fn close_never_closes_last_and_confirms_when_non_empty() {
        let mut mgr = TabManager::new();
        assert_eq!(mgr.request_close_active(), CloseOutcome::LastTab);
        assert_eq!(mgr.len(), 1);

        // Nouvel onglet vide : fermeture immédiate sans confirmation.
        mgr.open(Some((0, "demo".into())));
        assert_eq!(mgr.len(), 2);
        let outcome = mgr.request_close_active();
        assert_eq!(
            outcome,
            CloseOutcome::Closed { closed_title: "demo".into(), active_title: "Requête 1".into() }
        );
        assert_eq!(mgr.len(), 1);
        assert!(!mgr.is_confirming_close());

        // Onglet avec du SQL : demande confirmation o/n.
        mgr.open(Some((0, "analytics".into())));
        mgr.active_mut().set_editor_text("SELECT 1;");
        assert!(!mgr.active().is_editor_empty());
        let outcome = mgr.request_close_active();
        assert!(matches!(outcome, CloseOutcome::NeedsConfirm { .. }));
        assert!(mgr.is_confirming_close());
        assert_eq!(mgr.len(), 2);

        // Touche quelconque ignorée, puis 'n' annule.
        assert_eq!(mgr.handle_confirm_key(key(KeyCode::Char('x'))), ConfirmAction::Consumed);
        assert!(mgr.is_confirming_close());
        assert!(matches!(
            mgr.handle_confirm_key(key(KeyCode::Char('n'))),
            ConfirmAction::Cancelled(_)
        ));
        assert!(!mgr.is_confirming_close());
        assert_eq!(mgr.len(), 2);

        // Nouvelle tentative puis 'o' confirme la fermeture.
        assert!(matches!(mgr.request_close_active(), CloseOutcome::NeedsConfirm { .. }));
        assert!(matches!(
            mgr.handle_confirm_key(key(KeyCode::Char('o'))),
            ConfirmAction::Closed(_)
        ));
        assert!(!mgr.is_confirming_close());
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.active().title(), "Requête 1");
    }

    #[test]
    fn close_middle_tab_adjusts_active_index_and_keeps_ids_stable() {
        let mut mgr = TabManager::new();
        let id1 = mgr.active_id();
        let id2 = mgr.open(Some((0, "b2".into())));
        let id3 = mgr.open(Some((0, "b3".into())));
        // Actif = b3 (index 2). Fermer b2 (index 1) doit garder b3 actif (nouvel index 1).
        assert_eq!(mgr.close_by_id(id2), Some("b2".into()));
        assert_eq!(mgr.active_id(), id3);
        assert_eq!(mgr.active_index(), 1);
        // L'ID d'un nouvel onglet ne réutilise jamais un ancien ID.
        let id4 = mgr.open(None);
        assert!(id4 > id3 && id4 != id2 && id4 != id1);
    }

    #[test]
    fn async_result_and_error_route_to_origin_tab_even_after_switch() {
        let mut mgr = TabManager::new();
        let id1 = mgr.active_id();
        mgr.active_mut().target = Some((0, "demo".into()));
        let id2 = mgr.open(Some((0, "postgres".into())));

        // Une requête démarre dans l'onglet 1, puis l'utilisateur bascule sur l'onglet 2.
        mgr.select_one_based(1);
        mgr.set_running(id1, true);
        assert!(mgr.get_by_id(id1).unwrap().running);

        mgr.select_one_based(2);
        assert_eq!(mgr.active_id(), id2);
        assert!(!mgr.active().running);

        // Le résultat de l'onglet 1 arrive pendant que l'onglet 2 est actif.
        let routed = mgr.route_rows(id1, sample_result("nom", &["Alice", "Bob"])).unwrap();
        assert_eq!(routed, Routed { tab_title: "demo".into(), is_active: false });

        // L'onglet 1 a bien reçu les lignes, pas l'onglet 2.
        let t1 = mgr.get_by_id(id1).unwrap();
        assert!(!t1.running);
        assert!(!t1.has_error);
        assert_eq!(t1.result.rows.len(), 2);
        assert_eq!(t1.result_state.selected(), Some(0));

        let t2 = mgr.get_by_id(id2).unwrap();
        assert!(t2.result.rows.is_empty());
        assert!(!t2.has_error);

        // Une erreur sur l'onglet 1 marque l'onglet 1 sans toucher l'onglet 2.
        mgr.set_running(id1, true);
        let err_routed = mgr.route_error(id1, "syntax error".into()).unwrap();
        assert_eq!(err_routed, Routed { tab_title: "demo".into(), is_active: false });
        assert!(mgr.get_by_id(id1).unwrap().has_error);
        assert_eq!(mgr.get_by_id(id1).unwrap().last_error.as_deref(), Some("syntax error"));
        assert!(!mgr.get_by_id(id2).unwrap().has_error);

        // Si l'onglet d'origine a été fermé avant la fin, le routage renvoie None sans paniquer.
        assert!(mgr.close_by_id(id1).is_some());
        assert!(mgr.route_rows(id1, sample_result("x", &["1"])).is_none());
        assert!(mgr.route_error(id1, "err".into()).is_none());
    }

    #[test]
    fn route_table_preview_and_grid_mutations_stay_isolated_per_tab() {
        let mut mgr = TabManager::new();
        let id1 = mgr.active_id();
        let id2 = mgr.open(Some((0, "autre".into())));

        let res = QueryResult {
            columns: vec!["id".into(), "nom".into()],
            rows: vec![vec![Some("1".into()), Some("Alpha".into())]],
            message: "1 ligne(s)".into(),
            truncated: false,
        };
        let routed = mgr
            .route_table_preview(
                id1,
                res,
                0,
                "demo".into(),
                "ventes".into(),
                "clients".into(),
                vec!["id".into()],
            )
            .unwrap();
        assert!(!routed.is_active);
        assert!(mgr.get_by_id(id1).unwrap().edit.is_editable());
        assert!(!mgr.get_by_id(id2).unwrap().edit.is_editable());

        // Mise à jour, insertion et suppression routées vers l'onglet 1 alors que l'onglet 2 est actif.
        let (_, msg) = mgr
            .route_cell_updated(id1, 0, Some(vec![Some("1".into()), Some("Alpha!".into())]))
            .unwrap();
        assert_eq!(msg, "Cellule mise à jour.");
        assert_eq!(mgr.get_by_id(id1).unwrap().result.rows[0][1].as_deref(), Some("Alpha!"));

        let (_, msg) =
            mgr.route_row_inserted(id1, Some(vec![Some("2".into()), Some("Beta".into())])).unwrap();
        assert_eq!(msg, "Ligne insérée.");
        assert_eq!(mgr.get_by_id(id1).unwrap().result.rows.len(), 2);
        assert!(mgr.get_by_id(id2).unwrap().result.rows.is_empty());

        let (_, msg) = mgr.route_row_deleted(id1, 0, 1).unwrap();
        assert!(msg.contains("Ligne supprimée"));
        assert_eq!(mgr.get_by_id(id1).unwrap().result.rows.len(), 1);
        assert_eq!(mgr.get_by_id(id1).unwrap().result.rows[0][0].as_deref(), Some("2"));
    }

    #[test]
    fn shortcuts_match_all_bindings() {
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            Some(TabShortcut::New)
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL)),
            Some(TabShortcut::Close)
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::PageDown, KeyModifiers::CONTROL)),
            Some(TabShortcut::Next)
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::PageUp, KeyModifiers::CONTROL)),
            Some(TabShortcut::Prev)
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Right, KeyModifiers::ALT)),
            Some(TabShortcut::Next)
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Left, KeyModifiers::ALT)),
            Some(TabShortcut::Prev)
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Char('1'), KeyModifiers::ALT)),
            Some(TabShortcut::GoTo(1))
        );
        assert_eq!(
            match_shortcut(key_mod(KeyCode::Char('9'), KeyModifiers::ALT | KeyModifiers::SHIFT)),
            Some(TabShortcut::GoTo(9))
        );
        // Touches normales non interceptées.
        assert_eq!(match_shortcut(key(KeyCode::Char('t'))), None);
        assert_eq!(match_shortcut(key(KeyCode::Char('1'))), None);
        assert_eq!(match_shortcut(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL)), None);
    }

    #[test]
    fn draw_tab_bar_and_confirm_render_status_markers_and_handle_tiny_areas() {
        let mut mgr = TabManager::new();
        let id1 = mgr.active_id();
        mgr.active_mut().target = Some((0, "demo".into()));
        mgr.set_running(id1, true);

        let id2 = mgr.open(Some((0, "erreurs".into())));
        mgr.route_error(id2, "boom".into());

        mgr.open(Some((0, "base_avec_un_nom_extremement_long_pour_troncature".into())));

        let mut terminal = Terminal::new(TestBackend::new(90, 6)).unwrap();
        terminal
            .draw(|f| {
                let area = Rect::new(0, 0, 90, 1);
                draw_tab_bar(f, &mgr, area);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let line: String = (0..90).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(line.contains("demo"), "ligne={line}");
        assert!(line.contains("⟳"), "marqueur en cours manquant : {line}");
        assert!(line.contains("erreurs"), "ligne={line}");
        assert!(line.contains("✗"), "marqueur d'erreur manquant : {line}");
        assert!(line.contains("…"), "troncature attendue : {line}");

        // Fenêtre de confirmation de fermeture.
        mgr.active_mut().set_editor_text("SELECT 42;");
        assert!(matches!(mgr.request_close_active(), CloseOutcome::NeedsConfirm { .. }));
        terminal.draw(|f| draw_close_confirm(f, &mgr, f.area())).unwrap();

        // Zones minuscules / débordement : ne doit jamais paniquer.
        let mut narrow = Terminal::new(TestBackend::new(15, 2)).unwrap();
        narrow
            .draw(|f| {
                draw_tab_bar(f, &mgr, Rect::new(0, 0, 15, 1));
                draw_close_confirm(f, &mgr, Rect::new(0, 0, 4, 2));
            })
            .unwrap();
    }

    #[test]
    fn app_tabs_workflow_isolation_history_and_ui_draw() {
        use crate::app::{App, Focus, Node, NodeKind};
        use crate::config::{Config, Server};
        use crate::history::{Entry, History};

        let cfg = Config {
            servers: vec![Server {
                group: None,
                name: "local".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
                user: "postgres".into(),
                password: Some("postgres".into()),
                dbname: "postgres".into(),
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
                password_command: None,
                ssm_target: None,
                ssm_region: None,
                ssm_profile: None,
            }],
        };
        let mut app = App::new(cfg).unwrap();
        // Ajoute deux nœuds de base factices dans l'arbre pour tester Ctrl+T sur le nœud sélectionné.
        app.nodes.push(Node {
            kind: NodeKind::Database,
            label: "demo".into(),
            depth: 1,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: None,
            table: None,
            oid: Some(1),
        });
        app.nodes.push(Node {
            kind: NodeKind::Database,
            label: "analytics".into(),
            depth: 1,
            expanded: false,
            server: 0,
            db: Some("analytics".into()),
            schema: None,
            table: None,
            oid: Some(2),
        });

        // Impossible de fermer le dernier onglet.
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(app.tabs.len(), 1);
        assert!(app.status.contains("dernier onglet"));

        // Saisit du SQL et un état de grille distinct dans l'onglet 1.
        app.tabs.active_mut().set_editor_text("SELECT 1;");
        app.tabs.active_mut().set_result(QueryResult {
            columns: vec!["c1".into(), "c2".into(), "c3".into()],
            rows: vec![
                vec![Some("a".into()), Some("b".into()), Some("c".into())],
                vec![Some("d".into()), Some("e".into()), Some("f".into())],
            ],
            message: "2 ligne(s)".into(),
            truncated: false,
        });
        app.focus = Focus::Results;
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Right));
        assert_eq!(app.result_state().selected(), Some(1));
        assert_eq!(app.edit().selected_col, 1);

        // Sélectionne la base « demo » dans l'arbre et ouvre un nouvel onglet (Ctrl+T).
        app.selected = 1;
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.focus, Focus::Editor);
        assert_eq!(app.current(), Some(&(0, "demo".into())));
        assert_eq!(app.tabs.active().title(), "demo");
        assert!(app.tabs.active().is_editor_empty());
        assert!(app.result().rows.is_empty());

        // Sélectionne « analytics » et ouvre un 3e onglet.
        app.selected = 2;
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_eq!(app.tabs.len(), 3);
        assert_eq!(app.current(), Some(&(0, "analytics".into())));

        // Navigation Alt+1, Ctrl+PageDown, Alt+←.
        app.on_key(key_mod(KeyCode::Char('1'), KeyModifiers::ALT));
        assert_eq!(app.tabs.active_index(), 0);
        assert_eq!(app.tabs.active().editor_sql(), "SELECT 1;");
        assert_eq!(app.result_state().selected(), Some(1));
        assert_eq!(app.edit().selected_col, 1);

        app.on_key(key_mod(KeyCode::PageDown, KeyModifiers::CONTROL));
        assert_eq!(app.tabs.active_index(), 1);
        assert_eq!(app.tabs.active().title(), "demo");

        // Historique (F3 -> Entrée) recharge dans l'onglet courant (onglet 2 = demo), pas l'onglet 1.
        let hist_path = std::env::temp_dir()
            .join(format!("pgadmin4_tui_tabs_hist_{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&hist_path);
        let mut hist = History::load_from(hist_path.clone());
        hist.record(Entry {
            sql: "SELECT * FROM ventes.clients;".into(),
            server: "local".into(),
            database: "demo".into(),
            timestamp: "2026-01-01T12:00:00Z".into(),
            duration_ms: 5,
            rows: Some(10),
            error: None,
        })
        .unwrap();
        app.history = hist;
        app.on_key(key(KeyCode::F(3)));
        assert!(app.history.open);
        app.on_key(key(KeyCode::Enter));
        assert!(!app.history.open);
        assert_eq!(app.tabs.active_index(), 1);
        assert_eq!(app.tabs.active().editor_sql(), "SELECT * FROM ventes.clients;");
        assert_eq!(app.tabs.tabs()[0].editor_sql(), "SELECT 1;");
        let _ = std::fs::remove_file(&hist_path);

        // Rendu complet de l'UI sans paniquer.
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Ctrl+W sur onglet 2 (non vide) demande confirmation o/n.
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(app.tabs.is_confirming_close());
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        app.on_key(key(KeyCode::Char('n')));
        assert!(!app.tabs.is_confirming_close());
        assert_eq!(app.tabs.len(), 3);

        // Confirmation 'o' ferme l'onglet 2.
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        app.on_key(key(KeyCode::Char('o')));
        assert_eq!(app.tabs.len(), 2);

        // Onglet 3 (maintenant à l'index 1) est vide : Ctrl+W ferme directement.
        app.on_key(key_mod(KeyCode::Char('2'), KeyModifiers::ALT));
        assert_eq!(app.tabs.active().title(), "analytics");
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(!app.tabs.is_confirming_close());
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs.active().editor_sql(), "SELECT 1;");
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (bases demo et postgres)"]
    fn integration_postgres_tabs_routing_error_and_running_marker() {
        use crate::app::{App, Focus, NodeKind};
        use crate::config::{Config, Server};
        use std::time::{Duration, Instant};

        let cfg = Config {
            servers: vec![Server {
                group: None,
                name: "local".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
                user: "postgres".into(),
                password: Some("postgres".into()),
                dbname: "postgres".into(),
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
                password_command: None,
                ssm_target: None,
                ssm_region: None,
                ssm_profile: None,
            }],
        };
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

        // Déplie le serveur pour obtenir les bases demo et postgres.
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);

        let demo_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .expect("base demo introuvable");
        let pg_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "postgres")
            .expect("base postgres introuvable");

        // Ouvre un onglet sur « demo » et un autre sur « postgres ».
        app.selected = demo_idx;
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
        let demo_tab_id = app.tabs.active_id();
        assert_eq!(app.tabs.active().title(), "demo");

        app.selected = pg_idx;
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
        let pg_tab_id = app.tabs.active_id();
        assert_eq!(app.tabs.active().title(), "postgres");

        // Bascule sur l'onglet « demo », lance une requête lente (0.2s) puis change immédiatement vers « postgres ».
        app.on_key(key_mod(KeyCode::Left, KeyModifiers::ALT));
        assert_eq!(app.tabs.active_id(), demo_tab_id);
        app.tabs.active_mut().set_editor_text("SELECT pg_sleep(0.2), current_database() AS db;");
        app.on_key(key(KeyCode::F(5)));
        assert!(app.tabs.get_by_id(demo_tab_id).unwrap().running);

        // Changement d'onglet pendant l'exécution vers « postgres ».
        app.on_key(key_mod(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.tabs.active_id(), pg_tab_id);

        // Vérifie que la barre d'onglets marque « demo » avec ⟳ pendant qu'on est sur « postgres ».
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        wait_idle(&mut app);

        // Le résultat a bien été déposé dans l'onglet « demo », pas dans « postgres ».
        assert!(!app.tabs.get_by_id(demo_tab_id).unwrap().running);
        assert_eq!(app.tabs.active_id(), pg_tab_id);
        assert!(app.result().rows.is_empty());
        let demo_tab = app.tabs.get_by_id(demo_tab_id).unwrap();
        assert_eq!(demo_tab.result.rows.len(), 1);
        assert_eq!(demo_tab.result.rows[0][1].as_deref(), Some("demo"));

        // Lance une requête invalide sur « postgres », bascule vers « demo » : l'erreur reste sur « postgres ».
        app.tabs.active_mut().set_editor_text("SELECT * FROM table_qui_nexiste_pas_xyz;");
        app.on_key(key(KeyCode::F(5)));
        app.on_key(key_mod(KeyCode::Left, KeyModifiers::ALT));
        assert_eq!(app.tabs.active_id(), demo_tab_id);
        wait_idle(&mut app);

        assert!(app.tabs.get_by_id(pg_tab_id).unwrap().has_error);
        assert!(!app.tabs.get_by_id(demo_tab_id).unwrap().has_error);
        assert_eq!(app.result().rows[0][1].as_deref(), Some("demo"));
        assert_eq!(app.focus, Focus::Editor);
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    }
}
