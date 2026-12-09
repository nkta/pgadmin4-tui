//! Tri et filtre côté client sur la grille de résultats (inspiré du Data Grid de pgAdmin4).
//!
//! - `o` : trier par la colonne courante (cycle croissant `▲` → décroissant `▼` → ordre d'origine).
//!   Tri numérique si toutes les valeurs non `NULL` de la colonne sont des nombres, sinon tri texte ;
//!   les valeurs `NULL` sont toujours placées en dernier.
//! - `f` : invite de filtre texte (sous-chaîne insensible à la casse sur toutes les colonnes,
//!   `col:texte` sur une colonne, `col=valeur` égalité exacte, `col:null` pour les valeurs `NULL`).
//! - `F` : effacer le filtre actif.
//! - Maintient une table de correspondance `indice visible → indice d'origine` afin que l'édition
//!   (`e`), la suppression (`D`), l'insertion (`a`/`i`), la copie (`y`/`Y`), les actions de session
//!   du tableau de bord et l'export (`x`) ciblent toujours les bonnes lignes.

use std::cmp::Ordering;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, TableState};
use ratatui_textarea::{CursorMove, TextArea};

use crate::db::QueryResult;
use crate::edit::VisibleColumns;

/// Longueur maximale du texte de filtre affiché dans le titre de la zone Résultats.
const MAX_FILTER_TITLE_CHARS: usize = 24;

/// Sens de tri d'une colonne.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    /// Flèche affichée dans l'en-tête de la colonne triée.
    pub fn arrow(self) -> &'static str {
        match self {
            SortDirection::Asc => "▲",
            SortDirection::Desc => "▼",
        }
    }
}

/// Spécification du tri actif sur une colonne.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub col: usize,
    pub dir: SortDirection,
}

/// Mode de comparaison détecté pour une colonne.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnSortKind {
    /// Toutes les valeurs non NULL sont des entiers (`i128`).
    Integer,
    /// Toutes les valeurs non NULL sont des nombres finis (`f64`).
    Float,
    /// Comparaison textuelle (insensible à la casse, départagée par ordre lexicographique exact).
    Text,
}

impl ColumnSortKind {
    /// Vrai si le tri est numérique (entier ou flottant).
    pub fn is_numeric(self) -> bool {
        matches!(self, ColumnSortKind::Integer | ColumnSortKind::Float)
    }
}

/// Expression de filtre analysée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterExpr {
    /// Sous-chaîne insensible à la casse sur toutes les colonnes.
    AnyContains { needle_lower: String },
    /// `col:texte` : sous-chaîne insensible à la casse sur une colonne.
    ColContains { col_name: String, needle_lower: String },
    /// `col=valeur` : égalité exacte sur une colonne.
    ColEquals { col_name: String, value: String },
    /// `col:null` : valeurs SQL `NULL` sur une colonne.
    ColIsNull { col_name: String },
}

impl FilterExpr {
    /// Nom de colonne ciblé si le filtre vise une colonne précise.
    pub fn target_column(&self) -> Option<&str> {
        match self {
            FilterExpr::AnyContains { .. } => None,
            FilterExpr::ColContains { col_name, .. }
            | FilterExpr::ColEquals { col_name, .. }
            | FilterExpr::ColIsNull { col_name } => Some(col_name.as_str()),
        }
    }
}

/// État de l'invite modale de filtre (`f`).
struct FilterPrompt {
    input: TextArea<'static>,
    previous_raw: String,
}

/// État du tri et du filtre côté client pour un onglet de résultats.
#[derive(Default)]
pub struct GridView {
    sort: Option<SortSpec>,
    filter_raw: String,
    filter: Option<FilterExpr>,
    /// Indices des lignes visibles dans `QueryResult::rows` lorsque le tri ou le filtre est actif.
    visible_indices: Vec<usize>,
    /// Vrai si le filtre cible un nom de colonne inexistant dans le résultat courant.
    unknown_filter_col: Option<String>,
    prompt: Option<FilterPrompt>,
}

impl GridView {
    /// Réinitialise complètement le tri, le filtre et l'invite.
    pub fn reset(&mut self) {
        self.sort = None;
        self.filter_raw.clear();
        self.filter = None;
        self.visible_indices.clear();
        self.unknown_filter_col = None;
        self.prompt = None;
    }

    /// Vrai si l'invite de filtre (`f`) est ouverte.
    pub fn is_modal(&self) -> bool {
        self.prompt.is_some()
    }

    /// Vrai si un tri ou un filtre est actif.
    pub fn is_active(&self) -> bool {
        self.sort.is_some() || self.filter.is_some()
    }

    /// Vrai si un filtre est actif.
    pub fn has_filter(&self) -> bool {
        self.filter.is_some()
    }

    /// Spécification de tri courante, le cas échéant.
    #[allow(dead_code)]
    pub fn sort(&self) -> Option<SortSpec> {
        self.sort
    }

    /// Texte brut du filtre courant (vide si aucun filtre).
    #[allow(dead_code)]
    pub fn filter_text(&self) -> &str {
        &self.filter_raw
    }

    /// Nombre de lignes actuellement visibles dans la grille.
    pub fn visible_len(&self, res: &QueryResult) -> usize {
        if self.is_active() {
            self.visible_indices.len()
        } else {
            res.rows.len()
        }
    }

    /// Convertit un indice de ligne visible en indice d'origine dans `res.rows`.
    pub fn original_row(&self, res: &QueryResult, visible_idx: Option<usize>) -> Option<usize> {
        let vis = visible_idx?;
        if self.is_active() {
            self.visible_indices.get(vis).copied().filter(|&orig| orig < res.rows.len())
        } else {
            (vis < res.rows.len()).then_some(vis)
        }
    }

    /// Retrouve l'indice visible correspondant à une ligne d'origine, si elle est affichée.
    pub fn visible_row_of(&self, res: &QueryResult, orig_idx: usize) -> Option<usize> {
        if orig_idx >= res.rows.len() {
            return None;
        }
        if self.is_active() {
            self.visible_indices.iter().position(|&idx| idx == orig_idx)
        } else {
            Some(orig_idx)
        }
    }

    /// Indices (dans le résultat d'origine) des lignes visibles, dans l'ordre affiché.
    pub fn visible_index_list(&self, res: &QueryResult) -> Vec<usize> {
        if self.is_active() { self.visible_indices.clone() } else { (0..res.rows.len()).collect() }
    }

    /// Itérateur sur les lignes visibles dans leur ordre courant (filtrées et triées).
    pub fn visible_rows<'a>(&'a self, res: &'a QueryResult) -> VisibleRowsIter<'a> {
        if self.is_active() {
            VisibleRowsIter::Mapped { rows: &res.rows, indices: self.visible_indices.iter() }
        } else {
            VisibleRowsIter::Direct(res.rows.iter())
        }
    }

    /// Construit un [`QueryResult`] matérialisant uniquement les lignes visibles dans leur ordre courant
    /// (utilisé par l'export `x`).
    pub fn visible_result(&self, res: &QueryResult) -> QueryResult {
        if !self.is_active() {
            return res.clone();
        }
        QueryResult {
            columns: res.columns.clone(),
            rows: self.visible_rows(res).cloned().collect(),
            message: res.message.clone(),
            truncated: res.truncated,
        }
    }

