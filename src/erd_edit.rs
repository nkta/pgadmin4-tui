//! Édition du diagramme ERD et génération du SQL (comme l'outil ERD de pgAdmin4).
//!
//! Les modifications ne touchent jamais la base directement :
//! - elles s'empilent (`edits`) au-dessus du diagramme chargé (`base`) ;
//! - le diagramme affiché est recalculé à chaque changement (`derived`) ;
//! - `g` produit le script SQL des différences (base → diagramme), ouvert dans un onglet ;
//! - `s` produit le SQL complet du diagramme (modèle : types, NOT NULL, PK, FK).
//!
//! Touches (dans la vue ERD) :
//! - `a` nouvelle table, `c` nouvelle colonne, `f` nouvelle relation (clé étrangère),
//! - `x` supprimer (table, colonne ou relation de la table surlignée),
//! - `u` annuler la dernière modification,
//! - `Espace` marquer la table, `v` n'afficher que les tables marquées, `V` tout réafficher.

use std::collections::{BTreeSet, HashMap, HashSet};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::erd::{ErdColumn, ErdDiagram, ErdForeignKey, ErdTable};
use crate::templates::quote_ident;

/// Clé d'une table : (schéma, nom).
pub type TableKey = (String, String);

/// Colonne créée dans le diagramme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewColumn {
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    pub pk: bool,
    /// Suffixe SQL (`DEFAULT …` ou `GENERATED ALWAYS AS IDENTITY`).
    pub extra: Option<String>,
}

/// Une modification du diagramme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErdEdit {
    AddTable {
        table: TableKey,
        with_id: bool,
    },
    AddColumn {
        table: TableKey,
        col: NewColumn,
    },
    AddForeignKey {
        table: TableKey,
        name: String,
        cols: Vec<String>,
        /// Colonne locale à créer (type) si elle n'existe pas encore.
        create_col: Option<String>,
        target: TableKey,
        target_cols: Vec<String>,
    },
    DropTable {
        table: TableKey,
    },
    DropColumn {
        table: TableKey,
        col: String,
    },
    DropForeignKey {
        table: TableKey,
        name: String,
    },
}

impl ErdEdit {
    fn label(&self) -> String {
        match self {
            Self::AddTable { table, .. } => format!("table {} ajoutée", table.1),
            Self::AddColumn { table, col } => format!("colonne {}.{} ajoutée", table.1, col.name),
            Self::AddForeignKey { table, target, .. } => {
                format!("relation {} → {} ajoutée", table.1, target.1)
            }
            Self::DropTable { table } => format!("table {} supprimée", table.1),
            Self::DropColumn { table, col } => format!("colonne {}.{col} supprimée", table.1),
            Self::DropForeignKey { name, .. } => format!("relation {name} supprimée"),
        }
    }
}

fn key_of(t: &ErdTable) -> TableKey {
    (t.schema.clone(), t.name.clone())
}

fn find_table(d: &ErdDiagram, key: &TableKey) -> Option<usize> {
    d.tables.iter().position(|t| t.schema == key.0 && t.name == key.1)
}

