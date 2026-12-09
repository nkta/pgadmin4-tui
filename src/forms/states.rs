//! États des six types de formulaires.

use super::*;

// ---------- États des 6 types de formulaires ----------

#[derive(Debug, Clone)]
pub(super) struct ColumnDraft {
    pub(super) name: TextInput,
    pub(super) data_type: TextInput,
    pub(super) not_null: bool,
    pub(super) primary_key: bool,
    pub(super) default_expr: TextInput,
}

impl ColumnDraft {
    pub(super) fn empty() -> Self {
        Self {
            name: TextInput::default(),
            data_type: TextInput::default(),
            not_null: false,
            primary_key: false,
            default_expr: TextInput::default(),
        }
    }

    pub(super) fn is_completely_empty(&self) -> bool {
        self.name.trimmed().is_empty()
            && self.data_type.trimmed().is_empty()
            && self.default_expr.trimmed().is_empty()
            && !self.not_null
            && !self.primary_key
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColSubField {
    Name,
    DataType,
    NotNull,
    PrimaryKey,
    DefaultExpr,
}

impl ColSubField {
    pub(super) const ALL: [ColSubField; 5] = [
        ColSubField::Name,
        ColSubField::DataType,
        ColSubField::NotNull,
        ColSubField::PrimaryKey,
        ColSubField::DefaultExpr,
    ];

    pub(super) fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TableFocus {
    Name,
    Comment,
    Column(usize, ColSubField),
}

pub(super) struct CreateTableForm {
    pub(super) schema: String,
    pub(super) name: TextInput,
    pub(super) comment: TextInput,
    pub(super) columns: Vec<ColumnDraft>,
    pub(super) focus: TableFocus,
    pub(super) col_scroll: usize,
}

impl CreateTableForm {
    pub(super) fn new(schema: String) -> Self {
        Self {
            schema,
            name: TextInput::default(),
            comment: TextInput::default(),
            columns: vec![ColumnDraft::empty()],
            focus: TableFocus::Name,
            col_scroll: 0,
        }
    }

    pub(super) fn build_spec(&self, strict: bool) -> std::result::Result<CreateTableSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom de la table est obligatoire.".into());
        }
        let mut specs = Vec::new();
        let mut seen = HashSet::new();
        for (i, c) in self.columns.iter().enumerate() {
            if c.is_completely_empty() {
                continue;
            }
            let cname = c.name.trimmed();
            let dtype = c.data_type.trimmed();
            if cname.is_empty() {
                if strict {
                    return Err(format!("La colonne #{} doit avoir un nom.", i + 1));
                }
                continue;
            }
            if dtype.is_empty() {
                if strict {
                    return Err(format!("La colonne « {cname} » doit avoir un type."));
                }
                continue;
            }
            if strict && !seen.insert(cname.clone()) {
                return Err(format!("Nom de colonne en double : « {cname} »."));
            }
            let default_expr = {
                let d = c.default_expr.trimmed();
                if d.is_empty() { None } else { Some(d) }
            };
            specs.push(ColumnSpec {
                name: cname,
                data_type: dtype,
                not_null: c.not_null,
                default_expr,
                primary_key: c.primary_key,
            });
        }
        let comment = {
            let s = self.comment.trimmed();
            if s.is_empty() { None } else { Some(s) }
        };
        Ok(CreateTableSpec { schema: self.schema.clone(), name, columns: specs, comment })
    }

    pub(super) fn move_next(&mut self) {
        self.focus = match self.focus {
            TableFocus::Name => TableFocus::Comment,
            TableFocus::Comment => {
                if self.columns.is_empty() {
                    TableFocus::Name
                } else {
                    TableFocus::Column(0, ColSubField::Name)
                }
            }
            TableFocus::Column(row, sub) => {
                let next_sub = sub.idx() + 1;
                if next_sub < ColSubField::ALL.len() {
                    TableFocus::Column(row, ColSubField::ALL[next_sub])
                } else if row + 1 < self.columns.len() {
                    TableFocus::Column(row + 1, ColSubField::Name)
                } else {
                    TableFocus::Name
                }
            }
        };
    }

    pub(super) fn move_prev(&mut self) {
        self.focus = match self.focus {
            TableFocus::Name => {
                if self.columns.is_empty() {
                    TableFocus::Comment
                } else {
                    TableFocus::Column(self.columns.len() - 1, ColSubField::DefaultExpr)
                }
            }
            TableFocus::Comment => TableFocus::Name,
            TableFocus::Column(row, sub) => {
                let cur = sub.idx();
                if cur > 0 {
                    TableFocus::Column(row, ColSubField::ALL[cur - 1])
                } else if row > 0 {
                    TableFocus::Column(row - 1, ColSubField::DefaultExpr)
                } else {
                    TableFocus::Comment
                }
            }
        };
    }

    pub(super) fn move_vertical(&mut self, down: bool) {
        self.focus = match (self.focus, down) {
            (TableFocus::Name, true) => TableFocus::Comment,
            (TableFocus::Name, false) => TableFocus::Name,
            (TableFocus::Comment, false) => TableFocus::Name,
            (TableFocus::Comment, true) => {
                if self.columns.is_empty() {
                    TableFocus::Comment
                } else {
                    TableFocus::Column(0, ColSubField::Name)
                }
            }
            (TableFocus::Column(0, _), false) => TableFocus::Comment,
            (TableFocus::Column(row, sub), false) => TableFocus::Column(row - 1, sub),
            (TableFocus::Column(row, sub), true) => {
                if row + 1 < self.columns.len() {
                    TableFocus::Column(row + 1, sub)
                } else {
                    TableFocus::Column(row, sub)
                }
            }
        };
    }

    pub(super) fn add_column(&mut self) {
        self.columns.push(ColumnDraft::empty());
        let idx = self.columns.len() - 1;
        self.focus = TableFocus::Column(idx, ColSubField::Name);
    }

    pub(super) fn remove_current_column(&mut self) {
        if let TableFocus::Column(row, _) = self.focus
            && row < self.columns.len()
        {
            self.columns.remove(row);
            if self.columns.is_empty() {
                self.focus = TableFocus::Comment;
            } else {
                self.focus = TableFocus::Column(row.min(self.columns.len() - 1), ColSubField::Name);
            }
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.add_column();
                    return true;
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    self.remove_current_column();
                    return true;
                }
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    if let TableFocus::Column(row, ColSubField::DataType) = self.focus
                        && let Some(c) = self.columns.get_mut(row)
                    {
                        let next = cycle_suggestion(&c.data_type.value(), COMMON_TYPES, true);
                        c.data_type.set(&next);
                        return true;
                    }
                }
                _ => {}
            }
        }
        if key.modifiers.contains(KeyModifiers::ALT)
            && let TableFocus::Column(row, ColSubField::DataType) = self.focus
            && let Some(c) = self.columns.get_mut(row)
        {
            match key.code {
                KeyCode::Right | KeyCode::Down => {
                    let next = cycle_suggestion(&c.data_type.value(), COMMON_TYPES, true);
                    c.data_type.set(&next);
                    return true;
                }
                KeyCode::Left | KeyCode::Up => {
                    let prev = cycle_suggestion(&c.data_type.value(), COMMON_TYPES, false);
                    c.data_type.set(&prev);
                    return true;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::Tab => {
                self.move_next();
                return true;
            }
            KeyCode::BackTab => {
                self.move_prev();
                return true;
            }
            KeyCode::Down => {
                self.move_vertical(true);
                return true;
            }
            KeyCode::Up => {
                self.move_vertical(false);
                return true;
            }
            KeyCode::Enter => {
                match self.focus {
                    TableFocus::Column(row, ColSubField::NotNull) => {
                        if let Some(c) = self.columns.get_mut(row) {
                            c.not_null = !c.not_null;
                        }
                    }
                    TableFocus::Column(row, ColSubField::PrimaryKey) => {
                        if let Some(c) = self.columns.get_mut(row) {
                            c.primary_key = !c.primary_key;
                        }
                    }
                    TableFocus::Column(row, ColSubField::DefaultExpr)
                        if row + 1 == self.columns.len() =>
                    {
                        self.add_column();
                    }
                    _ => self.move_next(),
                }
                return true;
            }
            _ => {}
        }

        match self.focus {
            TableFocus::Name => self.name.handle_key(key),
            TableFocus::Comment => self.comment.handle_key(key),
            TableFocus::Column(row, sub) => {
                let Some(col) = self.columns.get_mut(row) else {
                    return false;
                };
                match sub {
                    ColSubField::Name => col.name.handle_key(key),
                    ColSubField::DataType => col.data_type.handle_key(key),
                    ColSubField::DefaultExpr => col.default_expr.handle_key(key),
                    ColSubField::NotNull => {
                        if key.code == KeyCode::Char(' ') {
                            col.not_null = !col.not_null;
                            true
                        } else {
                            false
                        }
                    }
                    ColSubField::PrimaryKey => {
                        if key.code == KeyCode::Char(' ') {
                            col.primary_key = !col.primary_key;
                            true
                        } else {
                            false
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AddColField {
    Name,
    DataType,
    NotNull,
    DefaultExpr,
    Comment,
}

impl AddColField {
    pub(super) const ALL: [AddColField; 5] = [
        AddColField::Name,
        AddColField::DataType,
        AddColField::NotNull,
        AddColField::DefaultExpr,
        AddColField::Comment,
    ];

    pub(super) fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

pub(super) struct AddColumnForm {
    pub(super) schema: String,
    pub(super) table: String,
    pub(super) name: TextInput,
    pub(super) data_type: TextInput,
    pub(super) not_null: bool,
    pub(super) default_expr: TextInput,
    pub(super) comment: TextInput,
    pub(super) focus: AddColField,
}

impl AddColumnForm {
    pub(super) fn new(schema: String, table: String) -> Self {
        Self {
            schema,
            table,
            name: TextInput::default(),
            data_type: TextInput::default(),
            not_null: false,
            default_expr: TextInput::default(),
            comment: TextInput::default(),
            focus: AddColField::Name,
        }
    }

    pub(super) fn build_spec(&self) -> std::result::Result<AddColumnSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom de la colonne est obligatoire.".into());
        }
        let data_type = self.data_type.trimmed();
        if data_type.is_empty() {
            return Err("Le type de la colonne est obligatoire.".into());
        }
        let default_expr = {
            let d = self.default_expr.trimmed();
            if d.is_empty() { None } else { Some(d) }
        };
        let comment = {
            let c = self.comment.trimmed();
            if c.is_empty() { None } else { Some(c) }
        };
        Ok(AddColumnSpec {
            schema: self.schema.clone(),
            table: self.table.clone(),
            name,
            data_type,
            not_null: self.not_null,
            default_expr,
            comment,
        })
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        if self.focus == AddColField::DataType {
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
            {
                let next = cycle_suggestion(&self.data_type.value(), COMMON_TYPES, true);
                self.data_type.set(&next);
                return true;
            }
            if key.modifiers.contains(KeyModifiers::ALT) {
                match key.code {
                    KeyCode::Right | KeyCode::Down => {
                        let next = cycle_suggestion(&self.data_type.value(), COMMON_TYPES, true);
                        self.data_type.set(&next);
                        return true;
                    }
                    KeyCode::Left | KeyCode::Up => {
                        let prev = cycle_suggestion(&self.data_type.value(), COMMON_TYPES, false);
                        self.data_type.set(&prev);
                        return true;
                    }
                    _ => {}
                }
            }
        }
        match key.code {
            KeyCode::Tab | KeyCode::Down => {
                self.focus = AddColField::ALL[(self.focus.idx() + 1) % AddColField::ALL.len()];
                return true;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus = AddColField::ALL
                    [(self.focus.idx() + AddColField::ALL.len() - 1) % AddColField::ALL.len()];
                return true;
            }
            KeyCode::Enter => {
                if self.focus == AddColField::NotNull {
                    self.not_null = !self.not_null;
                } else {
                    self.focus = AddColField::ALL[(self.focus.idx() + 1) % AddColField::ALL.len()];
                }
                return true;
            }
            _ => {}
        }
        match self.focus {
            AddColField::Name => self.name.handle_key(key),
            AddColField::DataType => self.data_type.handle_key(key),
            AddColField::NotNull => {
                if key.code == KeyCode::Char(' ') {
                    self.not_null = !self.not_null;
                    true
                } else {
                    false
                }
            }
            AddColField::DefaultExpr => self.default_expr.handle_key(key),
            AddColField::Comment => self.comment.handle_key(key),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SchemaField {
    Name,
    Owner,
    Comment,
}

impl SchemaField {
    pub(super) const ALL: [SchemaField; 3] =
        [SchemaField::Name, SchemaField::Owner, SchemaField::Comment];
    pub(super) fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

pub(super) struct CreateSchemaForm {
    pub(super) name: TextInput,
    pub(super) owner: TextInput,
    pub(super) owner_hint: String,
    pub(super) comment: TextInput,
    pub(super) focus: SchemaField,
}

impl CreateSchemaForm {
    pub(super) fn new(owner_hint: String) -> Self {
        Self {
            name: TextInput::default(),
            owner: TextInput::default(),
            owner_hint,
            comment: TextInput::default(),
            focus: SchemaField::Name,
        }
    }

    pub(super) fn build_spec(&self) -> std::result::Result<CreateSchemaSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom du schéma est obligatoire.".into());
        }
        let owner = {
            let o = self.owner.trimmed();
            if o.is_empty() { None } else { Some(o) }
        };
        let comment = {
            let c = self.comment.trimmed();
            if c.is_empty() { None } else { Some(c) }
        };
        Ok(CreateSchemaSpec { name, owner, comment })
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => {
                self.focus = SchemaField::ALL[(self.focus.idx() + 1) % SchemaField::ALL.len()];
                return true;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus = SchemaField::ALL
                    [(self.focus.idx() + SchemaField::ALL.len() - 1) % SchemaField::ALL.len()];
                return true;
            }
            _ => {}
        }
        match self.focus {
            SchemaField::Name => self.name.handle_key(key),
            SchemaField::Owner => self.owner.handle_key(key),
            SchemaField::Comment => self.comment.handle_key(key),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DbField {
    Name,
    Owner,
    Encoding,
    Template,
}

impl DbField {
    pub(super) const ALL: [DbField; 4] =
        [DbField::Name, DbField::Owner, DbField::Encoding, DbField::Template];
    pub(super) fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

pub(super) struct CreateDatabaseForm {
    pub(super) name: TextInput,
    pub(super) owner: TextInput,
    pub(super) owner_hint: String,
    pub(super) encoding: TextInput,
    pub(super) template: TextInput,
    pub(super) focus: DbField,
}

impl CreateDatabaseForm {
    pub(super) fn new(owner_hint: String) -> Self {
        Self {
            name: TextInput::default(),
            owner: TextInput::default(),
            owner_hint,
            encoding: TextInput::new("UTF8"),
            template: TextInput::default(),
            focus: DbField::Name,
        }
    }

    pub(super) fn build_spec(&self) -> std::result::Result<CreateDatabaseSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom de la base est obligatoire.".into());
        }
        let owner = {
            let o = self.owner.trimmed();
            if o.is_empty() { None } else { Some(o) }
        };
        let encoding = {
            let e = self.encoding.trimmed();
            if e.is_empty() { None } else { Some(e) }
        };
        let template = {
            let t = self.template.trimmed();
            if t.is_empty() { None } else { Some(t) }
        };
        Ok(CreateDatabaseSpec { name, owner, encoding, template })
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        let cycle_dir = if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
        {
            Some(true)
        } else if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Right | KeyCode::Down => Some(true),
                KeyCode::Left | KeyCode::Up => Some(false),
                _ => None,
            }
        } else {
            None
        };
        if let Some(fwd) = cycle_dir {
            match self.focus {
                DbField::Encoding => {
                    let next = cycle_suggestion(&self.encoding.value(), COMMON_ENCODINGS, fwd);
                    self.encoding.set(&next);
                    return true;
                }
                DbField::Template => {
                    let next = cycle_suggestion(&self.template.value(), COMMON_TEMPLATES, fwd);
                    self.template.set(&next);
                    return true;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => {
                self.focus = DbField::ALL[(self.focus.idx() + 1) % DbField::ALL.len()];
                return true;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus =
                    DbField::ALL[(self.focus.idx() + DbField::ALL.len() - 1) % DbField::ALL.len()];
                return true;
            }
            _ => {}
        }
        match self.focus {
            DbField::Name => self.name.handle_key(key),
            DbField::Owner => self.owner.handle_key(key),
            DbField::Encoding => self.encoding.handle_key(key),
            DbField::Template => self.template.handle_key(key),
        }
    }
}

/// Cible d'un formulaire de renommage (`F2`).
#[derive(Debug, Clone)]
pub enum RenameTarget {
    Table { schema: String, old_name: String },
    Column { schema: String, table: String, old_name: String },
    Schema { old_name: String },
}

impl RenameTarget {
    pub(super) fn old_name(&self) -> &str {
        match self {
            RenameTarget::Table { old_name, .. }
            | RenameTarget::Column { old_name, .. }
            | RenameTarget::Schema { old_name } => old_name,
        }
    }

    pub(super) fn title(&self) -> String {
        match self {
            RenameTarget::Table { schema, old_name } => {
                format!(" Renommer la table {schema}.{old_name} ")
            }
            RenameTarget::Column { schema, table, old_name } => {
                format!(" Renommer la colonne {schema}.{table}.{old_name} ")
            }
            RenameTarget::Schema { old_name } => format!(" Renommer le schéma {old_name} "),
        }
    }
}

pub(super) struct RenameForm {
    pub(super) target: RenameTarget,
    pub(super) new_name: TextInput,
}

impl RenameForm {
    pub(super) fn new(target: RenameTarget) -> Self {
        let initial = target.old_name().to_string();
        Self { target, new_name: TextInput::new(&initial) }
    }

    pub(super) fn build_spec(&self) -> std::result::Result<RenameSpec, String> {
        let new_name = self.new_name.trimmed();
        if new_name.is_empty() {
            return Err("Le nouveau nom est obligatoire.".into());
        }
        if new_name == self.target.old_name() {
            return Err("Le nouveau nom est identique au nom actuel.".into());
        }
        Ok(match &self.target {
            RenameTarget::Table { schema, old_name } => {
                RenameSpec::Table { schema: schema.clone(), old_name: old_name.clone(), new_name }
            }
            RenameTarget::Column { schema, table, old_name } => RenameSpec::Column {
                schema: schema.clone(),
                table: table.clone(),
                old_name: old_name.clone(),
                new_name,
            },
            RenameTarget::Schema { old_name } => {
                RenameSpec::Schema { old_name: old_name.clone(), new_name }
            }
        })
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        self.new_name.handle_key(key)
    }
}

/// Cible d'un formulaire de suppression (`Suppr`).
#[derive(Debug, Clone)]
pub enum DropTarget {
    Table {
        schema: String,
        name: String,
    },
    View {
        schema: String,
        name: String,
    },
    MatView {
        schema: String,
        name: String,
    },
    Column {
        schema: String,
        table: String,
        name: String,
    },
    Index {
        schema: String,
        name: String,
    },
    Schema {
        name: String,
    },
    Function {
        schema: String,
        name: String,
        args: String,
        is_procedure: bool,
    },
    Sequence {
        schema: String,
        name: String,
    },
    /// Autre objet : `sql` = `DROP …` sans `CASCADE` ni `;`.
    Raw {
        label: &'static str,
        name: String,
        display: String,
        sql: String,
        cascade_ok: bool,
    },
}

impl DropTarget {
    /// Nom exact que l'utilisateur doit saisir pour confirmer la suppression.
    pub fn expected_name(&self) -> &str {
        match self {
            DropTarget::Table { name, .. }
            | DropTarget::View { name, .. }
            | DropTarget::MatView { name, .. }
            | DropTarget::Column { name, .. }
            | DropTarget::Index { name, .. }
            | DropTarget::Schema { name }
            | DropTarget::Function { name, .. }
            | DropTarget::Sequence { name, .. }
            | DropTarget::Raw { name, .. } => name,
        }
    }

    pub(super) fn kind_label(&self) -> &'static str {
        match self {
            DropTarget::Table { .. } => "Table",
            DropTarget::View { .. } => "Vue",
            DropTarget::MatView { .. } => "Vue matérialisée",
            DropTarget::Column { .. } => "Colonne",
            DropTarget::Index { .. } => "Index",
            DropTarget::Schema { .. } => "Schéma",
            DropTarget::Function { is_procedure: true, .. } => "Procédure",
            DropTarget::Function { is_procedure: false, .. } => "Fonction",
            DropTarget::Sequence { .. } => "Séquence",
            DropTarget::Raw { label, .. } => label,
        }
    }

    pub(super) fn display_object(&self) -> String {
        match self {
            DropTarget::Table { schema, name }
            | DropTarget::View { schema, name }
            | DropTarget::MatView { schema, name }
            | DropTarget::Index { schema, name }
            | DropTarget::Sequence { schema, name } => format!("{schema}.{name}"),
            DropTarget::Column { schema, table, name } => format!("{schema}.{table}.{name}"),
            DropTarget::Schema { name } => name.clone(),
            DropTarget::Function { schema, name, args, .. } => format!("{schema}.{name}{args}"),
            DropTarget::Raw { display, .. } => display.clone(),
        }
    }

    pub(super) fn to_spec(&self, cascade: bool) -> DropSpec {
        match self {
            DropTarget::Table { schema, name } => {
                DropSpec::Table { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::View { schema, name } => {
                DropSpec::View { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::MatView { schema, name } => {
                DropSpec::MatView { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::Column { schema, table, name } => DropSpec::Column {
                schema: schema.clone(),
                table: table.clone(),
                name: name.clone(),
                cascade,
            },
            DropTarget::Index { schema, name } => {
                DropSpec::Index { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::Schema { name } => DropSpec::Schema { name: name.clone(), cascade },
            DropTarget::Function { schema, name, args, is_procedure } => DropSpec::Function {
                schema: schema.clone(),
                name: name.clone(),
                args: args.clone(),
                is_procedure: *is_procedure,
                cascade,
            },
            DropTarget::Sequence { schema, name } => {
                DropSpec::Sequence { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::Raw { sql, cascade_ok, .. } => {
                DropSpec::Raw { sql: sql.clone(), cascade: cascade && *cascade_ok }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DropFocus {
    Cascade,
    Confirm,
}

pub(super) struct DropForm {
    pub(super) target: DropTarget,
    pub(super) cascade: bool,
    pub(super) confirm: TextInput,
    pub(super) focus: DropFocus,
}

impl DropForm {
    pub(super) fn new(target: DropTarget) -> Self {
        Self { target, cascade: false, confirm: TextInput::default(), focus: DropFocus::Confirm }
    }

    pub(super) fn is_confirmed(&self) -> bool {
        self.confirm.value() == self.target.expected_name()
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                self.focus = match self.focus {
                    DropFocus::Cascade => DropFocus::Confirm,
                    DropFocus::Confirm => DropFocus::Cascade,
                };
                return true;
            }
            KeyCode::Enter if self.focus == DropFocus::Cascade => {
                self.cascade = !self.cascade;
                return true;
            }
            _ => {}
        }
        match self.focus {
            DropFocus::Cascade => {
                if key.code == KeyCode::Char(' ') {
                    self.cascade = !self.cascade;
                    true
                } else {
                    false
                }
            }
            DropFocus::Confirm => self.confirm.handle_key(key),
        }
    }
}

pub(super) enum FormKind {
    CreateTable(CreateTableForm),
    AddColumn(AddColumnForm),
    CreateSchema(CreateSchemaForm),
    CreateDatabase(CreateDatabaseForm),
    Rename(RenameForm),
    Drop(DropForm),
}

pub(super) struct ActiveForm {
    pub(super) server: usize,
    pub(super) db: String,
    pub(super) version_num: u32,
    pub(super) refresh_parent: NodeKey,
    pub(super) expand_schema_first: Option<NodeKey>,
    pub(super) kind: FormKind,
    pub(super) error: Option<String>,
    pub(super) submitting: bool,
    pub(super) sql_scroll: u16,
}
