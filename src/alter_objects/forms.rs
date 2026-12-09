//! Formulaires TUI par type d'objet (fonction, vue, vue matérialisée, séquence, index).

use super::*;

// ============================================================================
//  Formulaires TUI par type d'objet
// ============================================================================

pub(super) fn new_code_textarea(content: &str, placeholder: &str) -> TextArea<'static> {
    let mut ta = if content.is_empty() {
        TextArea::default()
    } else {
        TextArea::from(content.split('\n').map(str::to_string).collect::<Vec<_>>())
    };
    ta.set_placeholder_text(placeholder);
    ta.set_cursor_line_style(Style::default().add_modifier(Modifier::UNDERLINED));
    ta
}

pub(super) fn textarea_text(ta: &TextArea<'_>) -> String {
    ta.lines().join("\n")
}

// ---------- Formulaire Fonction / Procédure ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FuncTab {
    General,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FuncGeneralField {
    Name,
    Schema,
    Owner,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FuncCodeField {
    Language,
    Volatility,
    Strict,
    SecurityDefiner,
    Parallel,
    Cost,
    Rows,
    SetParams,
    Body,
}

pub(super) struct FunctionForm {
    pub(super) orig: FunctionProps,
    pub(super) tab: FuncTab,
    pub(super) gen_focus: FuncGeneralField,
    pub(super) code_focus: FuncCodeField,
    pub(super) name: TextInput,
    pub(super) schema: TextInput,
    pub(super) owner: TextInput,
    pub(super) comment: TextInput,
    pub(super) language: TextInput,
    pub(super) volatility: Volatility,
    pub(super) is_strict: bool,
    pub(super) security_definer: bool,
    pub(super) parallel: ParallelMode,
    pub(super) cost: TextInput,
    pub(super) rows: TextInput,
    pub(super) set_params: TextInput,
    pub(super) body: TextArea<'static>,
}

impl FunctionForm {
    pub(super) fn from_props(orig: FunctionProps) -> Self {
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let comment = TextInput::new(&orig.comment);
        let language = TextInput::new(&orig.language);
        let cost = TextInput::new(&orig.cost);
        let rows = TextInput::new(&orig.rows);
        let set_params = TextInput::new(&format_set_params(&orig.set_params));
        let body = new_code_textarea(&orig.body, "Corps de la fonction / procédure…");
        let volatility = orig.volatility;
        let is_strict = orig.is_strict;
        let security_definer = orig.security_definer;
        let parallel = orig.parallel;
        Self {
            orig,
            tab: FuncTab::General,
            gen_focus: FuncGeneralField::Name,
            code_focus: FuncCodeField::Body,
            name,
            schema,
            owner,
            comment,
            language,
            volatility,
            is_strict,
            security_definer,
            parallel,
            cost,
            rows,
            set_params,
            body,
        }
    }

    pub(super) fn code_fields(&self) -> Vec<FuncCodeField> {
        if self.orig.is_procedure() {
            vec![
                FuncCodeField::Language,
                FuncCodeField::SecurityDefiner,
                FuncCodeField::SetParams,
                FuncCodeField::Body,
            ]
        } else {
            let mut v = vec![
                FuncCodeField::Language,
                FuncCodeField::Volatility,
                FuncCodeField::Strict,
                FuncCodeField::SecurityDefiner,
                FuncCodeField::Parallel,
                FuncCodeField::Cost,
            ];
            if self.orig.returns_set {
                v.push(FuncCodeField::Rows);
            }
            v.push(FuncCodeField::SetParams);
            v.push(FuncCodeField::Body);
            v
        }
    }

    pub(super) fn is_in_textarea(&self) -> bool {
        self.tab == FuncTab::Code && self.code_focus == FuncCodeField::Body
    }

    pub(super) fn to_edit(&self) -> FunctionEdit {
        FunctionEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            language: self.language.value().to_string(),
            body: textarea_text(&self.body),
            volatility: self.volatility,
            is_strict: self.is_strict,
            security_definer: self.security_definer,
            parallel: self.parallel,
            cost: self.cost.value().to_string(),
            rows: self.rows.value().to_string(),
            set_params_raw: self.set_params.value().to_string(),
        }
    }

    pub(super) fn move_focus(&mut self, forward: bool) {
        match self.tab {
            FuncTab::General => {
                let fields = [
                    FuncGeneralField::Name,
                    FuncGeneralField::Schema,
                    FuncGeneralField::Owner,
                    FuncGeneralField::Comment,
                ];
                let idx = fields.iter().position(|f| *f == self.gen_focus).unwrap_or(0);
                let next = if forward {
                    (idx + 1) % fields.len()
                } else {
                    (idx + fields.len() - 1) % fields.len()
                };
                self.gen_focus = fields[next];
            }
            FuncTab::Code => {
                let fields = self.code_fields();
                let idx = fields.iter().position(|f| *f == self.code_focus).unwrap_or(0);
                let next = if forward {
                    (idx + 1) % fields.len()
                } else {
                    (idx + fields.len() - 1) % fields.len()
                };
                self.code_focus = fields[next];
            }
        }
    }

    pub(super) fn active_suggestion_list<'a>(
        &self,
        catalogs: &'a AlterCatalogs,
    ) -> Option<(&'static str, &'a [String], String)> {
        match (self.tab, self.gen_focus, self.code_focus) {
            (FuncTab::General, FuncGeneralField::Schema, _) if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            (FuncTab::General, FuncGeneralField::Owner, _) if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            (FuncTab::Code, _, FuncCodeField::Language) if !catalogs.languages.is_empty() => {
                Some(("Langages", &catalogs.languages, self.language.value()))
            }
            _ => None,
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        // Changement d'onglet rapide : Alt+1 / Alt+2 / F6
        if (alt && key.code == KeyCode::Char('1'))
            || (key.code == KeyCode::F(6) && self.tab == FuncTab::Code)
        {
            self.tab = FuncTab::General;
            return false;
        }
        if (alt && key.code == KeyCode::Char('2'))
            || (key.code == KeyCode::F(6) && self.tab == FuncTab::General)
        {
            self.tab = FuncTab::Code;
            return false;
        }

        // Navigation entre champs via Tab / BackTab (y compris pour sortir du TextArea)
        if key.code == KeyCode::Tab {
            self.move_focus(true);
            return false;
        }
        if key.code == KeyCode::BackTab {
            self.move_focus(false);
            return false;
        }

        // Si on est dans le TextArea du corps, lui transmettre toutes les autres touches
        if self.is_in_textarea() {
            self.body.input(key);
            return true;
        }

        // Navigation verticale hors TextArea
        if !alt && !ctrl && key.code == KeyCode::Down {
            self.move_focus(true);
            return false;
        }
        if !alt && !ctrl && key.code == KeyCode::Up {
            self.move_focus(false);
            return false;
        }

        // Cycle de suggestions via Ctrl+T ou Alt+←/→
        let cycle_dir = if (ctrl && matches!(key.code, KeyCode::Char('t' | 'T')))
            || (alt && key.code == KeyCode::Right)
        {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.tab {
            FuncTab::General => match self.gen_focus {
                FuncGeneralField::Name => self.name.handle_key(key),
                FuncGeneralField::Schema => {
                    if let Some(fwd) = cycle_dir {
                        cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                    } else {
                        self.schema.handle_key(key)
                    }
                }
                FuncGeneralField::Owner => {
                    if let Some(fwd) = cycle_dir {
                        cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                    } else {
                        self.owner.handle_key(key)
                    }
                }
                FuncGeneralField::Comment => self.comment.handle_key(key),
            },
            FuncTab::Code => match self.code_focus {
                FuncCodeField::Language => {
                    if let Some(fwd) = cycle_dir {
                        cycle_input_suggestion(&mut self.language, &catalogs.languages, fwd)
                    } else {
                        self.language.handle_key(key)
                    }
                }
                FuncCodeField::Volatility => {
                    if let Some(fwd) = cycle_dir {
                        self.volatility = self.volatility.cycle(fwd);
                        true
                    } else if matches!(
                        key.code,
                        KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter
                    ) {
                        self.volatility = self.volatility.cycle(true);
                        true
                    } else if key.code == KeyCode::Left {
                        self.volatility = self.volatility.cycle(false);
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::Strict => {
                    if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                        self.is_strict = !self.is_strict;
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::SecurityDefiner => {
                    if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                        self.security_definer = !self.security_definer;
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::Parallel => {
                    if let Some(fwd) = cycle_dir {
                        self.parallel = self.parallel.cycle(fwd);
                        true
                    } else if matches!(
                        key.code,
                        KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter
                    ) {
                        self.parallel = self.parallel.cycle(true);
                        true
                    } else if key.code == KeyCode::Left {
                        self.parallel = self.parallel.cycle(false);
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::Cost => self.cost.handle_key(key),
                FuncCodeField::Rows => self.rows.handle_key(key),
                FuncCodeField::SetParams => self.set_params.handle_key(key),
                FuncCodeField::Body => unreachable!(),
            },
        }
    }
}

// ---------- Formulaire Vue ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewTab {
    General,
    Definition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewField {
    Name,
    Schema,
    Owner,
    SecurityBarrier,
    CheckOption,
    Comment,
}

pub(super) struct ViewForm {
    pub(super) orig: ViewProps,
    pub(super) tab: ViewTab,
    pub(super) focus: ViewField,
    pub(super) name: TextInput,
    pub(super) schema: TextInput,
    pub(super) owner: TextInput,
    pub(super) security_barrier: bool,
    pub(super) check_option: CheckOption,
    pub(super) comment: TextInput,
    pub(super) definition: TextArea<'static>,
}

impl ViewForm {
    pub(super) fn from_props(orig: ViewProps) -> Self {
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let security_barrier = orig.security_barrier;
        let check_option = orig.check_option;
        let comment = TextInput::new(&orig.comment);
        let definition = new_code_textarea(&orig.definition, "SELECT …");
        Self {
            orig,
            tab: ViewTab::General,
            focus: ViewField::Name,
            name,
            schema,
            owner,
            security_barrier,
            check_option,
            comment,
            definition,
        }
    }

    pub(super) fn is_in_textarea(&self) -> bool {
        self.tab == ViewTab::Definition
    }

    pub(super) fn to_edit(&self) -> ViewEdit {
        ViewEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            definition: textarea_text(&self.definition),
            security_barrier: self.security_barrier,
            check_option: self.check_option,
        }
    }

    pub(super) fn move_focus(&mut self, forward: bool) {
        let fields = [
            ViewField::Name,
            ViewField::Schema,
            ViewField::Owner,
            ViewField::SecurityBarrier,
            ViewField::CheckOption,
            ViewField::Comment,
        ];
        let idx = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if forward {
            (idx + 1) % fields.len()
        } else {
            (idx + fields.len() - 1) % fields.len()
        };
        self.focus = fields[next];
    }

    pub(super) fn active_suggestion_list<'a>(
        &self,
        catalogs: &'a AlterCatalogs,
    ) -> Option<(&'static str, &'a [String], String)> {
        if self.tab != ViewTab::General {
            return None;
        }
        match self.focus {
            ViewField::Schema if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            ViewField::Owner if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            _ => None,
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        if (alt && key.code == KeyCode::Char('1'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::Definition)
        {
            self.tab = ViewTab::General;
            return false;
        }
        if (alt && key.code == KeyCode::Char('2'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::General)
        {
            self.tab = ViewTab::Definition;
            return false;
        }

        if self.tab == ViewTab::Definition {
            if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
                self.tab = ViewTab::General;
                return false;
            }
            self.definition.input(key);
            return true;
        }

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if (ctrl && matches!(key.code, KeyCode::Char('t' | 'T')))
            || (alt && key.code == KeyCode::Right)
        {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.focus {
            ViewField::Name => self.name.handle_key(key),
            ViewField::Schema => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                } else {
                    self.schema.handle_key(key)
                }
            }
            ViewField::Owner => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                } else {
                    self.owner.handle_key(key)
                }
            }
            ViewField::SecurityBarrier => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                    self.security_barrier = !self.security_barrier;
                    true
                } else {
                    false
                }
            }
            ViewField::CheckOption => {
                if let Some(fwd) = cycle_dir {
                    self.check_option = self.check_option.cycle(fwd);
                    true
                } else if matches!(key.code, KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter) {
                    self.check_option = self.check_option.cycle(true);
                    true
                } else if key.code == KeyCode::Left {
                    self.check_option = self.check_option.cycle(false);
                    true
                } else {
                    false
                }
            }
            ViewField::Comment => self.comment.handle_key(key),
        }
    }
}

// ---------- Formulaire Vue matérialisée ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MatViewField {
    Name,
    Schema,
    Owner,
    Tablespace,
    Comment,
}

pub(super) struct MatViewForm {
    pub(super) orig: MatViewProps,
    pub(super) tab: ViewTab,
    pub(super) focus: MatViewField,
    pub(super) name: TextInput,
    pub(super) schema: TextInput,
    pub(super) owner: TextInput,
    pub(super) tablespace: TextInput,
    pub(super) comment: TextInput,
    pub(super) definition: TextArea<'static>,
    /// Double confirmation requise lorsque la définition change (`DROP + CREATE`).
    pub(super) drop_create_armed: bool,
}

impl MatViewForm {
    pub(super) fn from_props(orig: MatViewProps) -> Self {
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let tablespace = TextInput::new(&orig.tablespace);
        let comment = TextInput::new(&orig.comment);
        let definition = new_code_textarea(&orig.definition, "SELECT …");
        Self {
            orig,
            tab: ViewTab::General,
            focus: MatViewField::Name,
            name,
            schema,
            owner,
            tablespace,
            comment,
            definition,
            drop_create_armed: false,
        }
    }

    pub(super) fn is_in_textarea(&self) -> bool {
        self.tab == ViewTab::Definition
    }

    pub(super) fn definition_changed(&self) -> bool {
        normalize_view_def(&textarea_text(&self.definition))
            != normalize_view_def(&self.orig.definition)
    }

    pub(super) fn to_edit(&self) -> MatViewEdit {
        MatViewEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            tablespace: self.tablespace.value().to_string(),
            definition: textarea_text(&self.definition),
        }
    }

    pub(super) fn move_focus(&mut self, forward: bool) {
        let fields = [
            MatViewField::Name,
            MatViewField::Schema,
            MatViewField::Owner,
            MatViewField::Tablespace,
            MatViewField::Comment,
        ];
        let idx = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if forward {
            (idx + 1) % fields.len()
        } else {
            (idx + fields.len() - 1) % fields.len()
        };
        self.focus = fields[next];
    }

    pub(super) fn active_suggestion_list<'a>(
        &self,
        catalogs: &'a AlterCatalogs,
    ) -> Option<(&'static str, &'a [String], String)> {
        if self.tab != ViewTab::General {
            return None;
        }
        match self.focus {
            MatViewField::Schema if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            MatViewField::Owner if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            MatViewField::Tablespace if !catalogs.tablespaces.is_empty() => {
                Some(("Tablespaces", &catalogs.tablespaces, self.tablespace.value()))
            }
            _ => None,
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        if (alt && key.code == KeyCode::Char('1'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::Definition)
        {
            self.tab = ViewTab::General;
            return false;
        }
        if (alt && key.code == KeyCode::Char('2'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::General)
        {
            self.tab = ViewTab::Definition;
            return false;
        }

        if self.tab == ViewTab::Definition {
            if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
                self.tab = ViewTab::General;
                return false;
            }
            self.definition.input(key);
            self.drop_create_armed = false;
            return true;
        }

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if (ctrl && matches!(key.code, KeyCode::Char('t' | 'T')))
            || (alt && key.code == KeyCode::Right)
        {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        let changed = match self.focus {
            MatViewField::Name => self.name.handle_key(key),
            MatViewField::Schema => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                } else {
                    self.schema.handle_key(key)
                }
            }
            MatViewField::Owner => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                } else {
                    self.owner.handle_key(key)
                }
            }
            MatViewField::Tablespace => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.tablespace, &catalogs.tablespaces, fwd)
                } else {
                    self.tablespace.handle_key(key)
                }
            }
            MatViewField::Comment => self.comment.handle_key(key),
        };
        if changed {
            self.drop_create_armed = false;
        }
        changed
    }
}