    /// Libellé d'en-tête d'une colonne, avec l'indicateur `▲` / `▼` si elle est triée.
    pub fn header_label(&self, res: &QueryResult, col: usize) -> String {
        let Some(name) = res.columns.get(col) else {
            return String::new();
        };
        match self.sort {
            Some(spec) if spec.col == col => format!("{name} {}", spec.dir.arrow()),
            _ => name.clone(),
        }
    }

    /// Élargit au besoin la colonne triée pour éviter que l'indicateur `▲`/`▼` ne soit tronqué.
    pub fn widen_sorted_header(&self, vis: &mut VisibleColumns, res: &QueryResult) {
        let Some(spec) = self.sort else {
            return;
        };
        let Some(pos) = vis.cols.iter().position(|&c| c == spec.col) else {
            return;
        };
        let needed = self.header_label(res, spec.col).chars().count().clamp(3, 42) as u16;
        if let Some(Constraint::Length(w)) = vis.widths.get_mut(pos)
            && *w < needed
        {
            *w = needed;
        }
    }

    /// Formate le bloc de compteurs dans le titre de la zone Résultats / Tableau de bord.
    pub fn format_counts(&self, res: &QueryResult, selected_col: usize, editable: bool) -> String {
        if res.columns.is_empty() {
            return String::new();
        }
        let editable_part = if editable { " · modifiable" } else { "" };
        if self.has_filter() {
            let vis = self.visible_len(res);
            let total = res.rows.len();
            let filter_preview = truncate_chars(self.filter_raw.trim(), MAX_FILTER_TITLE_CHARS);
            format!(
                "· {vis}/{total} lignes · filtre « {filter_preview} » · col {}/{}{} ",
                selected_col + 1,
                res.columns.len(),
                editable_part,
            )
        } else {
            format!(
                "· {} ligne(s) · col {}/{}{} ",
                res.rows.len(),
                selected_col + 1,
                res.columns.len(),
                editable_part,
            )
        }
    }

    // ---------- Tri (`o`) ----------

    /// Bascule le tri sur `col` (croissant → décroissant → ordre d'origine), recalcule la vue
    /// et renvoie le message pour la barre d'état.
    pub fn toggle_sort(
        &mut self,
        col: usize,
        res: &QueryResult,
        state: &mut TableState,
    ) -> String {
        if res.columns.is_empty() || col >= res.columns.len() {
            return "Aucun résultat à trier.".into();
        }
        self.sort = match self.sort {
            Some(spec) if spec.col == col && spec.dir == SortDirection::Asc => {
                Some(SortSpec { col, dir: SortDirection::Desc })
            }
            Some(spec) if spec.col == col && spec.dir == SortDirection::Desc => None,
            _ => Some(SortSpec { col, dir: SortDirection::Asc }),
        };
        self.rebuild(res);
        // Repart du haut de la liste triée pour afficher immédiatement les premières valeurs.
        *state = TableState::default();
        if self.visible_len(res) > 0 {
            state.select(Some(0));
        }
        match self.sort {
            Some(spec) => {
                let col_name = &res.columns[spec.col];
                let kind = detect_column_sort_kind(res, spec.col);
                let kind_note = if kind.is_numeric() { " (numérique)" } else { "" };
                let dir_label = match spec.dir {
                    SortDirection::Asc => "croissant",
                    SortDirection::Desc => "décroissant",
                };
                format!("Tri {dir_label}{kind_note} sur « {col_name} » {}", spec.dir.arrow())
            }
            None => "Tri supprimé (ordre d'origine).".into(),
        }
    }

    // ---------- Filtre (`f` / `F`) ----------

    /// Ouvre l'invite de filtre texte (`f`) pré-remplie avec le filtre courant.
    pub fn start_filter_prompt(&mut self, res: &QueryResult) -> String {
        if res.columns.is_empty() {
            return "Aucun résultat à filtrer.".into();
        }
        let current = self.filter_raw.clone();
        self.prompt = Some(FilterPrompt {
            input: new_single_line_textarea(&current),
            previous_raw: current,
        });
        "Filtre : texte · col:texte · col=valeur · col:null · Entrée : appliquer · Échap : annuler"
            .into()
    }

    /// Efface le filtre actif (`F`) en essayant de conserver la ligne sélectionnée.
    pub fn clear_filter(&mut self, res: &QueryResult, state: &mut TableState) -> String {
        if !self.has_filter() && self.filter_raw.is_empty() {
            return "Aucun filtre actif.".into();
        }
        let keep_orig = self.original_row(res, state.selected());
        self.filter_raw.clear();
        self.filter = None;
        self.unknown_filter_col = None;
        self.rebuild_keeping_row(res, keep_orig, state);
        format!("Filtre effacé ({} ligne(s)).", res.rows.len())
    }

    /// Applique directement un texte de filtre (utile aussi pour les tests unitaires).
    #[allow(dead_code)]
    pub fn set_filter(
        &mut self,
        raw: &str,
        res: &QueryResult,
        state: &mut TableState,
    ) -> String {
        let keep_orig = self.original_row(res, state.selected());
        self.apply_filter_raw(raw, res);
        self.sync_selection_after_filter(res, keep_orig, state);
        self.filter_status(res)
    }

    /// Traite une touche lorsque l'invite de filtre est ouverte.
    pub fn handle_modal_key(
        &mut self,
        key: KeyEvent,
        res: &QueryResult,
        state: &mut TableState,
    ) -> Option<String> {
        let prompt = self.prompt.as_mut()?;
        if key.code == KeyCode::Esc {
            let prev = prompt.previous_raw.clone();
            self.prompt = None;
            let keep_orig = self.original_row(res, state.selected());
            self.apply_filter_raw(&prev, res);
            self.sync_selection_after_filter(res, keep_orig, state);
            return Some("Filtre annulé.".into());
        }
        if key.code == KeyCode::Enter {
            let raw = prompt.input.lines().join("");
            self.prompt = None;
            let keep_orig = self.original_row(res, state.selected());
            self.apply_filter_raw(&raw, res);
            self.sync_selection_after_filter(res, keep_orig, state);
            return Some(self.filter_status(res));
        }
        if key.code == KeyCode::Char('u') && key.modifiers.contains(KeyModifiers::CONTROL) {
            prompt.input = new_single_line_textarea("");
            let keep_orig = self.original_row(res, state.selected());
            self.apply_filter_raw("", res);
            self.sync_selection_after_filter(res, keep_orig, state);
            return None;
        }
        // Empêche l'insertion de sauts de ligne dans l'invite mono-ligne.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('j') | KeyCode::Char('m'))
        {
            return None;
        }
        prompt.input.input(key);
        let raw = prompt.input.lines().join("");
        let keep_orig = self.original_row(res, state.selected());
        self.apply_filter_raw(&raw, res);
        self.sync_selection_after_filter(res, keep_orig, state);
        None
    }