/// Applique une modification au diagramme. Erreur lisible si elle est impossible.
pub fn apply_edit(d: &mut ErdDiagram, edit: &ErdEdit) -> Result<(), String> {
    match edit {
        ErdEdit::AddTable { table, with_id } => {
            if table.1.trim().is_empty() {
                return Err("Nom de table vide.".into());
            }
            if find_table(d, table).is_some() {
                return Err(format!(
                    "La table {}.{} existe déjà dans le diagramme.",
                    table.0, table.1
                ));
            }
            let columns = if *with_id {
                vec![ErdColumn {
                    name: "id".into(),
                    data_type: "bigint".into(),
                    not_null: true,
                    is_pk: true,
                    is_fk: false,
                }]
            } else {
                Vec::new()
            };
            d.tables.push(ErdTable {
                oid: 0,
                schema: table.0.clone(),
                name: table.1.clone(),
                columns,
            });
        }
        ErdEdit::AddColumn { table, col } => {
            let ti = find_table(d, table).ok_or("Table introuvable.")?;
            let t = &mut d.tables[ti];
            if col.name.trim().is_empty() || col.data_type.trim().is_empty() {
                return Err("Nom et type de colonne obligatoires.".into());
            }
            if t.columns.iter().any(|c| c.name == col.name) {
                return Err(format!("La colonne « {} » existe déjà.", col.name));
            }
            if col.pk && t.oid != 0 && t.columns.iter().any(|c| c.is_pk) {
                return Err("La table a déjà une clé primaire.".into());
            }
            t.columns.push(ErdColumn {
                name: col.name.clone(),
                data_type: col.data_type.clone(),
                not_null: col.not_null || col.pk,
                is_pk: col.pk,
                is_fk: false,
            });
        }
        ErdEdit::AddForeignKey { table, name, cols, create_col, target, target_cols } => {
            let from = find_table(d, table).ok_or("Table introuvable.")?;
            let to = find_table(d, target).ok_or("Table cible introuvable.")?;
            if cols.is_empty() || cols.len() != target_cols.len() {
                return Err("Les colonnes locales et cibles doivent être en même nombre.".into());
            }
            if d.foreign_keys.iter().any(|fk| fk.from_table == from && &fk.name == name) {
                return Err(format!("La relation « {name} » existe déjà."));
            }
            for tc in target_cols {
                if !d.tables[to].columns.iter().any(|c| &c.name == tc) {
                    return Err(format!("Colonne cible « {tc} » introuvable dans {}.", target.1));
                }
            }
            if let Some(ty) = create_col {
                if d.tables[from].columns.iter().any(|c| c.name == cols[0]) {
                    return Err(format!("La colonne « {} » existe déjà.", cols[0]));
                }
                d.tables[from].columns.push(ErdColumn {
                    name: cols[0].clone(),
                    data_type: ty.clone(),
                    not_null: false,
                    is_pk: false,
                    is_fk: true,
                });
            }
            for c in cols {
                let Some(col) = d.tables[from].columns.iter_mut().find(|x| &x.name == c) else {
                    return Err(format!("Colonne locale « {c} » introuvable."));
                };
                col.is_fk = true;
            }
            let fcols: Vec<&ErdColumn> = cols
                .iter()
                .filter_map(|c| d.tables[from].columns.iter().find(|x| &x.name == c))
                .collect();
            let pk: BTreeSet<&str> = d.tables[from]
                .columns
                .iter()
                .filter(|c| c.is_pk)
                .map(|c| c.name.as_str())
                .collect();
            let local: BTreeSet<&str> = cols.iter().map(String::as_str).collect();
            let fk = ErdForeignKey {
                name: name.clone(),
                from_table: from,
                to_table: to,
                from_cols: cols.clone(),
                to_cols: target_cols.clone(),
                is_nullable: fcols.iter().any(|c| !c.not_null),
                is_unique: !pk.is_empty() && pk == local,
            };
            d.foreign_keys.push(fk);
        }
        ErdEdit::DropTable { table } => {
            let ti = find_table(d, table).ok_or("Table introuvable.")?;
            d.tables.remove(ti);
            d.foreign_keys.retain(|fk| fk.from_table != ti && fk.to_table != ti);
            for fk in &mut d.foreign_keys {
                if fk.from_table > ti {
                    fk.from_table -= 1;
                }
                if fk.to_table > ti {
                    fk.to_table -= 1;
                }
            }
            refresh_fk_flags(d);
        }
        ErdEdit::DropColumn { table, col } => {
            let ti = find_table(d, table).ok_or("Table introuvable.")?;
            let before = d.tables[ti].columns.len();
            d.tables[ti].columns.retain(|c| &c.name != col);
            if d.tables[ti].columns.len() == before {
                return Err(format!("Colonne « {col} » introuvable."));
            }
            d.foreign_keys.retain(|fk| {
                !(fk.from_table == ti && fk.from_cols.contains(col)
                    || fk.to_table == ti && fk.to_cols.contains(col))
            });
            refresh_fk_flags(d);
        }
        ErdEdit::DropForeignKey { table, name } => {
            let ti = find_table(d, table).ok_or("Table introuvable.")?;
            let before = d.foreign_keys.len();
            d.foreign_keys.retain(|fk| !(fk.from_table == ti && &fk.name == name));
            if d.foreign_keys.len() == before {
                return Err(format!("Relation « {name} » introuvable."));
            }
            refresh_fk_flags(d);
        }
    }
    Ok(())
}

fn refresh_fk_flags(d: &mut ErdDiagram) {
    let mut fk_cols: HashSet<(usize, String)> = HashSet::new();
    for fk in &d.foreign_keys {
        for c in &fk.from_cols {
            fk_cols.insert((fk.from_table, c.clone()));
        }
    }
    for (ti, t) in d.tables.iter_mut().enumerate() {
        for c in &mut t.columns {
            c.is_fk = fk_cols.contains(&(ti, c.name.clone()));
        }
    }
}

/// Garde seulement les tables `keep` (et les relations entre elles).
pub fn filter_tables(d: &ErdDiagram, keep: &HashSet<TableKey>) -> ErdDiagram {
    let mut map: HashMap<usize, usize> = HashMap::new();
    let mut tables = Vec::new();
    for (i, t) in d.tables.iter().enumerate() {
        if keep.contains(&key_of(t)) {
            map.insert(i, tables.len());
            tables.push(t.clone());
        }
    }
    let foreign_keys = d
        .foreign_keys
        .iter()
        .filter_map(|fk| {
            Some(ErdForeignKey {
                from_table: *map.get(&fk.from_table)?,
                to_table: *map.get(&fk.to_table)?,
                ..fk.clone()
            })
        })
        .collect();
    ErdDiagram { tables, foreign_keys, ..d.clone() }
}

fn fq(t: &TableKey) -> String {
    format!("{}.{}", quote_ident(&t.0), quote_ident(&t.1))
}

fn idents(cols: &[String]) -> String {
    cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ")
}

fn column_sql(c: &ErdColumn, extra: Option<&String>) -> String {
    let mut s = format!("{} {}", quote_ident(&c.name), c.data_type);
    if let Some(e) = extra {
        s.push(' ');
        s.push_str(e);
    }
    if c.not_null {
        s.push_str(" NOT NULL");
    }
    s
}