// ---------- Formulaire Séquence ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeqField {
    Name,
    Schema,
    Owner,
    Increment,
    MinValue,
    MaxValue,
    StartValue,
    Restart,
    Cache,
    Cycle,
    OwnedBy,
    Comment,
}

impl SeqField {
    pub(super) const ALL: &'static [SeqField] = &[
        Self::Name,
        Self::Schema,
        Self::Owner,
        Self::Increment,
        Self::MinValue,
        Self::MaxValue,
        Self::StartValue,
        Self::Restart,
        Self::Cache,
        Self::Cycle,
        Self::OwnedBy,
        Self::Comment,
    ];

    pub(super) fn index(self) -> usize {
        Self::ALL.iter().position(|f| *f == self).unwrap_or(0)
    }
}

pub(super) struct SequenceForm {
    pub(super) orig: SequenceProps,
    pub(super) focus: SeqField,
    pub(super) scroll: usize,
    pub(super) name: TextInput,
    pub(super) schema: TextInput,
    pub(super) owner: TextInput,
    pub(super) increment: TextInput,
    pub(super) min_value: TextInput,
    pub(super) max_value: TextInput,
    pub(super) start_value: TextInput,
    pub(super) restart: TextInput,
    pub(super) cache: TextInput,
    pub(super) cycle: bool,
    pub(super) owned_by: TextInput,
    pub(super) comment: TextInput,
}