    /// Dessine l'invite modale de filtre au-dessus de la zone Résultats.
    pub fn draw_overlay(&mut self, f: &mut Frame, area: Rect, res: &QueryResult) {
        if self.prompt.is_none() {
            return;
        }
        let vis = self.visible_len(res);
        let total = res.rows.len();
        let has_filter = self.has_filter();
        let has_warn = self.unknown_filter_col.is_some();
        let height = if has_warn { 5 } else { 4 };
        let popup = centered_rect(area, 74, height);
        if popup.width < 6 || popup.height < 3 {
            return;
        }
        f.render_widget(Clear, popup);

        let title = if has_filter {
            format!(" Filtrer les résultats ({vis}/{total} lignes) ")
        } else {
            format!(" Filtrer les résultats ({total} ligne(s)) ")
        };
        let border_color = if has_warn { Color::Yellow } else { Color::Cyan };
        let block = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color))
            .title(title);
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let Some(prompt) = self.prompt.as_mut() else {
            return;
        };
        prompt
            .input
            .set_placeholder_text("texte · col:texte · col=valeur · col:null");
        prompt.input.set_cursor_line_style(Style::default());
        prompt.input.set_cursor_style(Style::default().reversed());

        if let Some(col) = &self.unknown_filter_col
            && inner.height >= 3
        {
            let [input_area, warn_area, hint_area] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(1),
            ])
            .areas(inner);
            f.render_widget(&prompt.input, input_area);
            f.render_widget(
                Paragraph::new(format!("Colonne « {col} » introuvable."))
                    .style(Style::default().fg(Color::Yellow)),
                warn_area,
            );
            f.render_widget(
                Paragraph::new("Entrée : appliquer · Ctrl+U : vider · Échap : annuler")
                    .style(Style::default().fg(Color::DarkGray)),
                hint_area,
            );
        } else if inner.height >= 2 {
            let [input_area, hint_area] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
            f.render_widget(&prompt.input, input_area);
            f.render_widget(
                Paragraph::new("Entrée : appliquer · Ctrl+U : vider · Échap : annuler")
                    .style(Style::default().fg(Color::DarkGray)),
                hint_area,
            );
        } else {
            f.render_widget(&prompt.input, inner);
        }
    }

    // ---------- Synchronisation après mutation ou rafraîchissement ----------

    /// Recalcule `visible_indices` à partir de `res` selon le filtre et le tri actifs.
    pub fn rebuild(&mut self, res: &QueryResult) {
        if let Some(spec) = self.sort
            && spec.col >= res.columns.len()
        {
            self.sort = None;
        }
        if !self.filter_raw.trim().is_empty() {
            self.filter = parse_filter(&self.filter_raw, &res.columns);
        } else {
            self.filter = None;
        }
        self.unknown_filter_col = None;

        if !self.is_active() {
            self.visible_indices.clear();
            return;
        }

        let mut indices: Vec<usize> = match &self.filter {
            None => (0..res.rows.len()).collect(),
            Some(expr) => {
                if let Some(col_name) = expr.target_column() {
                    let cols = resolve_columns(&res.columns, col_name);
                    if cols.is_empty() {
                        self.unknown_filter_col = Some(col_name.to_string());
                        Vec::new()
                    } else {
                        res.rows
                            .iter()
                            .enumerate()
                            .filter(|(_, row)| row_matches_filter(row, expr, &cols))
                            .map(|(i, _)| i)
                            .collect()
                    }
                } else {
                    res.rows
                        .iter()
                        .enumerate()
                        .filter(|(_, row)| row_matches_filter(row, expr, &[]))
                        .map(|(i, _)| i)
                        .collect()
                }
            }
        };

        if let Some(spec) = self.sort {
            sort_indices(&mut indices, res, spec);
        }
        self.visible_indices = indices;
    }

    /// Recalcule la vue et conserve si possible la sélection sur la ligne d'origine `orig_row`.
    pub fn rebuild_keeping_row(
        &mut self,
        res: &QueryResult,
        orig_row: Option<usize>,
        state: &mut TableState,
    ) {
        let prev_vis = state.selected();
        self.rebuild(res);
        let vis_len = self.visible_len(res);
        if vis_len == 0 {
            state.select(None);
            state.select_column(None);
            return;
        }
        if let Some(orig) = orig_row
            && let Some(vis) = self.visible_row_of(res, orig)
        {
            state.select(Some(vis));
            return;
        }
        let fallback = prev_vis.unwrap_or(0).min(vis_len - 1);
        state.select(Some(fallback));
    }

    /// Recalcule la vue après suppression d'une ligne, en gardant le curseur sur la même position visible.
    pub fn rebuild_after_delete(
        &mut self,
        res: &QueryResult,
        prev_vis: Option<usize>,
        state: &mut TableState,
    ) {
        self.rebuild(res);
        let vis_len = self.visible_len(res);
        if vis_len == 0 {
            state.select(None);
            state.select_column(None);
        } else {
            state.select(Some(prev_vis.unwrap_or(0).min(vis_len - 1)));
        }
    }

    /// Recalcule la vue après insertion d'une ligne (`new_orig_idx`) et la sélectionne si elle est visible.
    /// Renvoie `true` si la ligne insérée est visible sous le filtre courant.
    pub fn rebuild_after_insert(
        &mut self,
        res: &QueryResult,
        new_orig_idx: usize,
        state: &mut TableState,
    ) -> bool {
        let prev_vis = state.selected();
        self.rebuild(res);
        if let Some(vis) = self.visible_row_of(res, new_orig_idx) {
            state.select(Some(vis));
            return true;
        }
        let vis_len = self.visible_len(res);
        if vis_len == 0 {
            state.select(None);
            state.select_column(None);
        } else {
            state.select(Some(prev_vis.unwrap_or(0).min(vis_len - 1)));
        }
        false
    }

    // ---------- Export (`x`) ----------

    /// Message de barre d'état à l'ouverture de l'invite d'export (`x`) lorsque tri/filtre est actif.
    pub fn export_prompt_status(&self, res: &QueryResult, default_msg: String) -> String {
        if !self.is_active() || res.columns.is_empty() {
            return default_msg;
        }
        let vis = self.visible_len(res);
        let total = res.rows.len();
        let qual = self.export_qualifier();
        if self.has_filter() {
            format!(
                "Export des {vis}/{total} lignes visibles ({qual}) · Entrée : exporter · Échap : annuler"
            )
        } else {
            format!(
                "Export des {total} lignes visibles ({qual}) · Entrée : exporter · Échap : annuler"
            )
        }
    }

    /// Enrichit le message de confirmation d'export (`x`) pour préciser que les lignes visibles
    /// (filtrées et/ou triées) ont été exportées.
    pub fn annotate_export_status(&self, msg: String, res: &QueryResult) -> String {
        if !self.is_active() {
            return msg;
        }
        let Some((_, path)) = msg
            .split_once(" lignes exportées vers ")
            .or_else(|| msg.split_once(" ligne exportée vers "))
        else {
            return msg;
        };
        let vis = self.visible_len(res);
        let total = res.rows.len();
        let qual = self.export_qualifier();
        if self.has_filter() {
            format!("{vis}/{total} lignes visibles exportées ({qual}) vers {path}")
        } else {
            let unit = if total <= 1 {
                "ligne visible exportée"
            } else {
                "lignes visibles exportées"
            };
            format!("{total} {unit} ({qual}) vers {path}")
        }
    }

    fn export_qualifier(&self) -> &'static str {
        match (self.has_filter(), self.sort.is_some()) {
            (true, true) => "filtrées et triées",
            (true, false) => "filtrées",
            (false, true) => "triées",
            (false, false) => "",
        }
    }

    fn apply_filter_raw(&mut self, raw: &str, res: &QueryResult) {
        self.filter_raw = raw.to_string();
        self.rebuild(res);
    }

    fn sync_selection_after_filter(
        &self,
        res: &QueryResult,
        keep_orig: Option<usize>,
        state: &mut TableState,
    ) {
        let vis_len = self.visible_len(res);
        if vis_len == 0 {
            *state = TableState::default();
            return;
        }
        if let Some(orig) = keep_orig
            && let Some(vis) = self.visible_row_of(res, orig)
        {
            state.select(Some(vis));
            return;
        }
        *state = TableState::default();
        state.select(Some(0));
    }

    fn filter_status(&self, res: &QueryResult) -> String {
        if !self.has_filter() {
            return "Filtre effacé.".into();
        }
        let raw = self.filter_raw.trim();
        let vis = self.visible_len(res);
        let total = res.rows.len();
        if let Some(col) = &self.unknown_filter_col {
            format!("Filtre « {raw} » : {vis}/{total} lignes (colonne « {col} » introuvable)")
        } else {
            format!("Filtre « {raw} » : {vis}/{total} lignes")
        }
    }
}

