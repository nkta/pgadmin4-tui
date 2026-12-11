//! Plan de rafraîchissement, formulaire et gestion clavier.

use super::*;

// ---------- Plan de rafraîchissement & actions ----------

/// Plan de rafraîchissement de l'arbre après succès d'une modification `F4`.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct AlterRefresh {
    pub server: usize,
    pub db: String,
    pub refresh_parent: Option<NodeKey>,
    /// Si une table a changé de schéma, dossier `Tables` du nouveau schéma à rafraîchir s'il est déplié.
    pub secondary_schema_tables: Option<String>,
    pub select_after: Option<SelectAfter>,
    pub status_message: String,
}

/// Action retournée par [`AlterPanel::on_key`] à `App`.
pub enum AlterAction {
    None,
    Close,
    Execute { server: usize, db: String, sql: String, label: String, refresh: Box<AlterRefresh> },
}

// ---------- État des formulaires UI ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TableTab {
    General,
    Columns,
    Constraints,
    Sql,
}

impl TableTab {
    pub(super) fn next(self) -> Self {
        match self {
            Self::General => Self::Columns,
            Self::Columns => Self::Constraints,
            Self::Constraints => Self::Sql,
            Self::Sql => Self::General,
        }
    }

    pub(super) fn prev(self) -> Self {
        match self {
            Self::General => Self::Sql,
            Self::Columns => Self::General,
            Self::Constraints => Self::Columns,
            Self::Sql => Self::Constraints,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GeneralField {
    Name,
    Owner,
    Schema,
    Tablespace,
    Comment,
    Fillfactor,
    Autovacuum,
}

impl GeneralField {
    pub(super) const ALL: &'static [Self] = &[
        Self::Name,
        Self::Owner,
        Self::Schema,
        Self::Tablespace,
        Self::Comment,
        Self::Fillfactor,
        Self::Autovacuum,
    ];

    pub(super) fn next(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub(super) fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColEditField {
    Name,
    DataType,
    Using,
    NotNull,
    Default,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColTabFocus {
    List,
    Field(ColEditField),
}

#[derive(Debug, Clone)]
pub(super) struct ColumnRowState {
    pub(super) original: Option<ColumnProps>,
    pub(super) deleted: bool,
    pub(super) name: TextInput,
    pub(super) data_type: TextInput,
    pub(super) using_expr: TextInput,
    pub(super) not_null: bool,
    pub(super) default_expr: TextInput,
    pub(super) comment: TextInput,
}

impl ColumnRowState {
    pub(super) fn from_props(p: &ColumnProps) -> Self {
        Self {
            original: Some(p.clone()),
            deleted: false,
            name: TextInput::new(&p.name),
            data_type: TextInput::new(&p.data_type),
            using_expr: TextInput::default(),
            not_null: p.not_null,
            default_expr: TextInput::new(&p.default_expr),
            comment: TextInput::new(&p.comment),
        }
    }

    pub(super) fn new_empty() -> Self {
        Self {
            original: None,
            deleted: false,
            name: TextInput::default(),
            data_type: TextInput::new("text"),
            using_expr: TextInput::default(),
            not_null: false,
            default_expr: TextInput::default(),
            comment: TextInput::default(),
        }
    }

    pub(super) fn type_changed_on_existing(&self) -> bool {
        self.original.as_ref().is_some_and(|o| self.data_type.trimmed() != o.data_type.trim())
    }

    pub(super) fn to_edited(&self) -> EditedColumn {
        EditedColumn {
            original: self.original.clone(),
            deleted: self.deleted,
            name: self.name.value(),
            data_type: self.data_type.value(),
            using_expr: self.using_expr.value(),
            not_null: self.not_null,
            default_expr: self.default_expr.value(),
            comment: self.comment.value(),
            statistics: self.original.as_ref().map(|o| o.statistics.clone()).unwrap_or_default(),
        }
    }

    pub(super) fn is_modified(&self) -> bool {
        let Some(orig) = &self.original else {
            return true;
        };
        if self.deleted {
            return true;
        }
        compute_column_diff(orig, &self.to_edited(), false).map(|d| !d.is_empty()).unwrap_or(true)
    }

    pub(super) fn fields(&self) -> Vec<ColEditField> {
        let mut f = vec![ColEditField::Name, ColEditField::DataType];
        if self.type_changed_on_existing() {
            f.push(ColEditField::Using);
        }
        f.push(ColEditField::NotNull);
        f.push(ColEditField::Default);
        f.push(ColEditField::Comment);
        f
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConEditField {
    Kind,
    Name,
    Columns,
    CheckExpr,
    RefTable,
    RefColumns,
    OnDelete,
    OnUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConTabFocus {
    List,
    Field(ConEditField),
}

#[derive(Debug, Clone)]
pub(super) struct ConstraintRowState {
    pub(super) original: Option<ConstraintProps>,
    pub(super) deleted: bool,
    pub(super) kind: ConstraintKind,
    pub(super) name: TextInput,
    pub(super) columns: TextInput,
    pub(super) check_expr: TextInput,
    pub(super) ref_table: TextInput,
    pub(super) ref_columns: TextInput,
    pub(super) on_delete: FkAction,
    pub(super) on_update: FkAction,
}

impl ConstraintRowState {
    pub(super) fn from_props(p: &ConstraintProps) -> Self {
        let ref_tbl = if p.ref_table.is_empty() {
            String::new()
        } else if p.ref_schema.is_empty() {
            p.ref_table.clone()
        } else {
            format!("{}.{}", p.ref_schema, p.ref_table)
        };
        Self {
            original: Some(p.clone()),
            deleted: false,
            kind: p.kind,
            name: TextInput::new(&p.name),
            columns: TextInput::new(&p.columns.join(", ")),
            check_expr: TextInput::new(&p.check_expr),
            ref_table: TextInput::new(&ref_tbl),
            ref_columns: TextInput::new(&p.ref_columns.join(", ")),
            on_delete: p.on_delete,
            on_update: p.on_update,
        }
    }

    pub(super) fn new_empty() -> Self {
        Self {
            original: None,
            deleted: false,
            kind: ConstraintKind::Unique,
            name: TextInput::default(),
            columns: TextInput::default(),
            check_expr: TextInput::default(),
            ref_table: TextInput::default(),
            ref_columns: TextInput::default(),
            on_delete: FkAction::NoAction,
            on_update: FkAction::NoAction,
        }
    }

    pub(super) fn editable_fields(&self) -> Vec<ConEditField> {
        let mut v = vec![ConEditField::Kind, ConEditField::Name];
        match self.kind {
            ConstraintKind::PrimaryKey | ConstraintKind::Unique => {
                v.push(ConEditField::Columns);
            }
            ConstraintKind::Check => {
                v.push(ConEditField::CheckExpr);
            }
            ConstraintKind::ForeignKey => {
                v.push(ConEditField::Columns);
                v.push(ConEditField::RefTable);
                v.push(ConEditField::RefColumns);
                v.push(ConEditField::OnDelete);
                v.push(ConEditField::OnUpdate);
            }
        }
        v
    }

    pub(super) fn to_edited(&self) -> EditedConstraint {
        EditedConstraint {
            original: self.original.clone(),
            deleted: self.deleted,
            kind: self.kind,
            name: self.name.value(),
            columns: self.columns.value(),
            check_expr: self.check_expr.value(),
            ref_table: self.ref_table.value(),
            ref_columns: self.ref_columns.value(),
            on_delete: self.on_delete,
            on_update: self.on_update,
        }
    }

    pub(super) fn summary(&self) -> String {
        if let Some(orig) = &self.original {
            return orig.definition.clone();
        }
        match self.kind {
            ConstraintKind::PrimaryKey => format!("PRIMARY KEY ({})", self.columns.trimmed()),
            ConstraintKind::Unique => format!("UNIQUE ({})", self.columns.trimmed()),
            ConstraintKind::Check => format!("CHECK ({})", self.check_expr.trimmed()),
            ConstraintKind::ForeignKey => format!(
                "FOREIGN KEY ({}) -> {}({})",
                self.columns.trimmed(),
                self.ref_table.trimmed(),
                self.ref_columns.trimmed()
            ),
        }
    }
}

/// Formulaire complet de modification d'une table.
pub(super) struct AlterTableForm {
    pub(super) orig: TableProps,
    pub(super) tab: TableTab,
    // Onglet Général
    pub(super) gen_focus: GeneralField,
    pub(super) name: TextInput,
    pub(super) owner: TextInput,
    pub(super) schema: TextInput,
    pub(super) tablespace: TextInput,
    pub(super) comment: TextInput,
    pub(super) fillfactor: TextInput,
    pub(super) autovacuum: AutovacuumSetting,
    // Onglet Colonnes
    pub(super) columns: Vec<ColumnRowState>,
    pub(super) col_selected: usize,
    pub(super) col_scroll: usize,
    pub(super) col_focus: ColTabFocus,
    // Onglet Contraintes
    pub(super) constraints: Vec<ConstraintRowState>,
    pub(super) con_selected: usize,
    pub(super) con_scroll: usize,
    pub(super) con_focus: ConTabFocus,
}

impl AlterTableForm {
    pub(super) fn from_props(props: TableProps) -> Self {
        let columns = props.columns.iter().map(ColumnRowState::from_props).collect();
        let constraints = props.constraints.iter().map(ConstraintRowState::from_props).collect();
        Self {
            name: TextInput::new(&props.name),
            owner: TextInput::new(&props.owner),
            schema: TextInput::new(&props.schema),
            tablespace: TextInput::new(&props.tablespace),
            comment: TextInput::new(&props.comment),
            fillfactor: TextInput::new(&props.fillfactor),
            autovacuum: props.autovacuum,
            orig: props,
            tab: TableTab::General,
            gen_focus: GeneralField::Name,
            columns,
            col_selected: 0,
            col_scroll: 0,
            col_focus: ColTabFocus::List,
            constraints,
            con_selected: 0,
            con_scroll: 0,
            con_focus: ConTabFocus::List,
        }
    }

    pub(super) fn to_edited(&self) -> EditedTable {
        EditedTable {
            name: self.name.value(),
            owner: self.owner.value(),
            schema: self.schema.value(),
            tablespace: self.tablespace.value(),
            comment: self.comment.value(),
            fillfactor: self.fillfactor.value(),
            autovacuum: self.autovacuum,
            columns: self.columns.iter().map(ColumnRowState::to_edited).collect(),
            constraints: self.constraints.iter().map(ConstraintRowState::to_edited).collect(),
        }
    }

    pub(super) fn active_column_names(&self) -> Vec<String> {
        self.columns
            .iter()
            .filter(|c| !c.deleted)
            .map(|c| c.name.trimmed())
            .filter(|n| !n.is_empty())
            .collect()
    }

    pub(super) fn compute_diff(&self) -> Result<TableDiff, String> {
        compute_table_diff(&self.orig, &self.to_edited())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SingleColTab {
    General,
    Sql,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SingleColField {
    Name,
    DataType,
    Using,
    NotNull,
    Default,
    Statistics,
    Comment,
}

impl SingleColField {
    pub(super) const ALL: &'static [Self] = &[
        Self::Name,
        Self::DataType,
        Self::Using,
        Self::NotNull,
        Self::Default,
        Self::Statistics,
        Self::Comment,
    ];

    pub(super) fn next(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub(super) fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Formulaire complet de modification d'une colonne unique.
pub(super) struct AlterColumnForm {
    pub(super) schema: String,
    pub(super) table: String,
    pub(super) orig: ColumnProps,
    pub(super) tab: SingleColTab,
    pub(super) focus: SingleColField,
    pub(super) name: TextInput,
    pub(super) data_type: TextInput,
    pub(super) using_expr: TextInput,
    pub(super) not_null: bool,
    pub(super) default_expr: TextInput,
    pub(super) statistics: TextInput,
    pub(super) comment: TextInput,
}

impl AlterColumnForm {
    pub(super) fn from_props(schema: String, table: String, orig: ColumnProps) -> Self {
        Self {
            schema,
            table,
            name: TextInput::new(&orig.name),
            data_type: TextInput::new(&orig.data_type),
            using_expr: TextInput::default(),
            not_null: orig.not_null,
            default_expr: TextInput::new(&orig.default_expr),
            statistics: TextInput::new(&orig.statistics),
            comment: TextInput::new(&orig.comment),
            orig,
            tab: SingleColTab::General,
            focus: SingleColField::Name,
        }
    }

    pub(super) fn to_edited(&self) -> EditedColumn {
        EditedColumn {
            original: Some(self.orig.clone()),
            deleted: false,
            name: self.name.value(),
            data_type: self.data_type.value(),
            using_expr: self.using_expr.value(),
            not_null: self.not_null,
            default_expr: self.default_expr.value(),
            comment: self.comment.value(),
            statistics: self.statistics.value(),
        }
    }

    pub(super) fn compute_diff(&self) -> Result<ColumnDiff, String> {
        compute_column_diff(&self.orig, &self.to_edited(), true)
    }
}

pub(super) enum AlterKind {
    Table(Box<AlterTableForm>),
    Column(Box<AlterColumnForm>),
}

pub(super) struct ActiveAlter {
    pub(super) server: usize,
    pub(super) db: String,
    pub(super) version_num: u32,
    pub(super) refresh_parent: Option<NodeKey>,
    pub(super) kind: AlterKind,
    pub(super) sql_scroll: usize,
    pub(super) error: Option<String>,
    pub(super) submitting: bool,
}

/// Panneau modal hébergeant le formulaire « Propriétés » modifiable (`F4`).
#[derive(Default)]
pub struct AlterPanel {
    pub(super) active: Option<ActiveAlter>,
}

impl AlterPanel {
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn open(&mut self, init: AlterInit) {
        let kind = match init.target {
            AlterInitTarget::Table(props) => {
                AlterKind::Table(Box::new(AlterTableForm::from_props(*props)))
            }
            AlterInitTarget::Column { schema, table, column } => {
                AlterKind::Column(Box::new(AlterColumnForm::from_props(schema, table, column)))
            }
        };
        self.active = Some(ActiveAlter {
            server: init.server,
            db: init.db,
            version_num: init.version_num,
            refresh_parent: init.refresh_parent,
            kind,
            sql_scroll: 0,
            error: None,
            submitting: false,
        });
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn on_error(&mut self, msg: &str) {
        if let Some(a) = &mut self.active {
            a.submitting = false;
            a.error = Some(msg.to_string());
        }
    }

    /// Gère une frappe clavier lorsque la modale est ouverte.
    pub fn on_key(&mut self, key: KeyEvent, templates: &Templates) -> AlterAction {
        let Some(active) = &mut self.active else {
            return AlterAction::None;
        };

        if key.code == KeyCode::Esc {
            self.active = None;
            return AlterAction::Close;
        }
        if active.submitting {
            return AlterAction::None;
        }

        // Ctrl+S : exécuter la transaction
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(templates);
        }

        // Défilement global de l'aperçu SQL
        match key.code {
            KeyCode::PageDown => {
                active.sql_scroll = active.sql_scroll.saturating_add(5);
                return AlterAction::None;
            }
            KeyCode::PageUp => {
                active.sql_scroll = active.sql_scroll.saturating_sub(5);
                return AlterAction::None;
            }
            _ => {}
        }

        active.error = None;

        match &mut active.kind {
            AlterKind::Table(form) => handle_table_key(form, key, &mut active.sql_scroll),
            AlterKind::Column(form) => handle_column_key(form, key, &mut active.sql_scroll),
        }

        AlterAction::None
    }

    pub(super) fn try_submit(&mut self, templates: &Templates) -> AlterAction {
        let Some(active) = &mut self.active else {
            return AlterAction::None;
        };

        match &active.kind {
            AlterKind::Table(form) => match form.compute_diff() {
                Err(msg) => {
                    active.error = Some(msg);
                    AlterAction::None
                }
                Ok(diff) => {
                    if !diff.has_changes {
                        active.error = Some("Aucune modification à appliquer.".into());
                        return AlterAction::None;
                    }
                    match render_table_diff(templates, active.version_num, &diff) {
                        Err(err) => {
                            active.error = Some(format!("Erreur de génération SQL : {err}"));
                            AlterAction::None
                        }
                        Ok(sql) => {
                            active.submitting = true;
                            active.error = None;
                            let schema_changed = diff.set_schema.is_some();
                            let status_message = format!(
                                "Table « {}.{} » mise à jour.",
                                diff.target_schema, diff.target_name
                            );
                            let refresh = AlterRefresh {
                                server: active.server,
                                db: active.db.clone(),
                                refresh_parent: active.refresh_parent.clone(),
                                secondary_schema_tables: schema_changed
                                    .then(|| diff.target_schema.clone()),
                                select_after: (!schema_changed).then(|| SelectAfter::Child {
                                    kind: NodeKind::Table,
                                    label: diff.target_name.clone(),
                                }),
                                status_message,
                            };
                            AlterAction::Execute {
                                server: active.server,
                                db: active.db.clone(),
                                sql,
                                label: format!(
                                    "Modification de la table {}.{}",
                                    diff.orig_schema, diff.orig_name
                                ),
                                refresh: Box::new(refresh),
                            }
                        }
                    }
                }
            },
            AlterKind::Column(form) => match form.compute_diff() {
                Err(msg) => {
                    active.error = Some(msg);
                    AlterAction::None
                }
                Ok(diff) => {
                    if diff.is_empty() {
                        active.error = Some("Aucune modification à appliquer.".into());
                        return AlterAction::None;
                    }
                    match render_column_diff(
                        templates,
                        active.version_num,
                        &form.schema,
                        &form.table,
                        &diff,
                    ) {
                        Err(err) => {
                            active.error = Some(format!("Erreur de génération SQL : {err}"));
                            AlterAction::None
                        }
                        Ok(sql) => {
                            active.submitting = true;
                            active.error = None;
                            let status_message = format!(
                                "Colonne « {}.{} » mise à jour.",
                                form.table, diff.cur_name
                            );
                            let refresh = AlterRefresh {
                                server: active.server,
                                db: active.db.clone(),
                                refresh_parent: active.refresh_parent.clone(),
                                secondary_schema_tables: None,
                                select_after: Some(SelectAfter::Column {
                                    name: diff.cur_name.clone(),
                                }),
                                status_message,
                            };
                            AlterAction::Execute {
                                server: active.server,
                                db: active.db.clone(),
                                sql,
                                label: format!(
                                    "Modification de la colonne {}.{}.{}",
                                    form.schema, form.table, diff.orig_name
                                ),
                                refresh: Box::new(refresh),
                            }
                        }
                    }
                }
            },
        }
    }

    /// Dessine la fenêtre modale par-dessus l'interface principale.
    pub fn draw(&mut self, f: &mut Frame, area: Rect, templates: &Templates) {
        let Some(active) = &mut self.active else {
            return;
        };

        let (preview_text, preview_valid, is_sql_tab, title, footer) = match &active.kind {
            AlterKind::Table(form) => {
                let (txt, ok) = match form.compute_diff() {
                    Ok(diff) => match render_table_diff(templates, active.version_num, &diff) {
                        Ok(s) => (s, true),
                        Err(e) => (format!("-- Erreur de génération : {e}"), false),
                    },
                    Err(msg) => (format!("-- Validation : {msg}"), false),
                };
                let footer = match form.tab {
                    TableTab::General => {
                        "Alt+1..4/F6 : onglets · Tab/↑↓ : champ · Ctrl+T : suggestion · Espace : autovacuum · Ctrl+S : exécuter · Échap : fermer"
                    }
                    TableTab::Columns => match form.col_focus {
                        ColTabFocus::List => {
                            "Alt+1..4/F6 : onglets · ↑↓ : colonne · Entrée/Tab : éditer · Ctrl+A/a : ajouter · Ctrl+D/Suppr : supprimer · Ctrl+S : exécuter"
                        }
                        ColTabFocus::Field(_) => {
                            "Tab/↑↓ : champ · Entrée : liste · Ctrl+T : type · Espace : NOT NULL · Ctrl+A : ajouter · Ctrl+D : supprimer · Ctrl+S : exécuter"
                        }
                    },
                    TableTab::Constraints => match form.con_focus {
                        ConTabFocus::List => {
                            "Alt+1..4/F6 : onglets · ↑↓ : contrainte · Entrée/Tab : éditer · Ctrl+A/a : ajouter · Ctrl+D/Suppr : supprimer · Ctrl+S : exécuter"
                        }
                        ConTabFocus::Field(_) => {
                            "Tab/↑↓ : champ · Entrée : liste · ←→/Espace : type/action · Ctrl+T : suggestion · Ctrl+A : ajouter · Ctrl+S : exécuter"
                        }
                    },
                    TableTab::Sql => {
                        "Alt+1..4/F6 : onglets · ↑↓/PageUp/PageDown/Home/End : défiler SQL · Ctrl+S : exécuter · Échap : fermer"
                    }
                };
                (
                    txt,
                    ok,
                    form.tab == TableTab::Sql,
                    format!(" Propriétés de la table · {}.{} ", form.orig.schema, form.orig.name),
                    footer,
                )
            }
            AlterKind::Column(form) => {
                let (txt, ok) = match form.compute_diff() {
                    Ok(diff) => match render_column_diff(
                        templates,
                        active.version_num,
                        &form.schema,
                        &form.table,
                        &diff,
                    ) {
                        Ok(s) => (s, true),
                        Err(e) => (format!("-- Erreur de génération : {e}"), false),
                    },
                    Err(msg) => (format!("-- Validation : {msg}"), false),
                };
                let footer = match form.tab {
                    SingleColTab::General => {
                        "Alt+1..2/F6 : onglets · Tab/↑↓ : champ · Ctrl+T : type · Espace : NOT NULL · PageUp/Dn : SQL · Ctrl+S : exécuter · Échap : fermer"
                    }
                    SingleColTab::Sql => {
                        "Alt+1..2/F6 : onglets · ↑↓/PageUp/PageDown/Home/End : défiler SQL · Ctrl+S : exécuter · Échap : fermer"
                    }
                };
                (
                    txt,
                    ok,
                    form.tab == SingleColTab::Sql,
                    format!(
                        " Propriétés de la colonne · {}.{}.{} ",
                        form.schema, form.table, form.orig.name
                    ),
                    footer,
                )
            }
        };

        // Clamp scroll
        let total_sql_lines = preview_text.lines().count();
        active.sql_scroll = active.sql_scroll.min(total_sql_lines.saturating_sub(1));

        let (width_pct, height_pct) = match &active.kind {
            AlterKind::Table(_) => (88, 88),
            AlterKind::Column(_) => (78, 72),
        };
        let popup = centered_rect_pct(area, width_pct, height_pct);
        if popup.width < 30 || popup.height < 12 {
            return;
        }
        crate::mouse::popup(f, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(Color::Cyan))
            .title(title);
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let has_notice = active.error.is_some() || active.submitting;
        let preview_h = if is_sql_tab { 0 } else { (inner.height / 4).clamp(5, 9) };

        let mut constraints = vec![
            Constraint::Length(1), // Barre d'onglets
            Constraint::Min(4),    // Corps de l'onglet actif
        ];
        if has_notice {
            constraints.push(Constraint::Length(1));
        }
        if !is_sql_tab {
            constraints.push(Constraint::Length(preview_h));
        }
        constraints.push(Constraint::Length(1)); // Pied de page

        let chunks = Layout::vertical(constraints).split(inner);
        let tab_area = chunks[0];
        let body_area = chunks[1];
        let mut next_idx = 2;
        let notice_area = if has_notice {
            let a = chunks[next_idx];
            next_idx += 1;
            Some(a)
        } else {
            None
        };
        let sql_area = if !is_sql_tab {
            let a = chunks[next_idx];
            next_idx += 1;
            Some(a)
        } else {
            None
        };
        let footer_area = chunks[next_idx];

        match &mut active.kind {
            AlterKind::Table(form) => {
                draw_table_tabs(f, form, tab_area);
                match form.tab {
                    TableTab::General => draw_table_general(f, form, body_area),
                    TableTab::Columns => draw_table_columns(f, form, body_area),
                    TableTab::Constraints => draw_table_constraints(f, form, body_area),
                    TableTab::Sql => {
                        draw_sql_box(
                            f,
                            &preview_text,
                            preview_valid,
                            active.sql_scroll,
                            body_area,
                            true,
                        );
                    }
                }
            }
            AlterKind::Column(form) => {
                draw_column_tabs(f, form, tab_area);
                match form.tab {
                    SingleColTab::General => draw_single_column_general(f, form, body_area),
                    SingleColTab::Sql => {
                        draw_sql_box(
                            f,
                            &preview_text,
                            preview_valid,
                            active.sql_scroll,
                            body_area,
                            true,
                        );
                    }
                }
            }
        }

        if let Some(n_area) = notice_area {
            if active.submitting {
                f.render_widget(
                    Paragraph::new(" ⏳ Exécution de la transaction (BEGIN / COMMIT)…")
                        .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            } else if let Some(err) = &active.error {
                f.render_widget(
                    Paragraph::new(format!(" ✗ {err}"))
                        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            }
        }

        if let Some(s_area) = sql_area {
            draw_sql_box(f, &preview_text, preview_valid, active.sql_scroll, s_area, false);
        }

        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );
    }
}

// ---------- Gestion clavier : Table ----------

pub(super) fn handle_table_key(form: &mut AlterTableForm, key: KeyEvent, sql_scroll: &mut usize) {
    // Changement d'onglet universel : Alt+1..4, Alt+←/→, F6
    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Char('1') => {
                form.tab = TableTab::General;
                return;
            }
            KeyCode::Char('2') => {
                form.tab = TableTab::Columns;
                return;
            }
            KeyCode::Char('3') => {
                form.tab = TableTab::Constraints;
                return;
            }
            KeyCode::Char('4') => {
                form.tab = TableTab::Sql;
                return;
            }
            KeyCode::Right => {
                form.tab = form.tab.next();
                return;
            }
            KeyCode::Left => {
                form.tab = form.tab.prev();
                return;
            }
            _ => {}
        }
    }
    if key.code == KeyCode::F(6) {
        form.tab = if key.modifiers.contains(KeyModifiers::SHIFT) {
            form.tab.prev()
        } else {
            form.tab.next()
        };
        return;
    }

    match form.tab {
        TableTab::General => handle_table_general_key(form, key),
        TableTab::Columns => handle_table_columns_key(form, key),
        TableTab::Constraints => handle_table_constraints_key(form, key),
        TableTab::Sql => handle_sql_tab_key(key, sql_scroll),
    }
}

pub(super) fn handle_table_general_key(form: &mut AlterTableForm, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Tab | KeyCode::Down => {
            form.gen_focus = form.gen_focus.next();
            return;
        }
        KeyCode::BackTab | KeyCode::Up => {
            form.gen_focus = form.gen_focus.prev();
            return;
        }
        KeyCode::Char('t') | KeyCode::Char('T') if ctrl => {
            let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
            match form.gen_focus {
                GeneralField::Owner => {
                    let list: Vec<&str> =
                        form.orig.available_roles.iter().map(String::as_str).collect();
                    let next = cycle_suggestion(&form.owner.value(), &list, forward);
                    form.owner.set(&next);
                }
                GeneralField::Schema => {
                    let list: Vec<&str> =
                        form.orig.available_schemas.iter().map(String::as_str).collect();
                    let next = cycle_suggestion(&form.schema.value(), &list, forward);
                    form.schema.set(&next);
                }
                GeneralField::Tablespace => {
                    let list: Vec<&str> =
                        form.orig.available_tablespaces.iter().map(String::as_str).collect();
                    let next = cycle_suggestion(&form.tablespace.value(), &list, forward);
                    form.tablespace.set(&next);
                }
                _ => {}
            }
            return;
        }
        _ => {}
    }

    match form.gen_focus {
        GeneralField::Name => {
            form.name.handle_key(key);
        }
        GeneralField::Owner => {
            form.owner.handle_key(key);
        }
        GeneralField::Schema => {
            form.schema.handle_key(key);
        }
        GeneralField::Tablespace => {
            form.tablespace.handle_key(key);
        }
        GeneralField::Comment => {
            form.comment.handle_key(key);
        }
        GeneralField::Fillfactor => {
            form.fillfactor.handle_key(key);
        }
        GeneralField::Autovacuum => match key.code {
            KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter => form.autovacuum.cycle_next(),
            KeyCode::Left => form.autovacuum.cycle_prev(),
            _ => {}
        },
    }
}

pub(super) fn handle_table_columns_key(form: &mut AlterTableForm, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    // Ctrl+A : ajouter une colonne
    if ctrl && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('A')) {
        form.columns.push(ColumnRowState::new_empty());
        form.col_selected = form.columns.len() - 1;
        form.col_focus = ColTabFocus::Field(ColEditField::Name);
        return;
    }

    // Ctrl+D : basculer suppression (existante) ou retirer (nouvelle)
    if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        toggle_or_remove_column(form);
        return;
    }

    match form.col_focus {
        ColTabFocus::List => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                form.col_selected = form.col_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if form.col_selected + 1 < form.columns.len() {
                    form.col_selected += 1;
                }
            }
            KeyCode::Char('a') => {
                form.columns.push(ColumnRowState::new_empty());
                form.col_selected = form.columns.len() - 1;
                form.col_focus = ColTabFocus::Field(ColEditField::Name);
            }
            KeyCode::Delete | KeyCode::Char('d') => {
                toggle_or_remove_column(form);
            }
            KeyCode::Enter | KeyCode::Tab
                if form.columns.get(form.col_selected).is_some_and(|c| !c.deleted) =>
            {
                form.col_focus = ColTabFocus::Field(ColEditField::Name);
            }
            _ => {}
        },
        ColTabFocus::Field(field) => {
            let Some(col) = form.columns.get_mut(form.col_selected) else {
                form.col_focus = ColTabFocus::List;
                return;
            };
            if col.deleted {
                form.col_focus = ColTabFocus::List;
                return;
            }

            let fields = col.fields();
            let pos = fields.iter().position(|f| *f == field).unwrap_or(0);

            match key.code {
                KeyCode::Enter => {
                    form.col_focus = ColTabFocus::List;
                    return;
                }
                KeyCode::Tab | KeyCode::Down => {
                    if pos + 1 < fields.len() {
                        form.col_focus = ColTabFocus::Field(fields[pos + 1]);
                    } else {
                        form.col_focus = ColTabFocus::List;
                    }
                    return;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    if pos > 0 {
                        form.col_focus = ColTabFocus::Field(fields[pos - 1]);
                    } else {
                        form.col_focus = ColTabFocus::List;
                    }
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T')
                    if ctrl && field == ColEditField::DataType =>
                {
                    let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
                    let next = cycle_suggestion(&col.data_type.value(), COMMON_TYPES, forward);
                    col.data_type.set(&next);
                    return;
                }
                _ => {}
            }

            match field {
                ColEditField::Name => {
                    col.name.handle_key(key);
                }
                ColEditField::DataType => {
                    col.data_type.handle_key(key);
                }
                ColEditField::Using => {
                    col.using_expr.handle_key(key);
                }
                ColEditField::NotNull => {
                    if matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                        col.not_null = !col.not_null;
                    }
                }
                ColEditField::Default => {
                    col.default_expr.handle_key(key);
                }
                ColEditField::Comment => {
                    col.comment.handle_key(key);
                }
            }
        }
    }
}

pub(super) fn toggle_or_remove_column(form: &mut AlterTableForm) {
    let Some(col) = form.columns.get_mut(form.col_selected) else {
        return;
    };
    if col.original.is_some() {
        col.deleted = !col.deleted;
        if col.deleted {
            form.col_focus = ColTabFocus::List;
        }
    } else {
        form.columns.remove(form.col_selected);
        if form.col_selected >= form.columns.len() {
            form.col_selected = form.columns.len().saturating_sub(1);
        }
        form.col_focus = ColTabFocus::List;
    }
}

pub(super) fn handle_table_constraints_key(form: &mut AlterTableForm, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    // Ctrl+A : ajouter une nouvelle contrainte
    if ctrl && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('A')) {
        form.constraints.push(ConstraintRowState::new_empty());
        form.con_selected = form.constraints.len() - 1;
        form.con_focus = ConTabFocus::Field(ConEditField::Kind);
        return;
    }

    // Ctrl+D : basculer suppression ou retirer
    if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        toggle_or_remove_constraint(form);
        return;
    }

    match form.con_focus {
        ConTabFocus::List => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                form.con_selected = form.con_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if form.con_selected + 1 < form.constraints.len() {
                    form.con_selected += 1;
                }
            }
            KeyCode::Char('a') => {
                form.constraints.push(ConstraintRowState::new_empty());
                form.con_selected = form.constraints.len() - 1;
                form.con_focus = ConTabFocus::Field(ConEditField::Kind);
            }
            KeyCode::Delete | KeyCode::Char('d') => {
                toggle_or_remove_constraint(form);
            }
            KeyCode::Enter | KeyCode::Tab
                if form
                    .constraints
                    .get(form.con_selected)
                    .is_some_and(|c| c.original.is_none() && !c.deleted) =>
            {
                form.con_focus = ConTabFocus::Field(ConEditField::Kind);
            }
            _ => {}
        },
        ConTabFocus::Field(field) => {
            let active_cols = form.active_column_names();
            let avail_tables = form.orig.available_tables.clone();
            let Some(con) = form.constraints.get_mut(form.con_selected) else {
                form.con_focus = ConTabFocus::List;
                return;
            };
            if con.original.is_some() || con.deleted {
                form.con_focus = ConTabFocus::List;
                return;
            }

            let fields = con.editable_fields();
            let pos = fields.iter().position(|f| *f == field).unwrap_or(0);

            match key.code {
                KeyCode::Enter => {
                    form.con_focus = ConTabFocus::List;
                    return;
                }
                KeyCode::Tab | KeyCode::Down => {
                    if pos + 1 < fields.len() {
                        form.con_focus = ConTabFocus::Field(fields[pos + 1]);
                    } else {
                        form.con_focus = ConTabFocus::List;
                    }
                    return;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    if pos > 0 {
                        form.con_focus = ConTabFocus::Field(fields[pos - 1]);
                    } else {
                        form.con_focus = ConTabFocus::List;
                    }
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T') if ctrl => {
                    let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
                    match field {
                        ConEditField::Columns => {
                            let list: Vec<&str> = active_cols.iter().map(String::as_str).collect();
                            let next = cycle_csv_suggestion(&con.columns.value(), &list, forward);
                            con.columns.set(&next);
                        }
                        ConEditField::RefTable => {
                            let list: Vec<&str> = avail_tables.iter().map(String::as_str).collect();
                            let next = cycle_suggestion(&con.ref_table.value(), &list, forward);
                            con.ref_table.set(&next);
                        }
                        _ => {}
                    }
                    return;
                }
                _ => {}
            }

            match field {
                ConEditField::Kind => match key.code {
                    KeyCode::Char(' ') | KeyCode::Right => con.kind.cycle_next(),
                    KeyCode::Left => con.kind.cycle_prev(),
                    _ => {}
                },
                ConEditField::Name => {
                    con.name.handle_key(key);
                }
                ConEditField::Columns => {
                    con.columns.handle_key(key);
                }
                ConEditField::CheckExpr => {
                    con.check_expr.handle_key(key);
                }
                ConEditField::RefTable => {
                    con.ref_table.handle_key(key);
                }
                ConEditField::RefColumns => {
                    con.ref_columns.handle_key(key);
                }
                ConEditField::OnDelete => match key.code {
                    KeyCode::Char(' ') | KeyCode::Right => con.on_delete.cycle_next(),
                    KeyCode::Left => con.on_delete.cycle_prev(),
                    _ => {}
                },
                ConEditField::OnUpdate => match key.code {
                    KeyCode::Char(' ') | KeyCode::Right => con.on_update.cycle_next(),
                    KeyCode::Left => con.on_update.cycle_prev(),
                    _ => {}
                },
            }
        }
    }
}

pub(super) fn toggle_or_remove_constraint(form: &mut AlterTableForm) {
    let Some(con) = form.constraints.get_mut(form.con_selected) else {
        return;
    };
    if con.original.is_some() {
        con.deleted = !con.deleted;
    } else {
        form.constraints.remove(form.con_selected);
        if form.con_selected >= form.constraints.len() {
            form.con_selected = form.constraints.len().saturating_sub(1);
        }
    }
    form.con_focus = ConTabFocus::List;
}

// ---------- Gestion clavier : Colonne unique ----------

pub(super) fn handle_column_key(form: &mut AlterColumnForm, key: KeyEvent, sql_scroll: &mut usize) {
    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Char('1') => {
                form.tab = SingleColTab::General;
                return;
            }
            KeyCode::Char('2') => {
                form.tab = SingleColTab::Sql;
                return;
            }
            KeyCode::Left | KeyCode::Right => {
                form.tab = match form.tab {
                    SingleColTab::General => SingleColTab::Sql,
                    SingleColTab::Sql => SingleColTab::General,
                };
                return;
            }
            _ => {}
        }
    }
    if key.code == KeyCode::F(6) {
        form.tab = match form.tab {
            SingleColTab::General => SingleColTab::Sql,
            SingleColTab::Sql => SingleColTab::General,
        };
        return;
    }