impl SequenceForm {
    pub(super) fn from_props(orig: SequenceProps) -> Self {
        let owned_str =
            orig.owned_by.as_ref().map(|o| o.format_for_input(&orig.schema)).unwrap_or_default();
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let increment = TextInput::new(&orig.increment);
        let min_value = TextInput::new(&orig.min_value);
        let max_value = TextInput::new(&orig.max_value);
        let start_value = TextInput::new(&orig.start_value);
        let restart = TextInput::new("");
        let cache = TextInput::new(&orig.cache);
        let cycle = orig.cycle;
        let owned_by = TextInput::new(&owned_str);
        let comment = TextInput::new(&orig.comment);
        Self {
            orig,
            focus: SeqField::Name,
            scroll: 0,
            name,
            schema,
            owner,
            increment,
            min_value,
            max_value,
            start_value,
            restart,
            cache,
            cycle,
            owned_by,
            comment,
        }
    }

    pub(super) fn to_edit(&self) -> SequenceEdit {
        SequenceEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            increment: self.increment.value().to_string(),
            min_value: self.min_value.value().to_string(),
            max_value: self.max_value.value().to_string(),
            start_value: self.start_value.value().to_string(),
            restart: self.restart.value().to_string(),
            cache: self.cache.value().to_string(),
            cycle: self.cycle,
            owned_by_raw: self.owned_by.value().to_string(),
        }
    }

    pub(super) fn move_focus(&mut self, forward: bool) {
        let len = SeqField::ALL.len();
        let idx = self.focus.index();
        let next = if forward { (idx + 1) % len } else { (idx + len - 1) % len };
        self.focus = SeqField::ALL[next];
    }

    pub(super) fn active_suggestion_list<'a>(
        &self,
        catalogs: &'a AlterCatalogs,
    ) -> Option<(&'static str, &'a [String], String)> {
        match self.focus {
            SeqField::Schema if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            SeqField::Owner if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            _ => None,
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if (ctrl && matches!(key.code, KeyCode::Char('t' | 'T')))
            || (alt && key.code == KeyCode::Right)
        {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.focus {
            SeqField::Name => self.name.handle_key(key),
            SeqField::Schema => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                } else {
                    self.schema.handle_key(key)
                }
            }
            SeqField::Owner => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                } else {
                    self.owner.handle_key(key)
                }
            }
            SeqField::Increment => self.increment.handle_key(key),
            SeqField::MinValue => self.min_value.handle_key(key),
            SeqField::MaxValue => self.max_value.handle_key(key),
            SeqField::StartValue => self.start_value.handle_key(key),
            SeqField::Restart => self.restart.handle_key(key),
            SeqField::Cache => self.cache.handle_key(key),
            SeqField::Cycle => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                    self.cycle = !self.cycle;
                    true
                } else {
                    false
                }
            }
            SeqField::OwnedBy => self.owned_by.handle_key(key),
            SeqField::Comment => self.comment.handle_key(key),
        }
    }
}

