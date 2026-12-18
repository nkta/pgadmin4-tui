//! Édition des données directement dans la grille de résultats (comme pgAdmin4).
//!
//! - Curseur de cellule et défilement horizontal cohérent.
//! - Édition d'une cellule (`e`) avec gestion explicite de `NULL` (`Ctrl+N`).
//! - Suppression d'une ligne (`D`) avec confirmation (`o`/`n`).
//! - Requêtes `UPDATE` / `DELETE` paramétrées (jamais de concaténation de valeurs)
//!   avec identifiants quotés via `quote_ident`.

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};

use crate::db::{Db, QueryResult};
use crate::insert::{ColumnInfo, InsertForm, InsertRequest};
use crate::templates::quote_ident;

/// Requête paramétrée pour récupérer les colonnes de la clé primaire (dans l'ordre de la clé).
const PK_QUERY: &str = "\
SELECT a.attname::text
FROM pg_catalog.pg_constraint c
JOIN LATERAL unnest(c.conkey) WITH ORDINALITY AS k(attnum, ord) ON true
JOIN pg_catalog.pg_attribute a
  ON a.attrelid = c.conrelid AND a.attnum = k.attnum
WHERE c.conrelid = $1::regclass
  AND c.contype = 'p'
ORDER BY k.ord";

/// Table modifiable correspondant au résultat affiché (aperçu d'une table avec clé primaire).
#[derive(Debug, Clone)]
pub struct EditTarget {
    pub server: usize,
    pub db: String,
    pub schema: String,
    pub table: String,
    pub pk_cols: Vec<String>,
    pub pk_indices: Vec<usize>,
}

/// Origine du résultat affiché dans la grille, pour produire des messages clairs.
#[derive(Debug, Default, Clone)]
enum ResultSource {
    #[default]
    NotEditable,
    TableNoPk {
        schema: String,
        table: String,
    },
    Editable(EditTarget),
}

/// Requête de mise à jour prête à être exécutée en tâche de fond.
#[derive(Debug, Clone)]
pub struct UpdateRequest {
    pub server: usize,
    pub db: String,
    pub schema: String,
    pub table: String,
    pub col_name: String,
    pub pk_cols: Vec<String>,
    pub all_cols: Vec<String>,
    pub row_idx: usize,
    pub params: Vec<Option<String>>,
}

/// Requête de suppression prête à être exécutée en tâche de fond.
#[derive(Debug, Clone)]
pub struct DeleteRequest {
    pub server: usize,
    pub db: String,
    pub schema: String,
    pub table: String,
    pub pk_cols: Vec<String>,
    pub row_idx: usize,
    pub params: Vec<Option<String>>,
}

/// Action renvoyée après traitement d'une touche dans une fenêtre modale d'édition.
pub enum ModalAction {
    /// Touche consommée, la fenêtre reste ouverte.
    Consumed,
    /// Fenêtre fermée sans écriture en base, avec message pour la barre d'état.
    Cancel(String),
    /// Lancer un `UPDATE` en tâche de fond.
    SubmitUpdate(UpdateRequest),
    /// Lancer un `DELETE` en tâche de fond.
    SubmitDelete(DeleteRequest),
    /// Lancer un `INSERT` en tâche de fond.
    SubmitInsert(InsertRequest),
}

struct CellEditor {
    row_idx: usize,
    col_name: String,
    original: Option<String>,
    is_null: bool,
    input: TextArea<'static>,
    all_cols: Vec<String>,
    pk_values: Vec<Option<String>>,
}

struct DeleteConfirm {
    row_idx: usize,
    pk_summary: String,
    pk_values: Vec<Option<String>>,
}

#[derive(Default)]
enum EditMode {
    #[default]
    Idle,
    Editing(Box<CellEditor>),
    ConfirmDelete(DeleteConfirm),
    Inserting(Box<InsertForm>),
}

/// État du curseur de cellule et de l'édition dans la grille de résultats.
#[derive(Default)]
pub struct GridEdit {
    pub selected_col: usize,
    source: ResultSource,
    mode: EditMode,
}

impl GridEdit {
    /// Réinitialise le curseur de colonne et ferme toute fenêtre modale.
    pub fn reset_cursor(&mut self) {
        self.selected_col = 0;
        self.mode = EditMode::Idle;
    }

    /// Marque le résultat courant comme non modifiable.
    pub fn clear_source(&mut self) {
        self.source = ResultSource::NotEditable;
        self.mode = EditMode::Idle;
    }

    /// Indice du serveur associé à la table éditable courante, s'il y en a une.
    pub fn source_server(&self) -> Option<usize> {
        match &self.source {
            ResultSource::Editable(target) => Some(target.server),
            _ => None,
        }
    }

    /// Remappe l'indice de serveur de la source éditable après suppression de `removed_idx`.
    pub fn remap_server_removed(&mut self, removed_idx: usize) {
        match &mut self.source {
            ResultSource::Editable(target) if target.server == removed_idx => {
                self.clear_source();
            }
            ResultSource::Editable(target) if target.server > removed_idx => {
                target.server -= 1;
            }
            _ => {}
        }
    }

    /// Enregistre la source d'un aperçu de table (avec ou sans clé primaire).
    pub fn set_table_source(
        &mut self,
        server: usize,
        db: String,
        schema: String,
        table: String,
        pk_cols: Vec<String>,
        result_cols: &[String],
    ) {
        self.mode = EditMode::Idle;
        if pk_cols.is_empty() {
            self.source = ResultSource::TableNoPk { schema, table };
            return;
        }
        match resolve_pk_indices(&pk_cols, result_cols) {
            Some(pk_indices) => {
                self.source = ResultSource::Editable(EditTarget {
                    server,
                    db,
                    schema,
                    table,
                    pk_cols,
                    pk_indices,
                });
            }
            None => {
                self.source = ResultSource::TableNoPk { schema, table };
            }
        }
    }