/// Itérateur sur les lignes visibles d'un [`QueryResult`], sans copie.
pub enum VisibleRowsIter<'a> {
    Direct(std::slice::Iter<'a, Vec<Option<String>>>),
    Mapped {
        rows: &'a [Vec<Option<String>>],
        indices: std::slice::Iter<'a, usize>,
    },
}

impl<'a> Iterator for VisibleRowsIter<'a> {
    type Item = &'a Vec<Option<String>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            VisibleRowsIter::Direct(it) => it.next(),
            VisibleRowsIter::Mapped { rows, indices } => {
                for &idx in indices.by_ref() {
                    if let Some(row) = rows.get(idx) {
                        return Some(row);
                    }
                }
                None
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            VisibleRowsIter::Direct(it) => it.size_hint(),
            VisibleRowsIter::Mapped { indices, .. } => (0, indices.size_hint().1),
        }
    }
}

// ---------- Logique pure : tri ----------

/// Détermine si une colonne peut être triée numériquement (toutes les valeurs non NULL
/// sont des nombres valides et finis), sinon en texte.
pub fn detect_column_sort_kind(res: &QueryResult, col: usize) -> ColumnSortKind {
    let mut has_non_null = false;
    let mut all_int = true;
    let mut all_float = true;

    for row in &res.rows {
        let Some(val) = row.get(col).and_then(|v| v.as_deref()) else {
            continue;
        };
        has_non_null = true;
        let trimmed = val.trim();
        if trimmed.is_empty() {
            return ColumnSortKind::Text;
        }
        if all_int && trimmed.parse::<i128>().is_err() {
            all_int = false;
        }
        if all_float {
            match trimmed.parse::<f64>() {
                Ok(n) if n.is_finite() => {}
                _ => {
                    all_float = false;
                }
            }
        }
        if !all_int && !all_float {
            return ColumnSortKind::Text;
        }
    }

    if !has_non_null {
        ColumnSortKind::Text
    } else if all_int {
        ColumnSortKind::Integer
    } else if all_float {
        ColumnSortKind::Float
    } else {
        ColumnSortKind::Text
    }
}

/// Trie en place `indices` selon `spec` (NULL toujours en dernier, tri stable par indice d'origine).
fn sort_indices(indices: &mut [usize], res: &QueryResult, spec: SortSpec) {
    let kind = detect_column_sort_kind(res, spec.col);
    indices.sort_by(|&ia, &ib| {
        let va = res.rows.get(ia).and_then(|r| r.get(spec.col)).and_then(|v| v.as_deref());
        let vb = res.rows.get(ib).and_then(|r| r.get(spec.col)).and_then(|v| v.as_deref());
        compare_cells(va, vb, kind, spec.dir).then_with(|| ia.cmp(&ib))
    });
}

fn compare_cells(
    a: Option<&str>,
    b: Option<&str>,
    kind: ColumnSortKind,
    dir: SortDirection,
) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(sa), Some(sb)) => {
            let ord = match kind {
                ColumnSortKind::Integer => {
                    let na = sa.trim().parse::<i128>().unwrap_or(0);
                    let nb = sb.trim().parse::<i128>().unwrap_or(0);
                    na.cmp(&nb)
                }
                ColumnSortKind::Float => {
                    let na = normalize_zero(sa.trim().parse::<f64>().unwrap_or(0.0));
                    let nb = normalize_zero(sb.trim().parse::<f64>().unwrap_or(0.0));
                    na.total_cmp(&nb)
                }
                ColumnSortKind::Text => sa.to_lowercase().cmp(&sb.to_lowercase()).then_with(|| sa.cmp(sb)),
            };
            match dir {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            }
        }
    }
}

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

// ---------- Logique pure : filtre ----------

/// Analyse une chaîne de filtre utilisateur en [`FilterExpr`].
///
/// Syntaxes prises en charge :
/// - `texte` : sous-chaîne insensible à la casse sur toutes les colonnes ;
/// - `col:texte` : sous-chaîne insensible à la casse sur la colonne `col` ;
/// - `col=valeur` : égalité exacte sur la colonne `col` ;
/// - `col:null` : valeurs `NULL` sur la colonne `col` ;
/// - `"Ma Col":texte` / `"Ma Col"=valeur` / `"Ma Col":null` : nom de colonne quoté.
pub fn parse_filter(raw: &str, columns: &[String]) -> Option<FilterExpr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some((col_name, op, val)) = split_quoted_col_filter(trimmed) {
        return Some(build_col_filter(col_name, op, val));
    }

    if let Some((col_part, op, val_part)) = split_first_op(trimmed) {
        let matches_existing = !col_part.is_empty() && !resolve_columns(columns, col_part).is_empty();
        let looks_like_url = op == ':' && val_part.starts_with("//");
        let looks_like_col = !col_part.is_empty()
            && !looks_like_url
            && !col_part.chars().any(char::is_whitespace)
            && !col_part.starts_with(|c: char| c.is_ascii_digit());
        if matches_existing || looks_like_col {
            return Some(build_col_filter(col_part.to_string(), op, val_part));
        }
    }

    Some(FilterExpr::AnyContains { needle_lower: trimmed.to_lowercase() })
}

fn build_col_filter(col_name: String, op: char, val: &str) -> FilterExpr {
    match op {
        '=' => FilterExpr::ColEquals { col_name, value: val.to_string() },
        ':' if val.eq_ignore_ascii_case("null") => FilterExpr::ColIsNull { col_name },
        _ => FilterExpr::ColContains { col_name, needle_lower: val.to_lowercase() },
    }
}

fn split_quoted_col_filter(s: &str) -> Option<(String, char, &str)> {
    let rest = s.strip_prefix('"')?;
    let mut name = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '"' {
            if let Some(&(_, '"')) = chars.peek() {
                name.push('"');
                chars.next();
                continue;
            }
            let after = &rest[idx + 1..];
            let mut after_chars = after.chars();
            let op = after_chars.next()?;
            if op == ':' || op == '=' {
                return Some((name, op, after_chars.as_str()));
            }
            return None;
        }
        name.push(ch);
    }
    None
}

fn split_first_op(s: &str) -> Option<(&str, char, &str)> {
    let (idx, op) = s.char_indices().find(|&(_, ch)| ch == ':' || ch == '=')?;
    Some((&s[..idx], op, &s[idx + op.len_utf8()..]))
}