    match form.tab {
        SingleColTab::Sql => handle_sql_tab_key(key, sql_scroll),
        SingleColTab::General => {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Tab | KeyCode::Down => {
                    form.focus = form.focus.next();
                    return;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.focus = form.focus.prev();
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T')
                    if ctrl && form.focus == SingleColField::DataType =>
                {
                    let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
                    let next = cycle_suggestion(&form.data_type.value(), COMMON_TYPES, forward);
                    form.data_type.set(&next);
                    return;
                }
                _ => {}
            }

            match form.focus {
                SingleColField::Name => {
                    form.name.handle_key(key);
                }
                SingleColField::DataType => {
                    form.data_type.handle_key(key);
                }
                SingleColField::Using => {
                    form.using_expr.handle_key(key);
                }
                SingleColField::NotNull => {
                    if matches!(
                        key.code,
                        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right | KeyCode::Enter
                    ) {
                        form.not_null = !form.not_null;
                    }
                }
                SingleColField::Default => {
                    form.default_expr.handle_key(key);
                }
                SingleColField::Statistics => {
                    form.statistics.handle_key(key);
                }
                SingleColField::Comment => {
                    form.comment.handle_key(key);
                }
            }
        }
    }
}

pub(super) fn handle_sql_tab_key(key: KeyEvent, sql_scroll: &mut usize) {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => *sql_scroll = sql_scroll.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *sql_scroll = sql_scroll.saturating_add(1),
        KeyCode::Home => *sql_scroll = 0,
        KeyCode::End => *sql_scroll = usize::MAX / 2,
        _ => {}
    }
}