// ---------- Formulaire Index ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IndexField {
    Name,
    Tablespace,
    Fillfactor,
    Comment,
}

pub(super) struct IndexForm {
    pub(super) orig: IndexProps,
    pub(super) focus: IndexField,
    pub(super) name: TextInput,
    pub(super) tablespace: TextInput,
    pub(super) fillfactor: TextInput,
    pub(super) comment: TextInput,
}

impl IndexForm {
    pub(super) fn from_props(orig: IndexProps) -> Self {
        let name = TextInput::new(&orig.name);
        let tablespace = TextInput::new(&orig.tablespace);
        let fillfactor = TextInput::new(&orig.fillfactor);
        let comment = TextInput::new(&orig.comment);
        Self { orig, focus: IndexField::Name, name, tablespace, fillfactor, comment }
    }

    pub(super) fn to_edit(&self) -> IndexEdit {
        IndexEdit {
            name: self.name.value().to_string(),
            tablespace: self.tablespace.value().to_string(),
            fillfactor: self.fillfactor.value().to_string(),
            comment: self.comment.value().to_string(),
        }
    }

    pub(super) fn move_focus(&mut self, forward: bool) {
        let fields =
            [IndexField::Name, IndexField::Tablespace, IndexField::Fillfactor, IndexField::Comment];
        let idx = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if forward {
            (idx + 1) % fields.len()
        } else {
            (idx + fields.len() - 1) % fields.len()
        };
        self.focus = fields[next];
    }

    pub(super) fn active_suggestion_list<'a>(
        &self,
        catalogs: &'a AlterCatalogs,
    ) -> Option<(&'static str, &'a [String], String)> {
        if self.focus == IndexField::Tablespace && !catalogs.tablespaces.is_empty() {
            Some(("Tablespaces", &catalogs.tablespaces, self.tablespace.value()))
        } else {
            None
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if (ctrl && matches!(key.code, KeyCode::Char('t' | 'T')))
            || (alt && key.code == KeyCode::Right)
        {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.focus {
            IndexField::Name => self.name.handle_key(key),
            IndexField::Tablespace => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.tablespace, &catalogs.tablespaces, fwd)
                } else {
                    self.tablespace.handle_key(key)
                }
            }
            IndexField::Fillfactor => self.fillfactor.handle_key(key),
            IndexField::Comment => self.comment.handle_key(key),
        }
    }
}