/// Retrouve les indices de colonnes correspondant à `col_name` (exact d'abord, sinon insensible à la casse).
fn resolve_columns(columns: &[String], col_name: &str) -> Vec<usize> {
    let exact: Vec<usize> = columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.as_str() == col_name)
        .map(|(i, _)| i)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let target = col_name.to_lowercase();
    columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.to_lowercase() == target)
        .map(|(i, _)| i)
        .collect()
}

fn row_matches_filter(row: &[Option<String>], expr: &FilterExpr, col_indices: &[usize]) -> bool {
    match expr {
        FilterExpr::AnyContains { needle_lower } => row
            .iter()
            .any(|cell| cell.as_deref().is_some_and(|v| v.to_lowercase().contains(needle_lower))),
        FilterExpr::ColContains { needle_lower, .. } => col_indices.iter().any(|&c| {
            row.get(c)
                .and_then(|v| v.as_deref())
                .is_some_and(|v| v.to_lowercase().contains(needle_lower))
        }),
        FilterExpr::ColEquals { value, .. } => col_indices
            .iter()
            .any(|&c| row.get(c).and_then(|v| v.as_deref()) == Some(value.as_str())),
        FilterExpr::ColIsNull { .. } => col_indices
            .iter()
            .any(|&c| row.get(c).is_none_or(|v| v.is_none())),
    }
}

// ---------- Utilitaires UI ----------