    /// Vrai si le résultat courant provient d'un aperçu de table avec clé primaire.
    pub fn is_editable(&self) -> bool {
        matches!(self.source, ResultSource::Editable(_))
    }

    /// Vrai si une saisie ou une confirmation d'édition est ouverte.
    pub fn is_modal(&self) -> bool {
        !matches!(self.mode, EditMode::Idle)
    }

    /// Déplace le curseur d'une colonne vers la gauche en ajustant le défilement si besoin.
    pub fn move_left(&mut self, col_offset: &mut usize) {
        self.selected_col = self.selected_col.saturating_sub(1);
        if self.selected_col < *col_offset {
            *col_offset = self.selected_col;
        }
    }

    /// Déplace le curseur d'une colonne vers la droite (le défilement suit à l'affichage).
    pub fn move_right(&mut self, col_count: usize) {
        if self.selected_col + 1 < col_count {
            self.selected_col += 1;
        }
    }

    /// Maintient le curseur de colonne dans les bornes du résultat courant.
    pub fn clamp_col(&mut self, col_count: usize) {
        if col_count == 0 {
            self.selected_col = 0;
        } else if self.selected_col >= col_count {
            self.selected_col = col_count - 1;
        }
    }

    /// Vérifie que la grille est modifiable et renvoie la cible courante, sinon un message clair.
    fn editable_target(&self, in_dashboard: bool) -> std::result::Result<&EditTarget, String> {
        self.editable_target_for("Édition", in_dashboard)
    }

    fn editable_target_for(
        &self,
        action: &str,
        in_dashboard: bool,
    ) -> std::result::Result<&EditTarget, String> {
        if in_dashboard {
            return Err(format!("{action} impossible dans le tableau de bord."));
        }
        match &self.source {
            ResultSource::Editable(t) => Ok(t),
            ResultSource::TableNoPk { schema, table } => Err(format!(
                "{action} impossible : la table « {schema}.{table} » n'a pas de clé primaire."
            )),
            ResultSource::NotEditable => Err(format!(
                "{action} impossible : seul l'aperçu d'une table (Entrée dans l'arbre) est modifiable."
            )),
        }
    }

    /// Vérifie que l'insertion est autorisée et renvoie la cible courante pour charger ses colonnes.
    pub fn prepare_insert(&self, in_dashboard: bool) -> std::result::Result<EditTarget, String> {
        self.editable_target_for("Insertion", in_dashboard).cloned()
    }

    /// Ouvre le formulaire modal d'insertion avec les colonnes chargées depuis PostgreSQL.
    pub fn open_insert(
        &mut self,
        expected: &(usize, String, String, String),
        columns: Vec<ColumnInfo>,
        all_cols: &[String],
    ) -> std::result::Result<String, String> {
        let ResultSource::Editable(target) = &self.source else {
            return Err("Cible d'insertion perdue.".into());
        };
        if (target.server, &target.db, &target.schema, &target.table)
            != (expected.0, &expected.1, &expected.2, &expected.3)
        {
            return Err("La table affichée a changé avant l'ouverture du formulaire.".into());
        }
        let table = format!("{}.{}", target.schema, target.table);
        let form = InsertForm::new(columns, all_cols.to_vec());
        self.mode = EditMode::Inserting(Box::new(form));
        Ok(format!(
            "Insertion dans « {table} » · ↑/↓/Tab : champ · Ctrl+N : NULL · Entrée/Ctrl+S : insérer · Échap : annuler"
        ))
    }

    /// Ouvre la zone de saisie sur la cellule courante.
    pub fn start_edit(
        &mut self,
        row_idx: Option<usize>,
        res: &QueryResult,
        in_dashboard: bool,
    ) -> std::result::Result<String, String> {
        let target = self.editable_target(in_dashboard)?.clone();
        let Some(row_idx) = row_idx else {
            return Err("Aucune ligne sélectionnée.".into());
        };
        let Some(row) = res.rows.get(row_idx) else {
            return Err("Aucune ligne sélectionnée.".into());
        };
        let Some(col_name) = res.columns.get(self.selected_col).cloned() else {
            return Err("Aucune colonne sélectionnée.".into());
        };
        let pk_values = extract_pk_values(row, &target.pk_indices).map_err(|e| e.to_string())?;
        let original = row.get(self.selected_col).cloned().flatten();
        let is_null = original.is_none();
        let input = match &original {
            Some(v) => new_textarea(v),
            None => new_textarea(""),
        };
        self.mode = EditMode::Editing(Box::new(CellEditor {
            row_idx,
            col_name: col_name.clone(),
            original,
            is_null,
            input,
            all_cols: res.columns.clone(),
            pk_values,
        }));
        Ok(format!(
            "Édition de « {col_name} » · Entrée : valider · Ctrl+N : NULL · Échap : annuler"
        ))
    }

    /// Mode lot : l'éditeur ouvert part de la valeur en attente plutôt que de la valeur en base.
    pub fn set_editing_value(&mut self, value: Option<String>) {
        if let EditMode::Editing(ed) = &mut self.mode {
            ed.is_null = value.is_none();
            ed.input = new_textarea(value.as_deref().unwrap_or(""));
            ed.original = value;
        }
    }