fn create_table_sql(t: &ErdTable, extras: &HashMap<(TableKey, String), String>) -> String {
    let key = key_of(t);
    let mut lines: Vec<String> = t
        .columns
        .iter()
        .map(|c| format!("    {}", column_sql(c, extras.get(&(key.clone(), c.name.clone())))))
        .collect();
    let pk: Vec<String> = t.columns.iter().filter(|c| c.is_pk).map(|c| c.name.clone()).collect();
    if !pk.is_empty() {
        lines.push(format!("    PRIMARY KEY ({})", idents(&pk)));
    }
    format!("CREATE TABLE {} (\n{}\n);", fq(&key), lines.join(",\n"))
}

fn fk_sql(d: &ErdDiagram, fk: &ErdForeignKey) -> String {
    let from = key_of(&d.tables[fk.from_table]);
    let to = key_of(&d.tables[fk.to_table]);
    format!(
        "ALTER TABLE {}\n    ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({});",
        fq(&from),
        quote_ident(&fk.name),
        idents(&fk.from_cols),
        fq(&to),
        idents(&fk.to_cols)
    )
}

/// SQL complet du diagramme : `CREATE TABLE` puis clés étrangères.
pub fn full_sql(d: &ErdDiagram, extras: &HashMap<(TableKey, String), String>) -> String {
    let mut out = format!(
        "-- SQL généré depuis le diagramme ERD ({} / {})\n-- Modèle : types, NOT NULL, clés primaires et étrangères.\n\n",
        d.server, d.db
    );
    for t in &d.tables {
        out.push_str(&create_table_sql(t, extras));
        out.push_str("\n\n");
    }
    for fk in &d.foreign_keys {
        out.push_str(&fk_sql(d, fk));
        out.push_str("\n\n");
    }
    out.trim_end().to_string() + "\n"
}