fn new_single_line_textarea(val: &str) -> TextArea<'static> {
    let mut ta = TextArea::new(vec![val.to_string()]);
    ta.move_cursor(CursorMove::End);
    ta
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

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn sample(cols: &[&str], rows: Vec<Vec<Option<&str>>>) -> QueryResult {
        QueryResult {
            columns: cols.iter().map(|s| (*s).to_string()).collect(),
            rows: rows
                .into_iter()
                .map(|r| r.into_iter().map(|v| v.map(str::to_string)).collect())
                .collect(),
            message: String::new(),
            truncated: false,
        }
    }

    fn col_values<'a>(gv: &'a GridView, res: &'a QueryResult, col: usize) -> Vec<Option<&'a str>> {
        gv.visible_rows(res).map(|r| r[col].as_deref()).collect()
    }

    #[test]
    fn sort_numeric_integers_and_nulls_last() {
        let res = sample(
            &["id", "nom"],
            vec![
                vec![Some("10"), Some("dix")],
                vec![None, Some("vide1")],
                vec![Some("2"), Some("deux")],
                vec![Some("-5"), Some("moins cinq")],
                vec![None, Some("vide2")],
                vec![Some("100"), Some("cent")],
            ],
        );
        let mut gv = GridView::default();
        let mut st = TableState::default();

        assert_eq!(detect_column_sort_kind(&res, 0), ColumnSortKind::Integer);

        // 1er appui sur `o` : croissant, NULL en dernier.
        let msg = gv.toggle_sort(0, &res, &mut st);
        assert!(msg.contains("croissant"));
        assert!(msg.contains("numérique"));
        assert_eq!(gv.header_label(&res, 0), "id ▲");
        assert_eq!(gv.header_label(&res, 1), "nom");
        assert_eq!(
            col_values(&gv, &res, 0),
            vec![Some("-5"), Some("2"), Some("10"), Some("100"), None, None]
        );
        // Ordre stable entre les deux NULL.
        assert_eq!(
            col_values(&gv, &res, 1),
            vec![
                Some("moins cinq"),
                Some("deux"),
                Some("dix"),
                Some("cent"),
                Some("vide1"),
                Some("vide2"),
            ]
        );
        // Correspondance visible -> origine.
        assert_eq!(gv.original_row(&res, Some(0)), Some(3)); // -5
        assert_eq!(gv.original_row(&res, Some(1)), Some(2)); // 2
        assert_eq!(gv.original_row(&res, Some(4)), Some(1)); // vide1
        assert_eq!(gv.original_row(&res, Some(5)), Some(4)); // vide2

        // 2e appui sur `o` : décroissant, NULL toujours en dernier.
        let msg = gv.toggle_sort(0, &res, &mut st);
        assert!(msg.contains("décroissant"));
        assert_eq!(gv.header_label(&res, 0), "id ▼");
        assert_eq!(
            col_values(&gv, &res, 0),
            vec![Some("100"), Some("10"), Some("2"), Some("-5"), None, None]
        );
        assert_eq!(gv.original_row(&res, Some(0)), Some(5)); // 100
        assert_eq!(gv.original_row(&res, Some(4)), Some(1)); // vide1

        // 3e appui sur `o` : retour à l'ordre d'origine.
        let msg = gv.toggle_sort(0, &res, &mut st);
        assert!(msg.contains("origine"));
        assert_eq!(gv.sort(), None);
        assert_eq!(gv.header_label(&res, 0), "id");
        assert_eq!(
            col_values(&gv, &res, 0),
            vec![Some("10"), None, Some("2"), Some("-5"), None, Some("100")]
        );
    }

    #[test]
    fn sort_numeric_floats_and_large_integers() {
        let floats = sample(
            &["prix"],
            vec![
                vec![Some("12.50")],
                vec![Some("2.5")],
                vec![Some("-0.25")],
                vec![None],
                vec![Some("100")],
            ],
        );
        assert_eq!(detect_column_sort_kind(&floats, 0), ColumnSortKind::Float);
        let mut gv = GridView::default();
        let mut st = TableState::default();
        gv.toggle_sort(0, &floats, &mut st);
        assert_eq!(
            col_values(&gv, &floats, 0),
            vec![Some("-0.25"), Some("2.5"), Some("12.50"), Some("100"), None]
        );

        // Grands entiers au-delà de la précision f64 (2^53).
        let big = sample(
            &["big"],
            vec![vec![Some("9007199254740993")], vec![Some("9007199254740992")]],
        );
        assert_eq!(detect_column_sort_kind(&big, 0), ColumnSortKind::Integer);
        gv.reset();
        gv.toggle_sort(0, &big, &mut st);
        assert_eq!(
            col_values(&gv, &big, 0),
            vec![Some("9007199254740992"), Some("9007199254740993")]
        );
    }

    #[test]
    fn sort_text_case_insensitive_and_non_numeric_mix() {
        // Colonne mixte nombres + texte -> tri texte ("10" < "2" < "bob" < "Charlie").
        let res = sample(
            &["code"],
            vec![
                vec![Some("2")],
                vec![Some("Charlie")],
                vec![None],
                vec![Some("10")],
                vec![Some("bob")],
                vec![Some("nan")],
            ],
        );
        assert_eq!(detect_column_sort_kind(&res, 0), ColumnSortKind::Text);
        let mut gv = GridView::default();
        let mut st = TableState::default();
        gv.toggle_sort(0, &res, &mut st);
        assert_eq!(
            col_values(&gv, &res, 0),
            vec![Some("10"), Some("2"), Some("bob"), Some("Charlie"), Some("nan"), None]
        );
        gv.toggle_sort(0, &res, &mut st);
        assert_eq!(
            col_values(&gv, &res, 0),
            vec![Some("nan"), Some("Charlie"), Some("bob"), Some("2"), Some("10"), None]
        );
    }

    #[test]
    fn sort_switching_column_starts_ascending() {
        let res = sample(
            &["a", "b"],
            vec![vec![Some("2"), Some("z")], vec![Some("1"), Some("a")]],
        );
        let mut gv = GridView::default();
        let mut st = TableState::default();
        gv.toggle_sort(0, &res, &mut st);
        gv.toggle_sort(0, &res, &mut st); // col 0 desc
        assert_eq!(gv.sort(), Some(SortSpec { col: 0, dir: SortDirection::Desc }));
        // Passer à la colonne 1 démarre en croissant.
        gv.toggle_sort(1, &res, &mut st);
        assert_eq!(gv.sort(), Some(SortSpec { col: 1, dir: SortDirection::Asc }));
        assert_eq!(col_values(&gv, &res, 1), vec![Some("a"), Some("z")]);
    }

    #[test]
    fn filter_all_syntaxes() {
        let res = sample(
            &["id", "nom", "ville", "email", "created_at"],
            vec![
                vec![Some("1"), Some("Alice"), Some("Paris"), Some("alice@ex.fr"), Some("2026-01-01 12:30")],
                vec![Some("2"), Some("Bob"), Some("Paris 15e"), None, Some("2026-01-02 09:00")],
                vec![Some("3"), Some("Élodie"), Some("Lyon"), Some("elodie@ex.fr"), Some("2026-01-03 12:30")],
                vec![Some("4"), Some("Alain"), Some("Marseille"), None, Some("2026-01-04 18:45")],
            ],
        );
        let mut gv = GridView::default();
        let mut st = TableState::default();

        // 1. Sous-chaîne insensible à la casse sur toutes les colonnes.
        let msg = gv.set_filter("PAR", &res, &mut st);
        assert_eq!(msg, "Filtre « PAR » : 2/4 lignes");
        assert_eq!(col_values(&gv, &res, 0), vec![Some("1"), Some("2")]);
        assert!(gv.format_counts(&res, 0, false).contains("2/4 lignes"));

        // 2. `col:texte` sur une seule colonne (insensible à la casse sur colonne et valeur).
        gv.set_filter("NOM:al", &res, &mut st);
        assert_eq!(col_values(&gv, &res, 1), vec![Some("Alice"), Some("Alain")]);
        assert_eq!(gv.original_row(&res, Some(0)), Some(0));
        assert_eq!(gv.original_row(&res, Some(1)), Some(3));

        // 3. `col=valeur` égalité exacte (sensible à la casse, ne matche pas "Paris 15e").
        gv.set_filter("ville=Paris", &res, &mut st);
        assert_eq!(col_values(&gv, &res, 0), vec![Some("1")]);
        gv.set_filter("ville=paris", &res, &mut st);
        assert_eq!(gv.visible_len(&res), 0);

        // 4. `col:null` (insensible à la casse sur "null").
        gv.set_filter("email:NULL", &res, &mut st);
        assert_eq!(col_values(&gv, &res, 0), vec![Some("2"), Some("4")]);
        assert_eq!(gv.original_row(&res, Some(0)), Some(1));
        assert_eq!(gv.original_row(&res, Some(1)), Some(3));

        // 5. Heure contenant `:` (ne correspond à aucune colonne -> recherche texte globale).
        gv.set_filter("12:30", &res, &mut st);
        assert_eq!(col_values(&gv, &res, 0), vec![Some("1"), Some("3")]);

        // 6. Colonne inexistante -> 0 résultat et avertissement explicite.
        let msg = gv.set_filter("inexistante:abc", &res, &mut st);
        assert_eq!(gv.visible_len(&res), 0);
        assert!(msg.contains("introuvable"));

        // 7. Effacement du filtre (`F`).
        let msg = gv.clear_filter(&res, &mut st);
        assert!(msg.contains("Filtre effacé"));
        assert_eq!(gv.visible_len(&res), 4);
    }

    #[test]
    fn filter_quoted_column_and_url() {
        let res = sample(
            &["Mon Nom", "site"],
            vec![
                vec![Some("Jean Dupont"), Some("https://pg.org")],
                vec![Some("Marie Curie"), Some("http://example.com")],
            ],
        );
        let mut gv = GridView::default();
        let mut st = TableState::default();

        gv.set_filter("\"Mon Nom\":dupont", &res, &mut st);
        assert_eq!(col_values(&gv, &res, 0), vec![Some("Jean Dupont")]);

        gv.set_filter("\"Mon Nom\"=Marie Curie", &res, &mut st);
        assert_eq!(col_values(&gv, &res, 0), vec![Some("Marie Curie")]);

        // URL sans nom de colonne -> recherche globale.
        gv.set_filter("https://pg.org", &res, &mut st);
        assert_eq!(col_values(&gv, &res, 0), vec![Some("Jean Dupont")]);
    }

    #[test]
    fn combined_filter_sort_and_original_index_mapping() {
        let mut res = sample(
            &["id", "cat", "prix"],
            vec![
                vec![Some("1"), Some("A"), Some("30")],
                vec![Some("2"), Some("B"), Some("10")],
                vec![Some("3"), Some("A"), Some("5")],
                vec![Some("4"), Some("A"), None],
                vec![Some("5"), Some("A"), Some("20")],
            ],
        );
        let mut gv = GridView::default();
        let mut st = TableState::default();

        gv.set_filter("cat=A", &res, &mut st);
        gv.toggle_sort(2, &res, &mut st); // prix croissant

        // Visibles : id 3 (5), id 5 (20), id 1 (30), id 4 (NULL)
        assert_eq!(
            col_values(&gv, &res, 0),
            vec![Some("3"), Some("5"), Some("1"), Some("4")]
        );
        assert_eq!(gv.original_row(&res, Some(0)), Some(2));
        assert_eq!(gv.original_row(&res, Some(1)), Some(4));
        assert_eq!(gv.original_row(&res, Some(2)), Some(0));
        assert_eq!(gv.original_row(&res, Some(3)), Some(3));

        // L'export matérialise les lignes visibles dans cet ordre exact.
        let exported = gv.visible_result(&res);
        assert_eq!(exported.rows.len(), 4);
        assert_eq!(exported.rows[0][0].as_deref(), Some("3"));
        assert_eq!(exported.rows[3][0].as_deref(), Some("4"));
        let export_msg = gv.annotate_export_status("4 lignes exportées vers ~/a.csv".into(), &res);
        assert_eq!(
            export_msg,
            "4/5 lignes visibles exportées (filtrées et triées) vers ~/a.csv"
        );

        // Mise à jour d'une cellule : changer le prix de id=3 (orig 2) de 5 à 50 -> passe après 30.
        st.select(Some(0));
        res.rows[2][2] = Some("50".into());
        gv.rebuild_keeping_row(&res, Some(2), &mut st);
        assert_eq!(
            col_values(&gv, &res, 0),
            vec![Some("5"), Some("1"), Some("3"), Some("4")]
        );
        // La sélection suit la ligne modifiée (maintenant à l'indice visible 2).
        assert_eq!(st.selected(), Some(2));
        assert_eq!(gv.original_row(&res, st.selected()), Some(2));

        // Suppression de la ligne visible 1 (id=1, orig 0).
        let orig_del = gv.original_row(&res, Some(1)).unwrap();
        assert_eq!(orig_del, 0);
        res.rows.remove(orig_del);
        gv.rebuild_after_delete(&res, Some(1), &mut st);
        assert_eq!(col_values(&gv, &res, 0), vec![Some("5"), Some("3"), Some("4")]);
        assert_eq!(st.selected(), Some(1));

        // Insertion d'une ligne qui passe le filtre (prix 1) -> devient 1re visible et sélectionnée.
        res.rows.push(vec![Some("6".into()), Some("A".into()), Some("1".into())]);
        let visible = gv.rebuild_after_insert(&res, res.rows.len() - 1, &mut st);
        assert!(visible);
        assert_eq!(st.selected(), Some(0));
        assert_eq!(col_values(&gv, &res, 0), vec![Some("6"), Some("5"), Some("3"), Some("4")]);

        // Insertion d'une ligne masquée par le filtre (cat=B) -> renvoie false.
        res.rows.push(vec![Some("7".into()), Some("B".into()), Some("2".into())]);
        let visible = gv.rebuild_after_insert(&res, res.rows.len() - 1, &mut st);
        assert!(!visible);
        assert_eq!(gv.visible_len(&res), 4);
    }

    #[test]
    fn filter_modal_live_typing_cancel_and_validate() {
        let res = sample(
            &["id", "nom"],
            vec![
                vec![Some("1"), Some("Alice")],
                vec![Some("2"), Some("Bob")],
                vec![Some("3"), Some("Aline")],
            ],
        );
        let mut gv = GridView::default();
        let mut st = TableState::default();
        st.select(Some(0));

        gv.start_filter_prompt(&res);
        assert!(gv.is_modal());

        // Frappe en direct : "al" filtre immédiatement.
        gv.handle_modal_key(key(KeyCode::Char('a')), &res, &mut st);
        gv.handle_modal_key(key(KeyCode::Char('l')), &res, &mut st);
        assert_eq!(gv.visible_len(&res), 2);

        // Rendu de l'overlay sans panique.
        let mut term = Terminal::new(TestBackend::new(90, 12)).unwrap();
        term.draw(|f| gv.draw_overlay(f, f.area(), &res)).unwrap();

        // Validation par Entrée.
        let msg = gv.handle_modal_key(key(KeyCode::Enter), &res, &mut st).unwrap();
        assert!(!gv.is_modal());
        assert_eq!(msg, "Filtre « al » : 2/3 lignes");
        assert_eq!(gv.visible_len(&res), 2);

        // Réouverture, modification puis Échap -> restaure le filtre précédent ("al").
        gv.start_filter_prompt(&res);
        gv.handle_modal_key(ctrl('u'), &res, &mut st);
        assert_eq!(gv.visible_len(&res), 3);
        gv.handle_modal_key(key(KeyCode::Char('b')), &res, &mut st);
        assert_eq!(gv.visible_len(&res), 1);
        let msg = gv.handle_modal_key(key(KeyCode::Esc), &res, &mut st).unwrap();
        assert!(!gv.is_modal());
        assert_eq!(msg, "Filtre annulé.");
        assert_eq!(gv.visible_len(&res), 2);
        assert_eq!(gv.filter_text(), "al");
    }

    #[test]
    fn ui_renders_sort_indicator_and_filtered_title_and_exports_visible() {
        use crate::app::{App, Focus};
        use crate::config::Config;

        let mut app = App::new(Config::default()).unwrap();
        let res = sample(
            &["id", "nom", "prix"],
            vec![
                vec![Some("1"), Some("Pomme"), Some("30")],
                vec![Some("2"), Some("Poire"), Some("10")],
                vec![Some("3"), Some("Banane"), Some("20")],
                vec![Some("4"), Some("Pêche"), None],
            ],
        );
        app.tabs.active_mut().set_result(res);
        app.focus = Focus::Results;

        // Aller sur la colonne "prix" (index 2) et trier croissant (`o`).
        app.on_key(key(KeyCode::Right));
        app.on_key(key(KeyCode::Right));
        app.on_key(key(KeyCode::Char('o')));
        assert!(app.status.contains("Tri croissant (numérique)"));

        // Ouvrir le filtre (`f`), saisir "nom:p" (Pomme, Poire, Pêche -> 3/4 lignes), valider.
        app.on_key(key(KeyCode::Char('f')));
        for ch in "nom:p".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.status, "Filtre « nom:p » : 3/4 lignes");

        // Dessiner l'interface complète et vérifier le titre + l'indicateur ▲.
        let mut term = Terminal::new(TestBackend::new(120, 24)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let rendered: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("3/4 lignes"), "rendu sans '3/4 lignes':\n{rendered}");
        assert!(rendered.contains("prix ▲"), "rendu sans 'prix ▲':\n{rendered}");

        // Navigation sur les 3 lignes visibles : ordre prix croissant -> Poire (10), Pomme (30), Pêche (NULL).
        assert_eq!(app.tabs.active().selected_original_row(), Some(1)); // Poire
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.tabs.active().selected_original_row(), Some(0)); // Pomme
        app.on_key(key(KeyCode::End));
        assert_eq!(app.tabs.active().selected_original_row(), Some(3)); // Pêche

        // Export (`x`) vers un fichier temporaire : seules les 3 lignes visibles dans l'ordre trié.
        let tmp = std::env::temp_dir().join(format!(
            "pgadmin4-tui-gridview-test-{}.csv",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        app.on_key(key(KeyCode::Char('x')));
        assert!(
            app.status.contains("3/4 lignes visibles (filtrées et triées)"),
            "status={}",
            app.status
        );
        app.on_key(ctrl('u'));
        for ch in tmp.to_string_lossy().chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        assert!(
            app.status.contains("3/4 lignes visibles exportées (filtrées et triées)"),
            "status={}",
            app.status
        );
        let csv = std::fs::read_to_string(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines, vec!["id,nom,prix", "2,Poire,10", "1,Pomme,30", "4,Pêche,"]);

        // Effacer le filtre (`F`).
        app.on_key(key(KeyCode::Char('F')));
        assert!(app.status.contains("Filtre effacé"));
        assert_eq!(app.tabs.active().visible_row_count(), 4);
    }

    #[test]
    fn edit_and_delete_requests_target_original_row_when_filtered_and_sorted() {
        use crate::edit::ModalAction;
        use crate::tabs::QueryTab;

        let mut tab = QueryTab::new(1, 1, Some((0, "demo".into())));
        let res = sample(
            &["id", "nom", "prix"],
            vec![
                vec![Some("10"), Some("Zèbre"), Some("50")],
                vec![Some("20"), Some("Aigle"), Some("100")],
                vec![Some("30"), Some("Chat"), Some("15")],
            ],
        );
        tab.set_result(res);
        tab.edit.set_table_source(
            0,
            "demo".into(),
            "s".into(),
            "t".into(),
            vec!["id".into()],
            &tab.result.columns,
        );

        // Filtre "prix" contenant "0" (id=10 prix=50, id=20 prix=100), puis tri prix décroissant -> id=20 en visible 0.
        tab.grid_view.set_filter("prix:0", &tab.result, &mut tab.result_state);
        tab.grid_view.toggle_sort(2, &tab.result, &mut tab.result_state);
        tab.grid_view.toggle_sort(2, &tab.result, &mut tab.result_state); // desc
        assert_eq!(tab.result_state.selected(), Some(0));
        assert_eq!(tab.selected_original_row(), Some(1)); // id=20 (Aigle)

        // Édition de la colonne "nom" (col 1) sur la ligne visible 0 -> vise la ligne d'origine 1 (id=20).
        tab.edit.selected_col = 1;
        tab.edit
            .start_edit(tab.selected_original_row(), &tab.result, false)
            .unwrap();
        tab.edit.handle_modal_key(key(KeyCode::Char('!')));
        match tab.edit.handle_modal_key(key(KeyCode::Enter)) {
            ModalAction::SubmitUpdate(req) => {
                assert_eq!(req.row_idx, 1);
                assert_eq!(req.params, vec![Some("Aigle!".into()), Some("20".into())]);
            }
            _ => panic!("SubmitUpdate attendu"),
        }

        // Suppression sur la ligne visible 1 -> vise la ligne d'origine 0 (id=10).
        tab.result_state.select(Some(1));
        assert_eq!(tab.selected_original_row(), Some(0));
        let prompt = tab
            .edit
            .start_delete(tab.selected_original_row(), &tab.result, false)
            .unwrap();
        assert!(prompt.contains("id = 10"), "prompt={prompt}");
        match tab.edit.handle_modal_key(key(KeyCode::Char('o'))) {
            ModalAction::SubmitDelete(req) => {
                assert_eq!(req.row_idx, 0);
                assert_eq!(req.params, vec![Some("10".into())]);
            }
            _ => panic!("SubmitDelete attendu"),
        }
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn integration_postgres_sort_filter_edit_delete_insert_export() {
        use std::time::Duration;
        use crate::app::{App, Focus};
        use crate::config::{Config, Server};
        use crate::db::Db;
        use crate::tls::SslMode;

        let server = Server { group: None,
            name: "test".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "demo".into(),
            sslmode: SslMode::Disable,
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

        let rt = tokio::runtime::Runtime::new().unwrap();
        let setup_srv = server.clone();
        rt.block_on(async move {
            let db = Db::connect(&setup_srv, "demo").await.unwrap();
            db.run(
                "DROP SCHEMA IF EXISTS gridview_test CASCADE;
                 CREATE SCHEMA gridview_test;
                 CREATE TABLE gridview_test.produits (
                     id integer PRIMARY KEY,
                     nom text NOT NULL,
                     prix integer,
                     categorie text
                 );
                 INSERT INTO gridview_test.produits (id, nom, prix, categorie) VALUES
                     (1, 'Stylo', 10, 'bureau'),
                     (2, 'Cahier', 2, 'bureau'),
                     (3, 'Lampe', NULL, 'maison'),
                     (4, 'Classeur', 100, 'bureau'),
                     (5, 'Bureau', 250, 'maison');",
            )
            .await
            .unwrap();
        });

        let mut app = App::new(Config { servers: vec![server.clone()] }).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

        let wait_idle = |app: &mut App| {
            for _ in 0..150 {
                app.tick();
                if app.busy.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("tâche de fond bloquée : {}", app.status);
        };

        let select_label = |app: &mut App, label: &str| {
            let idx = app.nodes.iter().position(|n| n.label == label).expect(label);
            app.selected = idx;
        };

        // Déplier test -> demo -> gridview_test -> Tables -> produits
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_label(&mut app, "demo");
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_label(&mut app, "gridview_test");
        app.on_key(key(KeyCode::Right));
        select_label(&mut app, "Tables");
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_label(&mut app, "produits");
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);

        assert!(app.edit().is_editable());
        assert_eq!(app.result().rows.len(), 5);
        app.focus = Focus::Results;

        // 1) Tri numérique sur `prix` (col 2) : 2, 10, 100, 250, NULL.
        app.on_key(key(KeyCode::Right)); // nom
        app.on_key(key(KeyCode::Right)); // prix
        app.on_key(key(KeyCode::Char('o')));
        assert!(app.status.contains("numérique"));
        let prices: Vec<Option<&str>> = app
            .active_tab()
            .grid_view
            .visible_rows(app.result())
            .map(|r| r[2].as_deref())
            .collect();
        assert_eq!(prices, vec![Some("2"), Some("10"), Some("100"), Some("250"), None]);

        // 2) Filtre `categorie=bureau` (3/5 lignes : Cahier 2, Stylo 10, Classeur 100).
        app.on_key(key(KeyCode::Char('f')));
        for ch in "categorie=bureau".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.status, "Filtre « categorie=bureau » : 3/5 lignes");
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // 3) Éditer la 1re ligne visible (Cahier, id=2, prix=2) -> changer prix à 500.
        app.on_key(key(KeyCode::Char('e')));
        app.on_key(key(KeyCode::Backspace));
        for ch in "500".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        assert_eq!(app.status, "Cellule mise à jour.");
        // Après mise à jour, Cahier (500) passe en 3e position visible (après 10 et 100) et reste sélectionné.
        assert_eq!(app.result_state().selected(), Some(2));

        // 4) Supprimer la ligne visible 0 (Stylo, id=1) avec D -> o.
        app.on_key(key(KeyCode::Home));
        app.on_key(key(KeyCode::Char('D')));
        assert!(app.status.contains("id = 1"), "status={}", app.status);
        app.on_key(key(KeyCode::Char('o')));
        wait_idle(&mut app);
        assert!(app.status.contains("Ligne supprimée"));
        assert_eq!(app.active_tab().visible_row_count(), 2);

        // 5) Insérer une nouvelle ligne (id=6, Gomme, prix=5, categorie=bureau) -> devient 1re visible.
        app.on_key(key(KeyCode::Char('a')));
        wait_idle(&mut app);
        for ch in "6".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Tab));
        for ch in "Gomme".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Tab));
        for ch in "5".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Tab));
        for ch in "bureau".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        assert_eq!(app.status, "Ligne insérée.");
        assert_eq!(app.active_tab().visible_row_count(), 3);
        assert_eq!(app.result_state().selected(), Some(0)); // prix=5 en premier !

        // 6) Export CSV des lignes visibles (Gomme 5, Classeur 100, Cahier 500).
        let tmp = std::env::temp_dir().join(format!(
            "pgadmin4-tui-pg-gridview-{}.csv",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        app.on_key(key(KeyCode::Char('x')));
        app.on_key(ctrl('u'));
        for ch in tmp.to_string_lossy().chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        assert!(app.status.contains("3/5 lignes visibles exportées (filtrées et triées)"));
        let csv = std::fs::read_to_string(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(
            lines,
            vec![
                "id,nom,prix,categorie",
                "6,Gomme,5,bureau",
                "4,Classeur,100,bureau",
                "2,Cahier,500,bureau",
            ]
        );

        // 7) Vérifier `prix:null` trouve Lampe (id=3), puis nettoyage du schéma de test.
        app.on_key(key(KeyCode::Char('f')));
        app.on_key(ctrl('u'));
        for ch in "prix:null".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.status, "Filtre « prix:null » : 1/5 lignes");

        rt.block_on(async move {
            let db = Db::connect(&server, "demo").await.unwrap();
            let check = db
                .run("SELECT id, nom, prix FROM gridview_test.produits ORDER BY id")
                .await
                .unwrap();
            // id=1 supprimé, id=2 prix=500, id=6 inséré.
            let ids: Vec<&str> = check.rows.iter().map(|r| r[0].as_deref().unwrap()).collect();
            assert_eq!(ids, vec!["2", "3", "4", "5", "6"]);
            assert_eq!(check.rows[0][2].as_deref(), Some("500"));
            db.run("DROP SCHEMA IF EXISTS gridview_test CASCADE").await.unwrap();
        });
    }
}