    /// Ouvre la confirmation de suppression pour la ligne courante.
    pub fn start_delete(
        &mut self,
        row_idx: Option<usize>,
        res: &QueryResult,
        in_dashboard: bool,
    ) -> std::result::Result<String, String> {
        let target = self.editable_target(in_dashboard)?.clone();
        let Some(row_idx) = row_idx else {
            return Err("Aucune ligne sélectionnée.".into());
        };
        let Some(row) = res.rows.get(row_idx) else {
            return Err("Aucune ligne sélectionnée.".into());
        };
        let pk_values = extract_pk_values(row, &target.pk_indices).map_err(|e| e.to_string())?;
        let pk_summary = format_pk_summary(&target.pk_cols, &pk_values);
        let msg = format!("Supprimer la ligne ({pk_summary}) ? (o/n)");
        self.mode = EditMode::ConfirmDelete(DeleteConfirm { row_idx, pk_summary, pk_values });
        Ok(msg)
    }

    /// Traite une touche lorsqu'une fenêtre modale d'édition ou de suppression est active.
    pub fn handle_modal_key(&mut self, key: KeyEvent) -> ModalAction {
        match &mut self.mode {
            EditMode::Idle => ModalAction::Consumed,
            EditMode::Editing(ed) => {
                if key.code == KeyCode::Esc {
                    self.mode = EditMode::Idle;
                    return ModalAction::Cancel("Modification annulée.".into());
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N'))
                {
                    ed.is_null = true;
                    ed.input = new_textarea("");
                    return ModalAction::Consumed;
                }
                if key.code == KeyCode::Enter {
                    let new_val = if ed.is_null { None } else { Some(ed.input.lines().join("\n")) };
                    if new_val == ed.original {
                        self.mode = EditMode::Idle;
                        return ModalAction::Cancel("Aucune modification.".into());
                    }
                    let ResultSource::Editable(target) = &self.source else {
                        self.mode = EditMode::Idle;
                        return ModalAction::Cancel("Cible d'édition perdue.".into());
                    };
                    let mut params = Vec::with_capacity(1 + ed.pk_values.len());
                    params.push(new_val);
                    params.extend(ed.pk_values.iter().cloned());
                    let req = UpdateRequest {
                        server: target.server,
                        db: target.db.clone(),
                        schema: target.schema.clone(),
                        table: target.table.clone(),
                        col_name: ed.col_name.clone(),
                        pk_cols: target.pk_cols.clone(),
                        all_cols: ed.all_cols.clone(),
                        row_idx: ed.row_idx,
                        params,
                    };
                    self.mode = EditMode::Idle;
                    return ModalAction::SubmitUpdate(req);
                }
                if ed.is_null {
                    if matches!(key.code, KeyCode::Char(_))
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT)
                    {
                        ed.is_null = false;
                        ed.input.input(key);
                    } else if matches!(key.code, KeyCode::Backspace | KeyCode::Delete) {
                        // Permet de passer de NULL à une chaîne vide "".
                        ed.is_null = false;
                    }
                } else {
                    ed.input.input(key);
                }
                ModalAction::Consumed
            }
            EditMode::ConfirmDelete(confirm) => match key.code {
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    let ResultSource::Editable(target) = &self.source else {
                        self.mode = EditMode::Idle;
                        return ModalAction::Cancel("Cible d'édition perdue.".into());
                    };
                    let req = DeleteRequest {
                        server: target.server,
                        db: target.db.clone(),
                        schema: target.schema.clone(),
                        table: target.table.clone(),
                        pk_cols: target.pk_cols.clone(),
                        row_idx: confirm.row_idx,
                        params: confirm.pk_values.clone(),
                    };
                    self.mode = EditMode::Idle;
                    ModalAction::SubmitDelete(req)
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.mode = EditMode::Idle;
                    ModalAction::Cancel("Suppression annulée.".into())
                }
                _ => ModalAction::Consumed,
            },
            EditMode::Inserting(form) => {
                let ResultSource::Editable(target) = &self.source else {
                    self.mode = EditMode::Idle;
                    return ModalAction::Cancel("Cible d'insertion perdue.".into());
                };
                let action = form.handle_key(key, target);
                if !matches!(action, ModalAction::Consumed) {
                    self.mode = EditMode::Idle;
                }
                action
            }
        }
    }

    /// Dessine la fenêtre d'édition de cellule ou la confirmation de suppression au-dessus des résultats.
    pub fn draw_overlay(&mut self, f: &mut Frame, area: Rect) {
        match &mut self.mode {
            EditMode::Idle => {}
            EditMode::Editing(ed) => {
                let multiline = ed.input.lines().len() > 1;
                let popup = centered_rect(area, 64, if multiline { 6 } else { 4 });
                if popup.width < 4 || popup.height < 3 {
                    return;
                }
                crate::mouse::popup(f, popup);
                let title = if ed.is_null {
                    format!(" Éditer « {} » [NULL] ", ed.col_name)
                } else {
                    format!(" Éditer « {} » ", ed.col_name)
                };
                let block = Block::bordered()
                    .border_type(BorderType::Thick)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(title);
                let inner = block.inner(popup);
                f.render_widget(block, popup);

                if inner.height >= 2 {
                    let [input_area, hint_area] =
                        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
                    if ed.is_null {
                        ed.input.set_placeholder_text("NULL (taper une valeur ou Entrée)");
                    } else {
                        ed.input.set_placeholder_text("(chaîne vide)");
                    }
                    ed.input.set_cursor_line_style(Style::default());
                    ed.input.set_cursor_style(Style::default().reversed());
                    f.render_widget(&ed.input, input_area);
                    f.render_widget(
                        Paragraph::new("Entrée : valider · Ctrl+N : NULL · Échap : annuler")
                            .style(Style::default().fg(Color::DarkGray)),
                        hint_area,
                    );
                } else {
                    f.render_widget(&ed.input, inner);
                }
            }
            EditMode::ConfirmDelete(confirm) => {
                let popup = centered_rect(area, 62, 5);
                if popup.width < 4 || popup.height < 3 {
                    return;
                }
                crate::mouse::popup(f, popup);
                let block = Block::bordered()
                    .border_type(BorderType::Thick)
                    .border_style(Style::default().fg(Color::Red))
                    .title(" Confirmer la suppression ");
                let inner = block.inner(popup);
                f.render_widget(block, popup);

                let text = vec![
                    Line::from(format!("Supprimer la ligne ({}) ?", confirm.pk_summary)),
                    Line::from(Span::styled(
                        "o : confirmer · n / Échap : annuler",
                        Style::default().fg(Color::DarkGray),
                    )),
                ];
                f.render_widget(Paragraph::new(text), inner);
            }
            EditMode::Inserting(form) => {
                if let ResultSource::Editable(target) = &self.source {
                    form.draw(f, area, target);
                }
            }
        }
    }
}