/// Script des différences entre le diagramme chargé et le diagramme modifié.
pub fn diff_sql(
    base: &ErdDiagram,
    cur: &ErdDiagram,
    extras: &HashMap<(TableKey, String), String>,
) -> String {
    let base_keys: HashSet<TableKey> = base.tables.iter().map(key_of).collect();
    let cur_keys: HashSet<TableKey> = cur.tables.iter().map(key_of).collect();
    let fk_id =
        |d: &ErdDiagram, fk: &ErdForeignKey| (key_of(&d.tables[fk.from_table]), fk.name.clone());
    let base_fks: HashSet<(TableKey, String)> =
        base.foreign_keys.iter().map(|f| fk_id(base, f)).collect();
    let cur_fks: HashSet<(TableKey, String)> =
        cur.foreign_keys.iter().map(|f| fk_id(cur, f)).collect();

    let mut sections: Vec<(&str, Vec<String>)> = Vec::new();
    // 1. Relations supprimées (sauf celles d'une table supprimée : DROP TABLE s'en charge).
    let drop_fks: Vec<String> = base
        .foreign_keys
        .iter()
        .filter(|f| {
            !cur_fks.contains(&fk_id(base, f))
                && cur_keys.contains(&key_of(&base.tables[f.from_table]))
        })
        .map(|f| {
            format!(
                "ALTER TABLE {} DROP CONSTRAINT {};",
                fq(&key_of(&base.tables[f.from_table])),
                quote_ident(&f.name)
            )
        })
        .collect();
    sections.push(("Suppression des relations", drop_fks));
    // 2. Colonnes supprimées et ajoutées sur les tables existantes.
    let mut drop_cols = Vec::new();
    let mut add_cols = Vec::new();
    for t in &cur.tables {
        let key = key_of(t);
        let Some(bt) = base.tables.iter().find(|b| key_of(b) == key) else { continue };
        for bc in &bt.columns {
            if !t.columns.iter().any(|c| c.name == bc.name) {
                drop_cols.push(format!(
                    "ALTER TABLE {} DROP COLUMN {};",
                    fq(&key),
                    quote_ident(&bc.name)
                ));
            }
        }
        let mut new_pk = Vec::new();
        for c in &t.columns {
            if !bt.columns.iter().any(|b| b.name == c.name) {
                add_cols.push(format!(
                    "ALTER TABLE {} ADD COLUMN {};",
                    fq(&key),
                    column_sql(c, extras.get(&(key.clone(), c.name.clone())))
                ));
                if c.is_pk {
                    new_pk.push(c.name.clone());
                }
            }
        }
        if !new_pk.is_empty() {
            add_cols.push(format!(
                "ALTER TABLE {} ADD PRIMARY KEY ({});",
                fq(&key),
                idents(&new_pk)
            ));
        }
    }
    sections.push(("Suppression de colonnes", drop_cols));
    // 3. Tables supprimées.
    let drop_tables: Vec<String> = base
        .tables
        .iter()
        .filter(|t| !cur_keys.contains(&key_of(t)))
        .map(|t| format!("DROP TABLE {};", fq(&key_of(t))))
        .collect();
    sections.push(("Suppression de tables", drop_tables));
    // 4. Nouvelles tables.
    let create: Vec<String> = cur
        .tables
        .iter()
        .filter(|t| !base_keys.contains(&key_of(t)))
        .map(|t| create_table_sql(t, extras))
        .collect();
    sections.push(("Nouvelles tables", create));
    sections.push(("Nouvelles colonnes", add_cols));
    // 5. Nouvelles relations.
    let add_fks: Vec<String> = cur
        .foreign_keys
        .iter()
        .filter(|f| !base_fks.contains(&fk_id(cur, f)))
        .map(|f| fk_sql(cur, f))
        .collect();
    sections.push(("Nouvelles relations", add_fks));

    let mut out = format!(
        "-- Modifications du diagramme ERD ({} / {})\n-- Vérifier puis exécuter (F5). Ctrl+K : transaction manuelle.\n",
        base.server, base.db
    );
    let mut any = false;
    for (title, stmts) in sections {
        if stmts.is_empty() {
            continue;
        }
        any = true;
        out.push_str(&format!("\n-- === {title} ===\n"));
        for s in stmts {
            out.push_str(&s);
            out.push('\n');
        }
    }
    if !any {
        out.push_str("-- Aucune modification.\n");
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Petits formulaires
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum FieldValue {
    Text(String),
    Bool(bool),
    Choice(Vec<String>, usize),
}

#[derive(Debug, Clone)]
pub struct Field {
    pub label: &'static str,
    pub value: FieldValue,
    pub hint: &'static str,
}

impl Field {
    fn text(label: &'static str, v: impl Into<String>, hint: &'static str) -> Self {
        Self { label, value: FieldValue::Text(v.into()), hint }
    }
    fn bool(label: &'static str, v: bool) -> Self {
        Self { label, value: FieldValue::Bool(v), hint: "Espace : oui / non" }
    }
    fn choice(label: &'static str, items: Vec<String>, idx: usize, hint: &'static str) -> Self {
        Self { label, value: FieldValue::Choice(items, idx), hint }
    }
    fn as_text(&self) -> String {
        match &self.value {
            FieldValue::Text(s) => s.trim().to_string(),
            FieldValue::Bool(b) => b.to_string(),
            FieldValue::Choice(items, i) => items.get(*i).cloned().unwrap_or_default(),
        }
    }
    fn as_bool(&self) -> bool {
        matches!(self.value, FieldValue::Bool(true))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormKind {
    Table,
    Column,
    ForeignKey,
    Drop,
}

#[derive(Debug, Clone)]
pub struct ErdForm {
    pub kind: FormKind,
    pub table: Option<TableKey>,
    pub fields: Vec<Field>,
    pub cursor: usize,
    pub error: Option<String>,
}

impl ErdForm {
    fn title(&self) -> String {
        let t = self.table.as_ref().map(|t| t.1.as_str()).unwrap_or("");
        match self.kind {
            FormKind::Table => " Nouvelle table ".into(),
            FormKind::Column => format!(" Nouvelle colonne dans {t} "),
            FormKind::ForeignKey => format!(" Nouvelle relation depuis {t} "),
            FormKind::Drop => format!(" Supprimer (table {t}) "),
        }
    }
}

/// Résultat d'une touche pour la partie édition.
pub enum EditOutcome {
    /// Touche non gérée : laisser la vue ERD la traiter.
    NotHandled,
    /// Touche consommée ; message éventuel pour la barre d'état.
    Handled(Option<String>),
    /// Le diagramme a changé : recalculer la mise en page.
    Changed(String),
    /// Ouvrir un onglet avec ce SQL.
    Sql { title: String, content: String },
}

/// État d'édition attaché au panneau ERD.
#[derive(Debug, Default)]
pub struct ErdEditor {
    pub base: Option<ErdDiagram>,
    pub edits: Vec<ErdEdit>,
    pub extras: HashMap<(TableKey, String), String>,
    pub marked: HashSet<TableKey>,
    pub only_marked: bool,
    pub form: Option<ErdForm>,
}

impl ErdEditor {
    pub fn reset(&mut self, base: ErdDiagram) {
        *self = Self { base: Some(base), ..Self::default() };
    }

    /// Diagramme modifié complet (sans filtre).
    pub fn current(&self) -> Option<ErdDiagram> {
        let mut d = self.base.clone()?;
        for e in &self.edits {
            let _ = apply_edit(&mut d, e);
        }
        Some(d)
    }

    /// Diagramme à afficher (filtré si `only_marked`).
    pub fn displayed(&self) -> Option<ErdDiagram> {
        let d = self.current()?;
        if self.only_marked && !self.marked.is_empty() {
            Some(filter_tables(&d, &self.marked))
        } else {
            Some(d)
        }
    }

    /// Tables et colonnes nouvelles (pour la couleur).
    pub fn new_items(&self) -> (HashSet<TableKey>, HashSet<(TableKey, String)>) {
        let (Some(base), Some(cur)) = (self.base.as_ref(), self.current()) else {
            return Default::default();
        };
        let mut tables = HashSet::new();
        let mut cols = HashSet::new();
        for t in &cur.tables {
            let key = key_of(t);
            match base.tables.iter().find(|b| key_of(b) == key) {
                None => {
                    tables.insert(key.clone());
                }
                Some(bt) => {
                    for c in &t.columns {
                        if !bt.columns.iter().any(|b| b.name == c.name) {
                            cols.insert((key.clone(), c.name.clone()));
                        }
                    }
                }
            }
        }
        (tables, cols)
    }

    pub fn is_dirty(&self) -> bool {
        !self.edits.is_empty()
    }

    fn push(&mut self, edit: ErdEdit) -> Result<String, String> {
        let mut d = self.current().ok_or("Aucun diagramme.")?;
        apply_edit(&mut d, &edit)?;
        let label = edit.label();
        self.edits.push(edit);
        Ok(format!(
            "{label} · {} modification(s) · g : SQL des modifications · u : annuler",
            self.edits.len()
        ))
    }

    /// Touches d'édition. `selected` = table surlignée dans la vue.
    pub fn on_key(&mut self, key: KeyEvent, selected: Option<TableKey>) -> EditOutcome {
        if self.form.is_some() {
            return self.on_form_key(key);
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            || key.modifiers.contains(KeyModifiers::ALT)
        {
            return EditOutcome::NotHandled;
        }
        let Some(cur) = self.current() else {
            return EditOutcome::NotHandled;
        };
        match key.code {
            KeyCode::Char('a') => {
                let schema =
                    selected.as_ref().map(|s| s.0.clone()).unwrap_or_else(|| default_schema(&cur));
                self.form = Some(ErdForm {
                    kind: FormKind::Table,
                    table: None,
                    fields: vec![
                        Field::text("Nom", "", "nom de la nouvelle table"),
                        Field::text("Schéma", schema, ""),
                        Field::bool("Colonne id (identity, clé primaire)", true),
                    ],
                    cursor: 0,
                    error: None,
                });
                EditOutcome::Handled(None)
            }
            KeyCode::Char('c') => {
                let Some(t) = selected else {
                    return EditOutcome::Handled(Some("Aucune table surlignée.".into()));
                };
                self.form = Some(ErdForm {
                    kind: FormKind::Column,
                    table: Some(t),
                    fields: vec![
                        Field::text("Nom", "", ""),
                        Field::text("Type", "text", "ex. integer, varchar(100), timestamptz"),
                        Field::bool("NOT NULL", false),
                        Field::bool("Clé primaire", false),
                        Field::text("Défaut", "", "expression SQL, ex. now() (vide = aucun)"),
                    ],
                    cursor: 0,
                    error: None,
                });
                EditOutcome::Handled(None)
            }
            KeyCode::Char('f') => {
                let Some(t) = selected else {
                    return EditOutcome::Handled(Some("Aucune table surlignée.".into()));
                };
                let targets: Vec<String> =
                    cur.tables.iter().map(|x| format!("{}.{}", x.schema, x.name)).collect();
                let Some(ti) = find_table(&cur, &t) else { return EditOutcome::Handled(None) };
                let mut cols: Vec<String> = vec!["(nouvelle colonne <cible>_id)".into()];
                cols.extend(cur.tables[ti].columns.iter().map(|c| c.name.clone()));
                let first_other = cur.tables.iter().position(|x| key_of(x) != t).unwrap_or(0);
                self.form = Some(ErdForm {
                    kind: FormKind::ForeignKey,
                    table: Some(t),
                    fields: vec![
                        Field::choice("Table référencée", targets, first_other, "←/→ choisir"),
                        Field::choice("Colonne locale", cols, 0, "←/→ choisir"),
                        Field::text("Nom (vide = automatique)", "", ""),
                    ],
                    cursor: 0,
                    error: None,
                });
                EditOutcome::Handled(None)
            }
            KeyCode::Char('x') => {
                let Some(t) = selected else {
                    return EditOutcome::Handled(Some("Aucune table surlignée.".into()));
                };
                let Some(ti) = find_table(&cur, &t) else { return EditOutcome::Handled(None) };
                let mut items = vec![format!("la table {}", t.1)];
                items.extend(cur.tables[ti].columns.iter().map(|c| format!("colonne {}", c.name)));
                items.extend(
                    cur.foreign_keys
                        .iter()
                        .filter(|f| f.from_table == ti)
                        .map(|f| format!("relation {}", f.name)),
                );
                self.form = Some(ErdForm {
                    kind: FormKind::Drop,
                    table: Some(t),
                    fields: vec![Field::choice(
                        "Supprimer",
                        items,
                        0,
                        "←/→ choisir · Entrée : supprimer",
                    )],
                    cursor: 0,
                    error: None,
                });
                EditOutcome::Handled(None)
            }
            KeyCode::Char('u') => match self.edits.pop() {
                Some(e) => EditOutcome::Changed(format!(
                    "Annulé : {} · reste {}",
                    e.label(),
                    self.edits.len()
                )),
                None => EditOutcome::Handled(Some("Aucune modification à annuler.".into())),
            },
            KeyCode::Char('g') => {
                let base = self.base.as_ref().expect("base");
                EditOutcome::Sql {
                    title: format!("ERD SQL modifs · {}", base.short_name()),
                    content: diff_sql(base, &cur, &self.extras),
                }
            }
            KeyCode::Char('s') => {
                let d = self.displayed().unwrap_or(cur);
                EditOutcome::Sql {
                    title: format!("ERD SQL · {}", d.short_name()),
                    content: full_sql(&d, &self.extras),
                }
            }
            KeyCode::Char(' ') => {
                let Some(t) = selected else { return EditOutcome::Handled(None) };
                let msg = if self.marked.remove(&t) {
                    format!("{} démarquée", t.1)
                } else {
                    let m = format!("{} marquée", t.1);
                    self.marked.insert(t);
                    m
                };
                EditOutcome::Changed(format!(
                    "{msg} · {} marquée(s) · v : n'afficher qu'elles",
                    self.marked.len()
                ))
            }
            KeyCode::Char('v') => {
                if self.marked.is_empty() {
                    return EditOutcome::Handled(Some(
                        "Aucune table marquée (Espace pour marquer).".into(),
                    ));
                }
                self.only_marked = true;
                EditOutcome::Changed(format!(
                    "Affichage limité à {} table(s) marquée(s) · V : tout afficher",
                    self.marked.len()
                ))
            }
            KeyCode::Char('V') => {
                self.only_marked = false;
                EditOutcome::Changed("Toutes les tables sont affichées.".into())
            }
            _ => EditOutcome::NotHandled,
        }
    }

    fn on_form_key(&mut self, key: KeyEvent) -> EditOutcome {
        let form = self.form.as_mut().expect("form");
        let n = form.fields.len();
        match key.code {
            KeyCode::Esc => {
                self.form = None;
                return EditOutcome::Handled(Some("Annulé.".into()));
            }
            KeyCode::Up | KeyCode::BackTab => form.cursor = (form.cursor + n - 1) % n,
            KeyCode::Down | KeyCode::Tab => form.cursor = (form.cursor + 1) % n,
            KeyCode::Enter => return self.submit(),
            code => {
                let field = &mut form.fields[form.cursor];
                match (&mut field.value, code) {
                    (FieldValue::Text(s), KeyCode::Char('u'))
                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        s.clear()
                    }
                    (FieldValue::Text(s), KeyCode::Char(c)) => s.push(c),
                    (FieldValue::Text(s), KeyCode::Backspace) => {
                        s.pop();
                    }
                    (FieldValue::Bool(b), KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) => {
                        *b = !*b
                    }
                    (FieldValue::Choice(items, i), KeyCode::Right | KeyCode::Char(' '))
                        if !items.is_empty() =>
                    {
                        *i = (*i + 1) % items.len()
                    }
                    (FieldValue::Choice(items, i), KeyCode::Left) if !items.is_empty() => {
                        *i = (*i + items.len() - 1) % items.len()
                    }
                    _ => {}
                }
            }
        }
        EditOutcome::Handled(None)
    }

    fn submit(&mut self) -> EditOutcome {
        let form = self.form.clone().expect("form");
        let f = &form.fields;
        let edit = match form.kind {
            FormKind::Table => Ok(ErdEdit::AddTable {
                table: (f[1].as_text(), f[0].as_text()),
                with_id: f[2].as_bool(),
            }),
            FormKind::Column => {
                let table = form.table.clone().expect("table");
                let default = f[4].as_text();
                let col = NewColumn {
                    name: f[0].as_text(),
                    data_type: f[1].as_text(),
                    not_null: f[2].as_bool(),
                    pk: f[3].as_bool(),
                    extra: (!default.is_empty()).then(|| format!("DEFAULT {default}")),
                };
                Ok(ErdEdit::AddColumn { table, col })
            }
            FormKind::ForeignKey => self.fk_edit(&form),
            FormKind::Drop => {
                let table = form.table.clone().expect("table");
                let choice = f[0].as_text();
                if choice.starts_with("la table ") {
                    Ok(ErdEdit::DropTable { table })
                } else if let Some(c) = choice.strip_prefix("colonne ") {
                    Ok(ErdEdit::DropColumn { table, col: c.to_string() })
                } else if let Some(r) = choice.strip_prefix("relation ") {
                    Ok(ErdEdit::DropForeignKey { table, name: r.to_string() })
                } else {
                    Err("Rien à supprimer.".to_string())
                }
            }
        };
        let extra = match &edit {
            Ok(ErdEdit::AddTable { table, with_id: true }) => Some((
                (table.clone(), "id".to_string()),
                "GENERATED ALWAYS AS IDENTITY".to_string(),
            )),
            Ok(ErdEdit::AddColumn { table, col }) => {
                col.extra.clone().map(|e| ((table.clone(), col.name.clone()), e))
            }
            _ => None,
        };
        match edit.and_then(|e| self.push(e)) {
            Ok(msg) => {
                if let Some((k, v)) = extra {
                    self.extras.insert(k, v);
                }
                self.form = None;
                EditOutcome::Changed(msg)
            }
            Err(e) => {
                if let Some(form) = self.form.as_mut() {
                    form.error = Some(e);
                }
                EditOutcome::Handled(None)
            }
        }
    }

    fn fk_edit(&self, form: &ErdForm) -> Result<ErdEdit, String> {
        let cur = self.current().ok_or("Aucun diagramme.")?;
        let table = form.table.clone().ok_or("Aucune table.")?;
        let FieldValue::Choice(_, ti) = form.fields[0].value else {
            return Err("Table cible ?".into());
        };
        let target_t = cur.tables.get(ti).ok_or("Table cible introuvable.")?;
        let target = key_of(target_t);
        let target_cols: Vec<String> =
            target_t.columns.iter().filter(|c| c.is_pk).map(|c| c.name.clone()).collect();
        if target_cols.is_empty() {
            return Err(format!(
                "{} n'a pas de clé primaire : impossible de la référencer.",
                target.1
            ));
        }
        let FieldValue::Choice(ref cols, ci) = form.fields[1].value else {
            return Err("Colonne ?".into());
        };
        let (cols, create_col) = if ci == 0 {
            if target_cols.len() > 1 {
                return Err("Clé primaire composite : choisir une colonne locale existante.".into());
            }
            let ty = target_t
                .columns
                .iter()
                .find(|c| c.is_pk)
                .map(|c| c.data_type.clone())
                .unwrap_or_default();
            let ty = match ty.as_str() {
                "serial" => "integer".to_string(),
                "bigserial" => "bigint".to_string(),
                _ => ty,
            };
            (vec![format!("{}_{}", target.1, target_cols[0])], Some(ty))
        } else {
            if target_cols.len() > 1 {
                return Err("Clé primaire composite : non gérée depuis le diagramme.".into());
            }
            (vec![cols[ci].clone()], None)
        };
        let name = match form.fields[2].as_text() {
            n if n.is_empty() => format!("{}_{}_fkey", table.1, cols.join("_")),
            n => n,
        };
        Ok(ErdEdit::AddForeignKey { table, name, cols, create_col, target, target_cols })
    }

    /// Ligne d'état ajoutée sous le diagramme.
    pub fn status_line(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.edits.is_empty() {
            parts
                .push(format!("✎ {} modification(s) non appliquée(s) (g : SQL)", self.edits.len()));
        }
        if !self.marked.is_empty() {
            parts.push(format!(
                "{} marquée(s){}",
                self.marked.len(),
                if self.only_marked { ", filtre actif" } else { "" }
            ));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

fn default_schema(d: &ErdDiagram) -> String {
    match &d.scope {
        crate::erd::ErdScope::Schema { schema } | crate::erd::ErdScope::Table { schema, .. } => {
            schema.clone()
        }
    }
}

/// Dessine le formulaire au centre de la zone.
pub fn draw_form(f: &mut Frame, form: &ErdForm, area: Rect) {
    let w = 72.min(area.width);
    let h = (form.fields.len() as u16 * 2 + 5).min(area.height);
    let popup = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Green))
        .title(form.title())
        .title_bottom(
            Line::from(" ↑↓ champ · Entrée : valider · Échap : annuler ")
                .style(Style::default().fg(Color::Gray)),
        );
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    let mut lines = Vec::new();
    for (i, field) in form.fields.iter().enumerate() {
        let active = i == form.cursor;
        let label_style = if active {
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green)
        };
        let value = match &field.value {
            FieldValue::Text(s) => {
                if active {
                    format!("{s}▏")
                } else {
                    s.clone()
                }
            }
            FieldValue::Bool(b) => if *b { "☑ oui" } else { "☐ non" }.to_string(),
            FieldValue::Choice(items, idx) => {
                format!("◂ {} ▸", items.get(*idx).map(String::as_str).unwrap_or(""))
            }
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", field.label), label_style),
            Span::raw(" "),
            Span::styled(value, Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        ]));
        lines.push(if active && !field.hint.is_empty() {
            Line::styled(format!("   {}", field.hint), Style::default().fg(Color::DarkGray))
        } else {
            Line::default()
        });
    }
    if let Some(e) = &form.error {
        lines.push(Line::styled(
            format!(" ⚠ {e}"),
            Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
        ));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erd::ErdScope;

    fn c(name: &str, ty: &str, pk: bool) -> ErdColumn {
        ErdColumn { name: name.into(), data_type: ty.into(), not_null: pk, is_pk: pk, is_fk: false }
    }

    fn base() -> ErdDiagram {
        ErdDiagram {
            server: "local".into(),
            db: "demo".into(),
            scope: ErdScope::Schema { schema: "ventes".into() },
            tables: vec![
                ErdTable {
                    oid: 1,
                    schema: "ventes".into(),
                    name: "clients".into(),
                    columns: vec![c("id", "integer", true), c("nom", "text", false)],
                },
                ErdTable {
                    oid: 2,
                    schema: "ventes".into(),
                    name: "commandes".into(),
                    columns: vec![c("id", "integer", true), c("client_id", "integer", false)],
                },
            ],
            foreign_keys: vec![ErdForeignKey {
                name: "commandes_client_id_fkey".into(),
                from_table: 1,
                to_table: 0,
                from_cols: vec!["client_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: true,
                is_unique: false,
            }],
        }
    }

    fn k(t: &str) -> TableKey {
        ("ventes".into(), t.into())
    }

    #[test]
    fn modifications_et_sql_des_differences() {
        let mut ed = ErdEditor::default();
        ed.reset(base());
        ed.push(ErdEdit::AddTable { table: k("produits"), with_id: true }).unwrap();
        ed.extras.insert((k("produits"), "id".into()), "GENERATED ALWAYS AS IDENTITY".into());
        ed.push(ErdEdit::AddColumn {
            table: k("produits"),
            col: NewColumn {
                name: "libellé".into(),
                data_type: "text".into(),
                not_null: true,
                pk: false,
                extra: None,
            },
        })
        .unwrap();
        ed.push(ErdEdit::AddColumn {
            table: k("clients"),
            col: NewColumn {
                name: "ville".into(),
                data_type: "text".into(),
                not_null: false,
                pk: false,
                extra: None,
            },
        })
        .unwrap();
        ed.push(ErdEdit::AddForeignKey {
            table: k("commandes"),
            name: "commandes_produits_id_fkey".into(),
            cols: vec!["produits_id".into()],
            create_col: Some("bigint".into()),
            target: k("produits"),
            target_cols: vec!["id".into()],
        })
        .unwrap();
        ed.push(ErdEdit::DropForeignKey {
            table: k("commandes"),
            name: "commandes_client_id_fkey".into(),
        })
        .unwrap();
        // Erreurs lisibles.
        assert!(
            ed.push(ErdEdit::AddTable { table: k("clients"), with_id: false })
                .unwrap_err()
                .contains("existe déjà")
        );
        assert!(
            ed.push(ErdEdit::AddColumn {
                table: k("clients"),
                col: NewColumn {
                    name: "x".into(),
                    data_type: "int".into(),
                    not_null: false,
                    pk: true,
                    extra: None
                }
            })
            .unwrap_err()
            .contains("clé primaire")
        );
        let cur = ed.current().unwrap();
        assert_eq!(cur.tables.len(), 3);
        assert!(cur.tables[1].columns.iter().any(|c| c.name == "produits_id" && c.is_fk));
        assert!(!cur.tables[1].columns.iter().any(|c| c.name == "client_id" && c.is_fk));
        let (nt, nc) = ed.new_items();
        assert!(nt.contains(&k("produits")));
        assert!(nc.contains(&(k("clients"), "ville".into())));
        let sql = diff_sql(ed.base.as_ref().unwrap(), &cur, &ed.extras);
        let expected = [
            "ALTER TABLE ventes.commandes DROP CONSTRAINT commandes_client_id_fkey;",
            "CREATE TABLE ventes.produits (\n    id bigint GENERATED ALWAYS AS IDENTITY NOT NULL,\n    \"libellé\" text NOT NULL,\n    PRIMARY KEY (id)\n);",
            "ALTER TABLE ventes.clients ADD COLUMN ville text;",
            "ALTER TABLE ventes.commandes ADD COLUMN produits_id bigint;",
            "ALTER TABLE ventes.commandes\n    ADD CONSTRAINT commandes_produits_id_fkey FOREIGN KEY (produits_id) REFERENCES ventes.produits (id);",
        ];
        let mut pos = 0;
        for e in expected {
            let p =
                sql[pos..].find(e).unwrap_or_else(|| panic!("absent ou mal ordonné : {e}\n{sql}"));
            pos += p + e.len();
        }
        // Annuler : la relation supprimée revient.
        ed.edits.pop();
        assert_eq!(ed.current().unwrap().foreign_keys.len(), 2);
    }

    #[test]
    fn suppression_table_et_filtre() {
        let mut ed = ErdEditor::default();
        ed.reset(base());
        ed.push(ErdEdit::DropTable { table: k("clients") }).unwrap();
        let cur = ed.current().unwrap();
        assert_eq!(cur.tables.len(), 1);
        assert!(cur.foreign_keys.is_empty());
        assert!(!cur.tables[0].columns[1].is_fk);
        let sql = diff_sql(ed.base.as_ref().unwrap(), &cur, &ed.extras);
        // La relation de commandes → clients doit tomber avant la table.
        let d = sql
            .find("ALTER TABLE ventes.commandes DROP CONSTRAINT commandes_client_id_fkey;")
            .unwrap();
        let t = sql.find("DROP TABLE ventes.clients;").unwrap();
        assert!(d < t);
        // Filtre : une seule table marquée, la relation disparaît.
        let only = filter_tables(&base(), &HashSet::from([k("commandes")]));
        assert_eq!(only.tables.len(), 1);
        assert!(only.foreign_keys.is_empty());
        let full = full_sql(&base(), &HashMap::new());
        assert!(full.contains("CREATE TABLE ventes.clients (\n    id integer NOT NULL,\n    nom text,\n    PRIMARY KEY (id)\n);"));
        assert!(full.contains("REFERENCES ventes.clients (id);"));
    }

    #[test]
    fn formulaire_relation() {
        let mut ed = ErdEditor::default();
        ed.reset(base());
        // Relation depuis « clients » : la cible par défaut est la 1re autre table (commandes).
        assert!(matches!(
            ed.on_key(KeyEvent::from(KeyCode::Char('f')), Some(k("clients"))),
            EditOutcome::Handled(_)
        ));
        let out = ed.on_key(KeyEvent::from(KeyCode::Enter), None);
        assert!(matches!(out, EditOutcome::Changed(_)));
        let cur = ed.current().unwrap();
        let fk = cur.foreign_keys.last().unwrap();
        assert_eq!(fk.name, "clients_commandes_id_fkey");
        assert_eq!(fk.from_cols, ["commandes_id"]);
        assert!(
            cur.tables[0]
                .columns
                .iter()
                .any(|c| c.name == "commandes_id" && c.data_type == "integer")
        );
    }
}