fn new_textarea(val: &str) -> TextArea<'static> {
    let lines: Vec<String> = val.split('\n').map(str::to_string).collect();
    let mut ta = TextArea::new(lines);
    ta.move_cursor(CursorMove::Bottom);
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

// ---------- Colonnes visibles et défilement horizontal ----------

/// Colonnes retenues pour l'affichage courant et leurs contraintes de largeur.
pub struct VisibleColumns {
    pub cols: Vec<usize>,
    pub widths: Vec<Constraint>,
}

/// Calcule les colonnes affichables à partir de `col_offset`, en ajustant `col_offset`
/// pour que la cellule sélectionnée (`selected_col`) reste entièrement visible.
pub fn compute_visible_columns(
    res: &QueryResult,
    available: usize,
    col_offset: &mut usize,
    selected_col: usize,
) -> VisibleColumns {
    let ncols = res.columns.len();
    if ncols == 0 {
        *col_offset = 0;
        return VisibleColumns { cols: Vec::new(), widths: Vec::new() };
    }
    let selected = selected_col.min(ncols - 1);
    if selected < *col_offset {
        *col_offset = selected;
    }

    let all_widths: Vec<usize> = (0..ncols)
        .map(|c| {
            let content = res
                .rows
                .iter()
                .take(200)
                .map(|r| r.get(c).and_then(|v| v.as_deref()).map_or(4, |s| s.chars().count()))
                .max()
                .unwrap_or(0);
            content.max(res.columns[c].chars().count()).clamp(3, 40)
        })
        .collect();

    loop {
        let (cols, mut widths, last_partial) = layout_from(&all_widths, *col_offset, available);
        let selected_fully_visible = match cols.iter().position(|&c| c == selected) {
            Some(pos) => !(last_partial && pos + 1 == cols.len()),
            None => false,
        };
        if selected_fully_visible || *col_offset >= selected {
            // La dernière colonne du résultat prend toute la place restante (valeurs longues).
            if !cols.is_empty()
                && cols.last() == Some(&(ncols - 1))
                && let Some(last) = widths.last_mut()
            {
                *last = Constraint::Fill(1);
            }
            return VisibleColumns { cols, widths };
        }
        *col_offset += 1;
    }
}

fn layout_from(
    widths_all: &[usize],
    start: usize,
    available: usize,
) -> (Vec<usize>, Vec<Constraint>, bool) {
    let mut used = 0usize;
    let mut cols = Vec::new();
    let mut widths = Vec::new();
    let mut last_partial = false;
    for (c, &w) in widths_all.iter().enumerate().skip(start) {
        if !cols.is_empty() && used + w > available {
            // Dernière colonne partiellement visible s'il reste un peu de place.
            let rest = available.saturating_sub(used);
            if rest >= 6 {
                cols.push(c);
                widths.push(Constraint::Length(rest as u16));
                last_partial = true;
            }
            break;
        }
        used += w + 2;
        cols.push(c);
        widths.push(Constraint::Length(w as u16));
    }
    (cols, widths, last_partial)
}

// ---------- Construction SQL (logique pure) ----------

/// Identifiant qualifié `schema.table`, avec chaque partie quotée selon les règles PostgreSQL.
pub fn qualified_table(schema: &str, table: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(table))
}

/// Retrouve l'indice de chaque colonne de clé primaire dans la liste des colonnes du résultat.
pub fn resolve_pk_indices(pk_cols: &[String], result_cols: &[String]) -> Option<Vec<usize>> {
    if pk_cols.is_empty() {
        return None;
    }
    pk_cols.iter().map(|pk| result_cols.iter().position(|c| c == pk)).collect()
}

/// Extrait les valeurs de clé primaire d'une ligne. Échoue si une valeur est absente ou `NULL`.
pub fn extract_pk_values(
    row: &[Option<String>],
    pk_indices: &[usize],
) -> Result<Vec<Option<String>>> {
    if pk_indices.is_empty() {
        return Err(anyhow!("aucune colonne de clé primaire"));
    }
    let mut out = Vec::with_capacity(pk_indices.len());
    for &idx in pk_indices {
        match row.get(idx).and_then(|v| v.as_ref()) {
            Some(val) => out.push(Some(val.clone())),
            None => return Err(anyhow!("valeur de clé primaire manquante ou NULL")),
        }
    }
    Ok(out)
}

/// Résumé lisible de la clé primaire pour la confirmation de suppression (ex. `id = 42`).
pub fn format_pk_summary(pk_cols: &[String], pk_values: &[Option<String>]) -> String {
    pk_cols
        .iter()
        .zip(pk_values)
        .map(|(k, v)| {
            let val = match v {
                Some(s) if s.chars().count() > 24 => {
                    let short: String = s.chars().take(23).collect();
                    format!("{short}…")
                }
                Some(s) => s.replace('\n', "⏎"),
                None => "NULL".into(),
            };
            format!("{k} = {val}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Construit la requête `UPDATE ... SET col = $1 WHERE pk1 = $2 AND ... RETURNING ...`
/// avec identifiants quotés et paramètres positionnels (aucune valeur concaténée).
pub fn build_update_sql(
    schema: &str,
    table: &str,
    col: &str,
    pk_cols: &[String],
    all_cols: &[String],
) -> Result<String> {
    if pk_cols.is_empty() {
        return Err(anyhow!("la table n'a pas de clé primaire"));
    }
    if all_cols.is_empty() {
        return Err(anyhow!("aucune colonne à retourner"));
    }
    let where_clause = pk_cols
        .iter()
        .enumerate()
        .map(|(i, pk)| format!("{} = ${}", quote_ident(pk), i + 2))
        .collect::<Vec<_>>()
        .join(" AND ");
    let returning = all_cols
        .iter()
        .map(|c| {
            let q = quote_ident(c);
            format!("CASE WHEN {q} IS NULL THEN NULL ELSE pg_catalog.format('%s', {q}) END")
        })
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "UPDATE {} SET {} = $1 WHERE {} RETURNING {}",
        qualified_table(schema, table),
        quote_ident(col),
        where_clause,
        returning
    ))
}

/// Construit la requête `DELETE FROM schema.table WHERE pk1 = $1 AND ...`
/// avec identifiants quotés et paramètres positionnels.
pub fn build_delete_sql(schema: &str, table: &str, pk_cols: &[String]) -> Result<String> {
    if pk_cols.is_empty() {
        return Err(anyhow!("la table n'a pas de clé primaire"));
    }
    let where_clause = pk_cols
        .iter()
        .enumerate()
        .map(|(i, pk)| format!("{} = ${}", quote_ident(pk), i + 1))
        .collect::<Vec<_>>()
        .join(" AND ");
    Ok(format!("DELETE FROM {} WHERE {}", qualified_table(schema, table), where_clause))
}

// ---------- Accès base (tâches de fond) ----------

/// Récupère les noms des colonnes composant la clé primaire de `schema.table`.
/// Renvoie un vecteur vide si la table n'a pas de clé primaire.
pub async fn fetch_primary_key(db: &Db, schema: &str, table: &str) -> Result<Vec<String>> {
    let regclass = qualified_table(schema, table);
    let rows = db.query_text_params(PK_QUERY, &[Some(regclass)]).await?;
    Ok(rows.into_iter().filter_map(|mut r| r.pop().flatten()).collect())
}

/// Exécute la mise à jour d'une cellule et renvoie la ligne rafraîchie (ou `None` si introuvable).
pub async fn update_cell(db: &Db, req: &UpdateRequest) -> Result<Option<Vec<Option<String>>>> {
    let sql =
        build_update_sql(&req.schema, &req.table, &req.col_name, &req.pk_cols, &req.all_cols)?;
    let rows = db.query_text_params(&sql, &req.params).await?;
    Ok(rows.into_iter().next())
}

/// Exécute la suppression d'une ligne et renvoie le nombre de lignes supprimées.
pub async fn delete_row(db: &Db, req: &DeleteRequest) -> Result<u64> {
    let sql = build_delete_sql(&req.schema, &req.table, &req.pk_cols)?;
    db.execute_text_params(&sql, &req.params).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn sample_result(cols: &[&str], rows: Vec<Vec<Option<&str>>>) -> QueryResult {
        QueryResult {
            columns: cols.iter().map(|s| (*s).to_string()).collect(),
            rows: rows
                .into_iter()
                .map(|r| r.into_iter().map(|v| v.map(str::to_string)).collect())
                .collect(),
            ..QueryResult::default()
        }
    }

    #[test]
    fn update_sql_simple_pk() {
        let sql = build_update_sql(
            "edit_test",
            "articles",
            "nom",
            &["id".into()],
            &["id".into(), "nom".into()],
        )
        .unwrap();
        assert_eq!(
            sql,
            "UPDATE edit_test.articles SET nom = $1 WHERE id = $2 \
             RETURNING CASE WHEN id IS NULL THEN NULL ELSE pg_catalog.format('%s', id) END, \
             CASE WHEN nom IS NULL THEN NULL ELSE pg_catalog.format('%s', nom) END"
        );
    }

    #[test]
    fn update_sql_composite_pk_and_quoting() {
        let sql = build_update_sql(
            "MonSchéma",
            "user",
            "select",
            &["Order\"Id".into(), "table".into()],
            &["Order\"Id".into(), "table".into(), "select".into()],
        )
        .unwrap();
        assert!(sql.starts_with(
            "UPDATE \"MonSchéma\".\"user\" SET \"select\" = $1 WHERE \"Order\"\"Id\" = $2 AND \"table\" = $3 RETURNING "
        ));
    }

    #[test]
    fn update_and_delete_sql_reject_empty_pk() {
        assert!(build_update_sql("s", "t", "c", &[], &["c".into()]).is_err());
        assert!(build_update_sql("s", "t", "c", &["id".into()], &[]).is_err());
        assert!(build_delete_sql("s", "t", &[]).is_err());
    }

    #[test]
    fn delete_sql_composite_pk() {
        let sql = build_delete_sql("edit_test", "Lignes", &["a".into(), "user".into()]).unwrap();
        assert_eq!(sql, "DELETE FROM edit_test.\"Lignes\" WHERE a = $1 AND \"user\" = $2");
    }

    #[test]
    fn resolve_and_extract_pk_values() {
        let cols: Vec<String> = vec!["nom".into(), "id".into(), "code".into()];
        let idx = resolve_pk_indices(&["code".into(), "id".into()], &cols).unwrap();
        assert_eq!(idx, vec![2, 1]);
        assert!(resolve_pk_indices(&["inexistant".into()], &cols).is_none());
        assert!(resolve_pk_indices(&[], &cols).is_none());

        let row = vec![Some("x".into()), Some("42".into()), Some("AB".into())];
        assert_eq!(
            extract_pk_values(&row, &idx).unwrap(),
            vec![Some("AB".into()), Some("42".into())]
        );

        let null_row = vec![Some("x".into()), None, Some("AB".into())];
        assert!(extract_pk_values(&null_row, &idx).is_err());
    }

    #[test]
    fn pk_summary_formats_and_truncates() {
        let long = "a".repeat(30);
        let summary =
            format_pk_summary(&["id".into(), "code".into()], &[Some("7".into()), Some(long)]);
        assert!(summary.starts_with("id = 7, code = "));
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn visible_columns_follows_cell_cursor() {
        // 6 colonnes de largeur 10 (+ 2 d'espacement = 12) ; largeur disponible = 35 -> 3 colonnes tiennent (10+2+10+2+10 = 34).
        let cols =
            ["col_000001", "col_000002", "col_000003", "col_000004", "col_000005", "col_000006"];
        let res = sample_result(&cols, vec![vec![Some("val"); 6]]);
        let mut offset = 0;

        // Colonnes 0, 1, 2 visibles sans déplacer col_offset.
        let v0 = compute_visible_columns(&res, 35, &mut offset, 0);
        assert_eq!(offset, 0);
        assert_eq!(v0.cols, vec![0, 1, 2]);

        let v2 = compute_visible_columns(&res, 35, &mut offset, 2);
        assert_eq!(offset, 0);
        assert_eq!(v2.cols, vec![0, 1, 2]);

        // Passer à la colonne 3 fait défiler col_offset à 1.
        let v3 = compute_visible_columns(&res, 35, &mut offset, 3);
        assert_eq!(offset, 1);
        assert_eq!(v3.cols, vec![1, 2, 3]);

        // Aller tout à droite (col 5) amène col_offset à 3.
        let v5 = compute_visible_columns(&res, 35, &mut offset, 5);
        assert_eq!(offset, 3);
        assert_eq!(v5.cols, vec![3, 4, 5]);

        // Revenir à col 3 garde col_offset à 3 ; puis col 2 ramène col_offset à 2.
        let _ = compute_visible_columns(&res, 35, &mut offset, 3);
        assert_eq!(offset, 3);
        let v2_back = compute_visible_columns(&res, 35, &mut offset, 2);
        assert_eq!(offset, 2);
        assert_eq!(v2_back.cols, vec![2, 3, 4]);

        // Fenêtre plus étroite qu'une seule colonne : termine proprement sur selected_col.
        let mut narrow_offset = 0;
        let vn = compute_visible_columns(&res, 4, &mut narrow_offset, 4);
        assert_eq!(narrow_offset, 4);
        assert_eq!(vn.cols, vec![4]);
    }

    #[test]
    fn editability_guards_return_clear_messages() {
        let res = sample_result(&["id", "nom"], vec![vec![Some("1"), Some("a")]]);
        let mut ge = GridEdit::default();

        // Pas un aperçu de table
        let err = ge.start_edit(Some(0), &res, false).unwrap_err();
        assert!(err.contains("aperçu d'une table"));
        assert!(!ge.is_editable());

        // Tableau de bord
        let err = ge.start_edit(Some(0), &res, true).unwrap_err();
        assert!(err.contains("tableau de bord"));

        // Table sans clé primaire
        ge.set_table_source(
            0,
            "demo".into(),
            "edit_test".into(),
            "sans_pk".into(),
            vec![],
            &res.columns,
        );
        assert!(!ge.is_editable());
        let err = ge.start_delete(Some(0), &res, false).unwrap_err();
        assert!(err.contains("edit_test.sans_pk") && err.contains("clé primaire"));
    }

    #[test]
    fn cell_edit_text_null_and_cancel() {
        let res = sample_result(&["id", "nom", "note"], vec![vec![Some("1"), Some("abc"), None]]);
        let mut ge = GridEdit::default();
        ge.set_table_source(
            0,
            "demo".into(),
            "edit_test".into(),
            "items".into(),
            vec!["id".into()],
            &res.columns,
        );
        assert!(ge.is_editable());

        // Sélection colonne "nom" (indice 1)
        ge.move_right(res.columns.len());
        assert_eq!(ge.selected_col, 1);

        // Échap annule
        ge.start_edit(Some(0), &res, false).unwrap();
        assert!(ge.is_modal());
        assert!(matches!(ge.handle_modal_key(key(KeyCode::Esc)), ModalAction::Cancel(_)));
        assert!(!ge.is_modal());

        // Entrée sans changement -> Aucune modification
        ge.start_edit(Some(0), &res, false).unwrap();
        assert!(matches!(
            ge.handle_modal_key(key(KeyCode::Enter)),
            ModalAction::Cancel(msg) if msg.contains("Aucune modification")
        ));

        // Modification de texte -> SubmitUpdate avec params [Some("abcd"), Some("1")]
        ge.start_edit(Some(0), &res, false).unwrap();
        assert!(matches!(ge.handle_modal_key(key(KeyCode::Char('d'))), ModalAction::Consumed));
        match ge.handle_modal_key(key(KeyCode::Enter)) {
            ModalAction::SubmitUpdate(req) => {
                assert_eq!(req.col_name, "nom");
                assert_eq!(req.row_idx, 0);
                assert_eq!(req.params, vec![Some("abcd".into()), Some("1".into())]);
            }
            _ => panic!("SubmitUpdate attendu"),
        }

        // Ctrl+N passe la valeur à NULL -> SubmitUpdate avec params [None, Some("1")]
        ge.start_edit(Some(0), &res, false).unwrap();
        assert!(matches!(ge.handle_modal_key(ctrl('n')), ModalAction::Consumed));
        match ge.handle_modal_key(key(KeyCode::Enter)) {
            ModalAction::SubmitUpdate(req) => {
                assert_eq!(req.params, vec![None, Some("1".into())]);
            }
            _ => panic!("SubmitUpdate NULL attendu"),
        }

        // Sur cellule NULL (colonne 2) : taper 'z' sort du mode NULL
        ge.move_right(res.columns.len());
        ge.start_edit(Some(0), &res, false).unwrap();
        assert!(matches!(ge.handle_modal_key(key(KeyCode::Char('z'))), ModalAction::Consumed));
        match ge.handle_modal_key(key(KeyCode::Enter)) {
            ModalAction::SubmitUpdate(req) => {
                assert_eq!(req.col_name, "note");
                assert_eq!(req.params, vec![Some("z".into()), Some("1".into())]);
            }
            _ => panic!("SubmitUpdate depuis NULL attendu"),
        }

        // Sur cellule NULL : Backspace permet d'enregistrer une chaîne vide ""
        ge.start_edit(Some(0), &res, false).unwrap();
        assert!(matches!(ge.handle_modal_key(key(KeyCode::Backspace)), ModalAction::Consumed));
        match ge.handle_modal_key(key(KeyCode::Enter)) {
            ModalAction::SubmitUpdate(req) => {
                assert_eq!(req.params, vec![Some(String::new()), Some("1".into())]);
            }
            _ => panic!("SubmitUpdate chaîne vide attendu"),
        }
    }

    #[test]
    fn row_delete_confirmation_flow() {
        let res = sample_result(
            &["tenant", "code", "label"],
            vec![vec![Some("10"), Some("A"), Some("Test")]],
        );
        let mut ge = GridEdit::default();
        ge.set_table_source(
            0,
            "demo".into(),
            "edit_test".into(),
            "composite".into(),
            vec!["tenant".into(), "code".into()],
            &res.columns,
        );

        let prompt = ge.start_delete(Some(0), &res, false).unwrap();
        assert!(prompt.contains("tenant = 10, code = A"));
        assert!(matches!(ge.handle_modal_key(key(KeyCode::Char('n'))), ModalAction::Cancel(_)));
        assert!(!ge.is_modal());

        ge.start_delete(Some(0), &res, false).unwrap();
        match ge.handle_modal_key(key(KeyCode::Char('o'))) {
            ModalAction::SubmitDelete(req) => {
                assert_eq!(req.row_idx, 0);
                assert_eq!(req.pk_cols, vec!["tenant".to_string(), "code".to_string()]);
                assert_eq!(req.params, vec![Some("10".into()), Some("A".into())]);
            }
            _ => panic!("SubmitDelete attendu"),
        }
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma edit_test)"]
    fn integration_postgres_edit_and_delete() {
        use crate::app::{App, Focus};
        use crate::config::{Config, Server};
        use crate::tls::SslMode;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use std::time::Duration;

        let server = Server {
            group: None,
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
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };

        // Réinitialise les données du schéma edit_test pour rendre le test rejouable.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = Db::connect(&server, "demo").await.unwrap();
            db.run(
                "TRUNCATE edit_test.articles, edit_test.lignes_commande, edit_test.sans_pk, edit_test.\"Table Spéciale\";
                 INSERT INTO edit_test.articles VALUES
                     (1, 'Stylo bleu', 10, 1.50, '2025-01-15', true, 'En stock'),
                     (2, 'Cahier A4', 5, 4.90, '2025-02-20', false, NULL),
                     (3, 'Règle 30cm', NULL, 2.25, NULL, true, 'Fragile');
                 INSERT INTO edit_test.lignes_commande VALUES
                     (100, 'L1', 'Clavier', 49.90, true, '2025-03-01'),
                     (100, 'L2', 'Souris', 19.50, false, NULL),
                     (101, 'L1', 'Écran', 199.00, true, '2025-03-10');
                 INSERT INTO edit_test.sans_pk VALUES ('alpha', 1), ('beta', 2);
                 INSERT INTO edit_test.\"Table Spéciale\" VALUES (1, 'première valeur', true), (2, NULL, false);",
            )
            .await
            .unwrap();

            // 1) Détection des clés primaires
            assert_eq!(fetch_primary_key(&db, "edit_test", "articles").await.unwrap(), vec!["id"]);
            assert_eq!(
                fetch_primary_key(&db, "edit_test", "lignes_commande").await.unwrap(),
                vec!["commande_id", "code_ligne"]
            );
            assert!(fetch_primary_key(&db, "edit_test", "sans_pk").await.unwrap().is_empty());
            assert_eq!(
                fetch_primary_key(&db, "edit_test", "Table Spéciale").await.unwrap(),
                vec!["Order\"Id"]
            );

            // 2) UPDATE sur PK simple : texte (injection SQL neutralisée), numeric, date, bool, NULL, PK
            let cols: Vec<String> = ["id", "nom", "quantite", "prix", "date_ajout", "actif", "note"]
                .into_iter()
                .map(str::to_string)
                .collect();
            let mk = |col: &str, val: Option<&str>, pk: &str| UpdateRequest {
                server: 0,
                db: "demo".into(),
                schema: "edit_test".into(),
                table: "articles".into(),
                col_name: col.into(),
                pk_cols: vec!["id".into()],
                all_cols: cols.clone(),
                row_idx: 0,
                params: vec![val.map(str::to_string), Some(pk.into())],
            };

            let evil = "O'Reilly; DROP TABLE edit_test.articles; -- %s";
            let row = update_cell(&db, &mk("nom", Some(evil), "1")).await.unwrap().unwrap();
            assert_eq!(row[1].as_deref(), Some(evil));

            let row = update_cell(&db, &mk("prix", Some("12.3"), "1")).await.unwrap().unwrap();
            assert_eq!(row[3].as_deref(), Some("12.30"));

            let row = update_cell(&db, &mk("date_ajout", Some("2026-06-30"), "1")).await.unwrap().unwrap();
            assert_eq!(row[4].as_deref(), Some("2026-06-30"));

            let row = update_cell(&db, &mk("actif", Some("false"), "1")).await.unwrap().unwrap();
            assert_eq!(row[5].as_deref(), Some("f"));

            let row = update_cell(&db, &mk("note", None, "1")).await.unwrap().unwrap();
            assert_eq!(row[6], None);

            // NULL -> texte
            let row = update_cell(&db, &mk("note", Some("Réappro"), "2")).await.unwrap().unwrap();
            assert_eq!(row[6].as_deref(), Some("Réappro"));

            // Édition de la colonne de PK elle-même
            let row = update_cell(&db, &mk("id", Some("10"), "1")).await.unwrap().unwrap();
            assert_eq!(row[0].as_deref(), Some("10"));

            // Erreur de type proprement remontée
            assert!(update_cell(&db, &mk("quantite", Some("pas_un_entier"), "10")).await.is_err());

            // 3) UPDATE + DELETE sur PK composite
            let comp_cols: Vec<String> = ["commande_id", "code_ligne", "libelle", "montant", "valide", "livraison"]
                .into_iter()
                .map(str::to_string)
                .collect();
            let comp_req = UpdateRequest {
                server: 0,
                db: "demo".into(),
                schema: "edit_test".into(),
                table: "lignes_commande".into(),
                col_name: "montant".into(),
                pk_cols: vec!["commande_id".into(), "code_ligne".into()],
                all_cols: comp_cols,
                row_idx: 0,
                params: vec![Some("55.5".into()), Some("100".into()), Some("L1".into())],
            };
            let row = update_cell(&db, &comp_req).await.unwrap().unwrap();
            assert_eq!(row[3].as_deref(), Some("55.50"));

            let del_comp = DeleteRequest {
                server: 0,
                db: "demo".into(),
                schema: "edit_test".into(),
                table: "lignes_commande".into(),
                pk_cols: vec!["commande_id".into(), "code_ligne".into()],
                row_idx: 0,
                params: vec![Some("100".into()), Some("L2".into())],
            };
            assert_eq!(delete_row(&db, &del_comp).await.unwrap(), 1);
            // Deuxième suppression de la même ligne -> 0 affectée
            assert_eq!(delete_row(&db, &del_comp).await.unwrap(), 0);

            // 4) UPDATE + DELETE sur table avec identifiants quotés / accents / mot réservé
            let spec_cols: Vec<String> = ["Order\"Id", "select", "actif?"]
                .into_iter()
                .map(str::to_string)
                .collect();
            let spec_req = UpdateRequest {
                server: 0,
                db: "demo".into(),
                schema: "edit_test".into(),
                table: "Table Spéciale".into(),
                col_name: "select".into(),
                pk_cols: vec!["Order\"Id".into()],
                all_cols: spec_cols,
                row_idx: 0,
                params: vec![Some("modifié".into()), Some("2".into())],
            };
            let row = update_cell(&db, &spec_req).await.unwrap().unwrap();
            assert_eq!(row[1].as_deref(), Some("modifié"));
        });

        // 5) Parcours complet de l'UI (App + TestBackend) : arbre -> aperçu -> curseur -> e -> D
        let mut app = App::new(Config { servers: vec![server] }).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();

        let wait_idle = |app: &mut App| {
            for _ in 0..100 {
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

        // Déplier test -> demo -> edit_test -> Tables
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_label(&mut app, "demo");
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_label(&mut app, "edit_test");
        app.on_key(key(KeyCode::Right));
        select_label(&mut app, "Tables");
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);

        // Table sans PK -> aperçu puis refus propre sur `e`
        select_label(&mut app, "sans_pk");
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        app.focus = Focus::Results;
        app.on_key(key(KeyCode::Char('e')));
        assert!(app.status.contains("clé primaire"), "status={}", app.status);

        // Table avec PK -> aperçu, déplacement curseur, rendu, édition, suppression
        app.focus = Focus::Tree;
        select_label(&mut app, "articles");
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        assert!(app.edit().is_editable());
        let initial_rows = app.result().rows.len();
        assert_eq!(initial_rows, 3);

        app.focus = Focus::Results;
        app.on_key(key(KeyCode::Right)); // colonne "nom"
        assert_eq!(app.edit().selected_col, 1);
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Ouvre l'éditeur, met un nouveau caractère, dessine la popup, puis valide
        app.on_key(key(KeyCode::Char('e')));
        assert!(app.edit().is_modal());
        app.on_key(key(KeyCode::Char('!')));
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        assert_eq!(app.status, "Cellule mise à jour.");
        assert!(app.result().rows[0][1].as_deref().unwrap().ends_with('!'));

        // Supprime la ligne sélectionnée avec D puis o
        app.on_key(key(KeyCode::Char('D')));
        assert!(app.edit().is_modal());
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        app.on_key(key(KeyCode::Char('o')));
        wait_idle(&mut app);
        assert_eq!(app.result().rows.len(), initial_rows - 1);
        assert!(app.status.contains("Ligne supprimée"));

        // Requête libre (F5) -> l'édition est désactivée
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert!(!app.edit().is_editable());
        app.on_key(key(KeyCode::Char('e')));
        assert!(app.status.contains("aperçu d'une table"), "status={}", app.status);
    }
}
