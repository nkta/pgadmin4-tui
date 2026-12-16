//! Formulaires Base de données, Schéma et suppression de rôle.

use super::*;

// ---------- Formulaire Base de données ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DbTab {
    Properties,
    Settings,
}

impl DbTab {
    pub(super) fn toggle(self) -> Self {
        match self {
            Self::Properties => Self::Settings,
            Self::Settings => Self::Properties,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DbPropField {
    Name,
    Owner,
    Tablespace,
    ConnLimit,
    AllowConnections,
    IsTemplate,
    Comment,
}

pub(super) struct DatabaseForm {
    pub(super) server: usize,
    pub(super) server_dbname: String,
    pub(super) parent_key: NodeKey,
    pub(super) version_num: u32,
    pub(super) original: DatabaseFormData,
    pub(super) all_roles: Vec<String>,
    pub(super) all_tablespaces: Vec<String>,
    pub(super) tab: DbTab,

    pub(super) name: TextInput,
    pub(super) owner: TextInput,
    pub(super) tablespace: TextInput,
    pub(super) conn_limit: TextInput,
    pub(super) allow_connections: bool,
    pub(super) is_template: bool,
    pub(super) comment: TextInput,
    pub(super) prop_focus: usize,

    pub(super) settings: Vec<DbSetting>,
    pub(super) setting_cursor: usize,
    pub(super) setting_scroll: usize,
    pub(super) setting_editor: Option<SettingEditor>,

    pub(super) preview_sql: String,
    pub(super) preview_scroll: u16,
    pub(super) error: Option<String>,
}

impl DatabaseForm {
    pub(super) fn from_bundle(
        server: usize,
        server_dbname: String,
        parent_key: NodeKey,
        bundle: DatabaseLoadBundle,
        tpl: &Templates,
    ) -> Self {
        let d = bundle.data;
        let mut form = Self {
            server,
            server_dbname,
            parent_key,
            version_num: bundle.version_num,
            name: TextInput::new(&d.name),
            owner: TextInput::new(&d.owner),
            tablespace: TextInput::new(&d.tablespace),
            conn_limit: TextInput::new(&d.conn_limit.to_string()),
            allow_connections: d.allow_connections,
            is_template: d.is_template,
            comment: TextInput::new(d.comment.as_deref().unwrap_or("")),
            settings: d.settings.clone(),
            original: d,
            all_roles: bundle.all_roles,
            all_tablespaces: bundle.all_tablespaces,
            tab: DbTab::Properties,
            prop_focus: 0,
            setting_cursor: 0,
            setting_scroll: 0,
            setting_editor: None,
            preview_sql: String::new(),
            preview_scroll: 0,
            error: None,
        };
        form.refresh_preview(tpl);
        form
    }

    pub(super) fn prop_fields(&self) -> Vec<DbPropField> {
        let mut list = vec![
            DbPropField::Name,
            DbPropField::Owner,
            DbPropField::Tablespace,
            DbPropField::ConnLimit,
        ];
        if self.version_num >= PG_VERSION_9_5 {
            list.push(DbPropField::AllowConnections);
        }
        list.push(DbPropField::IsTemplate);
        list.push(DbPropField::Comment);
        list
    }

    pub(super) fn to_data(&self) -> std::result::Result<DatabaseFormData, String> {
        let conn_limit = parse_conn_limit(&self.conn_limit.value())?;
        let data = DatabaseFormData {
            oid: self.original.oid,
            name: self.name.trimmed(),
            owner: self.owner.trimmed(),
            comment: normalize_opt(&Some(self.comment.trimmed())),
            conn_limit,
            allow_connections: self.allow_connections,
            is_template: self.is_template,
            tablespace: self.tablespace.trimmed(),
            settings: self.settings.clone(),
        };
        validate_database_data(&data)?;
        Ok(data)
    }

    pub(super) fn generate_sql(&self, tpl: &Templates) -> std::result::Result<String, String> {
        let data = self.to_data()?;
        render_alter_database_sql(tpl, &self.original, &data, self.version_num)
            .map_err(|e| format!("{e:#}"))
    }

    pub(super) fn refresh_preview(&mut self, tpl: &Templates) {
        match self.generate_sql(tpl) {
            Ok(sql) => self.preview_sql = sql,
            Err(msg) => self.preview_sql = format!("-- {msg}"),
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        if self.tab == DbTab::Settings
            && let Some(mut editor) = self.setting_editor.take()
        {
            if let Some(confirmed) = editor.handle_key(key, &[]) {
                if confirmed {
                    let pname = editor.name.trimmed();
                    if pname.is_empty() {
                        self.error = Some("Le nom du paramètre est obligatoire.".into());
                        self.setting_editor = Some(editor);
                        return AlterRoleAction::Consumed;
                    }
                    let setting =
                        DbSetting { name: pname, value: editor.value.value().to_string() };
                    if let Some(idx) = editor.editing_idx
                        && idx < self.settings.len()
                    {
                        self.settings[idx] = setting;
                        self.setting_cursor = idx;
                    } else {
                        self.settings.push(setting);
                        self.setting_cursor = self.settings.len().saturating_sub(1);
                    }
                    self.error = None;
                    self.refresh_preview(tpl);
                }
            } else {
                self.setting_editor = Some(editor);
            }
            return AlterRoleAction::Consumed;
        }

        if key.code == KeyCode::Esc {
            return AlterRoleAction::Closed("Modification de la base annulée.".into());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(tpl);
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.tab = self.tab.toggle();
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageUp => {
                self.preview_scroll = self.preview_scroll.saturating_sub(3);
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageDown => {
                self.preview_scroll = self.preview_scroll.saturating_add(3);
                return AlterRoleAction::Consumed;
            }
            _ => {}
        }

        self.error = None;
        match self.tab {
            DbTab::Properties => self.handle_prop_key(key),
            DbTab::Settings => self.handle_settings_key(key),
        }
        self.refresh_preview(tpl);
        AlterRoleAction::Consumed
    }

    pub(super) fn handle_prop_key(&mut self, key: KeyEvent) {
        let fields = self.prop_fields();
        let len = fields.len();
        match key.code {
            KeyCode::Up if !key.modifiers.contains(KeyModifiers::ALT) => {
                self.prop_focus = self.prop_focus.saturating_sub(1);
                return;
            }
            KeyCode::Down if !key.modifiers.contains(KeyModifiers::ALT) => {
                if self.prop_focus + 1 < len {
                    self.prop_focus += 1;
                }
                return;
            }
            KeyCode::Enter => {
                match fields.get(self.prop_focus).copied() {
                    Some(DbPropField::AllowConnections) => {
                        self.allow_connections = !self.allow_connections;
                    }
                    Some(DbPropField::IsTemplate) => {
                        self.is_template = !self.is_template;
                    }
                    _ if self.prop_focus + 1 < len => self.prop_focus += 1,
                    _ => {}
                }
                return;
            }
            _ => {}
        }

        let current_field = fields.get(self.prop_focus).copied();
        if key.modifiers.contains(KeyModifiers::ALT) {
            let forward = match key.code {
                KeyCode::Right | KeyCode::Down => Some(true),
                KeyCode::Left | KeyCode::Up => Some(false),
                _ => None,
            };
            if let Some(fwd) = forward {
                match current_field {
                    Some(DbPropField::Owner) => {
                        if let Some(next) = cycle_choice(&self.owner.value(), &self.all_roles, fwd)
                        {
                            self.owner.set(&next);
                        }
                        return;
                    }
                    Some(DbPropField::Tablespace) => {
                        if let Some(next) =
                            cycle_choice(&self.tablespace.value(), &self.all_tablespaces, fwd)
                        {
                            self.tablespace.set(&next);
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }

        match current_field {
            Some(DbPropField::Name) => {
                self.name.handle_key(key);
            }
            Some(DbPropField::Owner) => {
                self.owner.handle_key(key);
            }
            Some(DbPropField::Tablespace) => {
                self.tablespace.handle_key(key);
            }
            Some(DbPropField::ConnLimit) => {
                self.conn_limit.handle_key(key);
            }
            Some(DbPropField::AllowConnections) => {
                if key.code == KeyCode::Char(' ') {
                    self.allow_connections = !self.allow_connections;
                }
            }
            Some(DbPropField::IsTemplate) => {
                if key.code == KeyCode::Char(' ') {
                    self.is_template = !self.is_template;
                }
            }
            Some(DbPropField::Comment) => {
                self.comment.handle_key(key);
            }
            None => {}
        }
    }

    pub(super) fn handle_settings_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => self.setting_cursor = self.setting_cursor.saturating_sub(1),
            KeyCode::Down => {
                if self.setting_cursor + 1 < self.settings.len() {
                    self.setting_cursor += 1;
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Char('+') | KeyCode::Char('n') => {
                self.setting_editor = Some(SettingEditor::new_add(false));
            }
            KeyCode::Char('e') | KeyCode::Char('E') | KeyCode::Enter => {
                if let Some(s) = self.settings.get(self.setting_cursor) {
                    self.setting_editor = Some(SettingEditor::new_edit(
                        self.setting_cursor,
                        &s.name,
                        &s.value,
                        None,
                        false,
                    ));
                } else {
                    self.setting_editor = Some(SettingEditor::new_add(false));
                }
            }
            KeyCode::Delete | KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Char('-')
                if self.setting_cursor < self.settings.len() =>
            {
                self.settings.remove(self.setting_cursor);
                if !self.settings.is_empty() {
                    self.setting_cursor = self.setting_cursor.min(self.settings.len() - 1);
                } else {
                    self.setting_cursor = 0;
                }
            }
            _ => {}
        }
    }

    pub(super) fn try_submit(&mut self, tpl: &Templates) -> AlterRoleAction {
        let cur = match self.to_data() {
            Ok(d) => d,
            Err(msg) => {
                self.error = Some(msg);
                return AlterRoleAction::Consumed;
            }
        };
        let sql = match render_alter_database_sql(tpl, &self.original, &cur, self.version_num) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return AlterRoleAction::Consumed;
            }
        };
        if sql.trim() == NO_CHANGE_SQL {
            self.error = Some("Aucun changement à appliquer.".into());
            return AlterRoleAction::Consumed;
        }

        let needs_other = database_needs_other_connection(&self.original, &cur);
        let exec_db = choose_maintenance_db(&self.server_dbname, &self.original.name, needs_other);
        let disconnect_db = needs_other.then(|| self.original.name.clone());
        let renamed_db = (self.original.name != cur.name)
            .then(|| (self.original.name.clone(), cur.name.clone()));

        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Child { kind: NodeKind::Database, label: cur.name.clone() },
            success_status: format!("Base « {} » mise à jour.", cur.name),
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: exec_db,
            disconnect_db,
            renamed_db,
            sql,
            transactional: false, // Hors transaction !
            task_label: format!("Modification de la base « {} »", cur.name),
            refresh,
            invalidate_catalog_db: None,
        }))
    }

    pub(super) fn title(&self) -> String {
        format!(" Propriétés de la base · {} ", self.original.name)
    }

    pub(super) fn draw(&mut self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(1), // Onglets
            Constraint::Min(8),    // Formulaire
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Length(9), // Aperçu SQL
            Constraint::Length(1), // Aide
        ])
        .split(area);

        let tabs = [
            (DbTab::Properties, "1 Propriétés".to_string()),
            (DbTab::Settings, format!("2 Paramètres ({})", self.settings.len())),
        ];
        let next = self.setting_editor.is_none().then_some(KeyCode::Tab);
        draw_tab_bar(f, chunks[0], &tabs, self.tab, next);

        match self.tab {
            DbTab::Properties => self.draw_props(f, chunks[1]),
            DbTab::Settings => self.draw_settings(f, chunks[1]),
        }

        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[2], err);
        }

        draw_sql_preview(
            f,
            chunks[3],
            " Aperçu SQL (hors transaction · base de maintenance) ",
            &self.preview_sql,
            self.preview_scroll,
        );

        let help = match self.tab {
            DbTab::Settings if self.setting_editor.is_some() => {
                " Entrée : valider paramètre · ↑/↓ : champ · Échap : annuler saisie"
            }
            DbTab::Settings => {
                " Ctrl+S : exécuter · Tab : onglet · a/+ : ajouter · e/Entrée : modifier · d/Suppr : supprimer · Échap : fermer"
            }
            DbTab::Properties => {
                " Ctrl+S : exécuter · Tab : onglet · ↑/↓ : champ · Alt+←/→ : rôle/tablespace · Espace : cocher · Échap : fermer"
            }
        };
        f.render_widget(
            Paragraph::new(help).style(Style::default().fg(Color::DarkGray)),
            chunks[4],
        );
    }

    pub(super) fn draw_props(&self, f: &mut Frame, area: Rect) {
        crate::mouse::arrow_nav();
        let fields = self.prop_fields();
        let label_w = 26u16;
        for (i, field) in fields.iter().enumerate() {
            if i as u16 >= area.height {
                break;
            }
            let row = Rect::new(area.x, area.y + i as u16, area.width, 1);
            let focused = self.prop_focus == i;
            match field {
                DbPropField::Name => {
                    draw_labeled_input(
                        f,
                        row,
                        "Nom de la base          : ",
                        label_w,
                        &self.name,
                        focused,
                        "nom",
                    );
                }
                DbPropField::Owner => {
                    draw_labeled_input(
                        f,
                        row,
                        "Propriétaire (Alt+←/→)  : ",
                        label_w,
                        &self.owner,
                        focused,
                        "rôle propriétaire",
                    );
                }
                DbPropField::Tablespace => {
                    draw_labeled_input(
                        f,
                        row,
                        "Tablespace (Alt+←/→)    : ",
                        label_w,
                        &self.tablespace,
                        focused,
                        "ex. pg_default",
                    );
                }
                DbPropField::ConnLimit => {
                    draw_labeled_input(
                        f,
                        row,
                        "Limite de connexions    : ",
                        label_w,
                        &self.conn_limit,
                        focused,
                        "-1 = illimitée",
                    );
                }
                DbPropField::AllowConnections => {
                    draw_labeled_checkbox(
                        f,
                        row,
                        "Autoriser connexions    : ",
                        label_w,
                        self.allow_connections,
                        focused,
                        "ALLOW_CONNECTIONS",
                    );
                }
                DbPropField::IsTemplate => {
                    draw_labeled_checkbox(
                        f,
                        row,
                        "Base modèle             : ",
                        label_w,
                        self.is_template,
                        focused,
                        "IS_TEMPLATE",
                    );
                }
                DbPropField::Comment => {
                    draw_labeled_input(
                        f,
                        row,
                        "Commentaire             : ",
                        label_w,
                        &self.comment,
                        focused,
                        "optionnel",
                    );
                }
            }
        }
    }

    pub(super) fn draw_settings(&mut self, f: &mut Frame, area: Rect) {
        if area.height < 3 {
            return;
        }
        if let Some(editor) = &self.setting_editor {
            let title = if editor.editing_idx.is_some() {
                " Modifier le paramètre (ALTER DATABASE … SET) "
            } else {
                " Nouveau paramètre (ALTER DATABASE … SET) "
            };
            let parts = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(area);
            f.render_widget(
                Paragraph::new(title)
                    .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                parts[0],
            );
            draw_labeled_input(
                f,
                parts[1],
                "Paramètre        : ",
                20,
                &editor.name,
                editor.focus == SettingEditField::Name,
                "ex. search_path, timezone, work_mem",
            );
            draw_labeled_input(
                f,
                parts[2],
                "Valeur           : ",
                20,
                &editor.value,
                editor.focus == SettingEditField::Value,
                "ex. UTC, 64MB",
            );
            crate::mouse::cycle_with(KeyCode::Down);
            return;
        }

        let parts = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(area);
        f.render_widget(
            Paragraph::new(
                "  Paramètres ALTER DATABASE … SET (a : ajouter · e : modifier · d : supprimer)",
            )
            .style(Style::default().fg(Color::DarkGray)),
            parts[0],
        );

        let list_area = parts[1];
        if self.settings.is_empty() {
            f.render_widget(
                Paragraph::new(
                    "  Aucun paramètre configuré (appuie sur 'a' ou '+' pour en ajouter).",
                )
                .style(Style::default().fg(Color::DarkGray).italic()),
                list_area,
            );
            return;
        }
        let visible = list_area.height as usize;
        self.setting_cursor = self.setting_cursor.min(self.settings.len() - 1);
        if self.setting_cursor < self.setting_scroll {
            self.setting_scroll = self.setting_cursor;
        } else if visible > 0 && self.setting_cursor >= self.setting_scroll + visible {
            self.setting_scroll = self.setting_cursor + 1 - visible;
        }
        let end = (self.setting_scroll + visible).min(self.settings.len());
        for (k, idx) in (self.setting_scroll..end).enumerate() {
            crate::mouse::keys(
                Rect::new(list_area.x, list_area.y + k as u16, list_area.width, 1),
                crate::mouse::steps(self.setting_cursor, idx, KeyCode::Up, KeyCode::Down),
            );
        }
        let mut lines = Vec::new();
        for (idx, s) in self.settings.iter().enumerate().take(end).skip(self.setting_scroll) {
            let is_cur = idx == self.setting_cursor;
            let style = if is_cur {
                Style::default().bg(Color::DarkGray).fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(if is_cur { "▸ " } else { "  " }, style),
                Span::styled(format!("{} = {}", s.name, s.value), style),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list_area);
    }
}

// ---------- Formulaire Schéma ----------

pub(super) struct SchemaForm {
    pub(super) server: usize,
    pub(super) db: String,
    pub(super) parent_key: NodeKey,
    pub(super) version_num: u32,
    pub(super) original: SchemaFormData,
    pub(super) all_roles: Vec<String>,

    pub(super) name: TextInput,
    pub(super) owner: TextInput,
    pub(super) comment: TextInput,
    pub(super) focus: usize,

    pub(super) preview_sql: String,
    pub(super) preview_scroll: u16,
    pub(super) error: Option<String>,
}

impl SchemaForm {
    pub(super) fn from_bundle(
        server: usize,
        db: String,
        parent_key: NodeKey,
        bundle: SchemaLoadBundle,
        tpl: &Templates,
    ) -> Self {
        let d = bundle.data;
        let mut form = Self {
            server,
            db,
            parent_key,
            version_num: bundle.version_num,
            name: TextInput::new(&d.name),
            owner: TextInput::new(&d.owner),
            comment: TextInput::new(d.comment.as_deref().unwrap_or("")),
            original: d,
            all_roles: bundle.all_roles,
            focus: 0,
            preview_sql: String::new(),
            preview_scroll: 0,
            error: None,
        };
        form.refresh_preview(tpl);
        form
    }

    pub(super) fn to_data(&self) -> std::result::Result<SchemaFormData, String> {
        let data = SchemaFormData {
            oid: self.original.oid,
            name: self.name.trimmed(),
            owner: self.owner.trimmed(),
            comment: normalize_opt(&Some(self.comment.trimmed())),
        };
        validate_schema_data(&data)?;
        Ok(data)
    }

    pub(super) fn refresh_preview(&mut self, tpl: &Templates) {
        let res = self.to_data().and_then(|cur| {
            render_alter_schema_sql(tpl, &self.original, &cur, self.version_num)
                .map_err(|e| format!("{e:#}"))
        });
        match res {
            Ok(sql) => self.preview_sql = sql,
            Err(msg) => self.preview_sql = format!("-- {msg}"),
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        if key.code == KeyCode::Esc {
            return AlterRoleAction::Closed("Modification du schéma annulée.".into());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(tpl);
        }
        match key.code {
            KeyCode::Up if !key.modifiers.contains(KeyModifiers::ALT) => {
                self.focus = self.focus.saturating_sub(1);
                return AlterRoleAction::Consumed;
            }
            KeyCode::Down if !key.modifiers.contains(KeyModifiers::ALT) => {
                if self.focus < 2 {
                    self.focus += 1;
                }
                return AlterRoleAction::Consumed;
            }
            KeyCode::Tab | KeyCode::Enter => {
                self.focus = (self.focus + 1) % 3;
                return AlterRoleAction::Consumed;
            }
            KeyCode::BackTab => {
                self.focus = (self.focus + 2) % 3;
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageUp => {
                self.preview_scroll = self.preview_scroll.saturating_sub(3);
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageDown => {
                self.preview_scroll = self.preview_scroll.saturating_add(3);
                return AlterRoleAction::Consumed;
            }
            _ => {}
        }

        if self.focus == 1 && key.modifiers.contains(KeyModifiers::ALT) {
            let fwd = match key.code {
                KeyCode::Right | KeyCode::Down => Some(true),
                KeyCode::Left | KeyCode::Up => Some(false),
                _ => None,
            };
            if let Some(forward) = fwd {
                if let Some(next) = cycle_choice(&self.owner.value(), &self.all_roles, forward) {
                    self.owner.set(&next);
                    self.error = None;
                    self.refresh_preview(tpl);
                }
                return AlterRoleAction::Consumed;
            }
        }

        self.error = None;
        match self.focus {
            0 => {
                self.name.handle_key(key);
            }
            1 => {
                self.owner.handle_key(key);
            }
            2 => {
                self.comment.handle_key(key);
            }
            _ => {}
        }
        self.refresh_preview(tpl);
        AlterRoleAction::Consumed
    }

    pub(super) fn try_submit(&mut self, tpl: &Templates) -> AlterRoleAction {
        let cur = match self.to_data() {
            Ok(d) => d,
            Err(msg) => {
                self.error = Some(msg);
                return AlterRoleAction::Consumed;
            }
        };
        let sql = match render_alter_schema_sql(tpl, &self.original, &cur, self.version_num) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return AlterRoleAction::Consumed;
            }
        };
        if sql.trim() == NO_CHANGE_SQL {
            self.error = Some("Aucun changement à appliquer.".into());
            return AlterRoleAction::Consumed;
        }
        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Child { kind: NodeKind::Schema, label: cur.name.clone() },
            success_status: format!("Schéma « {} » mis à jour.", cur.name),
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: self.db.clone(),
            disconnect_db: None,
            renamed_db: None,
            sql,
            transactional: true,
            task_label: format!("Modification du schéma « {} »", cur.name),
            refresh,
            invalidate_catalog_db: Some(self.db.clone()),
        }))
    }

    pub(super) fn title(&self) -> String {
        format!(" Propriétés du schéma · {}.{} ", self.db, self.original.name)
    }

    pub(super) fn draw(&mut self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(4), // 3 champs + marge
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Min(6),    // Aperçu SQL
            Constraint::Length(1), // Aide
        ])
        .split(area);

        let label_w = 26u16;
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(chunks[0]);

        draw_labeled_input(
            f,
            rows[0],
            "Nom du schéma           : ",
            label_w,
            &self.name,
            self.focus == 0,
            "nom",
        );
        draw_labeled_input(
            f,
            rows[1],
            "Propriétaire (Alt+←/→)  : ",
            label_w,
            &self.owner,
            self.focus == 1,
            "rôle propriétaire",
        );
        draw_labeled_input(
            f,
            rows[2],
            "Commentaire             : ",
            label_w,
            &self.comment,
            self.focus == 2,
            "optionnel",
        );

        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[1], err);
        }

        draw_sql_preview(
            f,
            chunks[2],
            " Aperçu SQL (en direct) ",
            &self.preview_sql,
            self.preview_scroll,
        );

        f.render_widget(
            Paragraph::new(" Ctrl+S : exécuter · ↑/↓ / Tab : champ · Alt+←/→ : propriétaire · PgUp/PgDn : SQL · Échap : fermer")
                .style(Style::default().fg(Color::DarkGray)),
            chunks[3],
        );
    }
}

// ---------- Formulaire Suppression de rôle (DROP ROLE) ----------

pub(super) struct DropRoleForm {
    pub(super) server: usize,
    pub(super) maintenance_db: String,
    pub(super) parent_key: NodeKey,
    pub(super) version_num: u32,
    pub(super) role_name: String,
    pub(super) if_exists: bool,
    pub(super) preview_sql: String,
    pub(super) error: Option<String>,
}

impl DropRoleForm {
    pub(super) fn new(
        server: usize,
        maintenance_db: String,
        parent_key: NodeKey,
        role_name: String,
        version_num: u32,
        tpl: &Templates,
    ) -> Self {
        let preview_sql = render_drop_role_sql(tpl, &role_name, true, version_num)
            .unwrap_or_else(|e| format!("-- {e:#}"));
        Self {
            server,
            maintenance_db,
            parent_key,
            version_num,
            role_name,
            if_exists: true,
            preview_sql,
            error: None,
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        match key.code {
            KeyCode::Esc => return AlterRoleAction::Closed("Suppression du rôle annulée.".into()),
            KeyCode::Char(' ') => {
                self.if_exists = !self.if_exists;
                self.preview_sql =
                    render_drop_role_sql(tpl, &self.role_name, self.if_exists, self.version_num)
                        .unwrap_or_else(|e| format!("-- {e:#}"));
                return AlterRoleAction::Consumed;
            }
            KeyCode::Enter => return self.try_submit(tpl),
            KeyCode::Char('s') | KeyCode::Char('S')
                if key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                return self.try_submit(tpl);
            }
            _ => {}
        }
        AlterRoleAction::Consumed
    }

    pub(super) fn try_submit(&mut self, tpl: &Templates) -> AlterRoleAction {
        let sql = match render_drop_role_sql(tpl, &self.role_name, self.if_exists, self.version_num)
        {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return AlterRoleAction::Consumed;
            }
        };
        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Parent,
            success_status: format!("Rôle « {} » supprimé.", self.role_name),
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: self.maintenance_db.clone(),
            disconnect_db: None,
            renamed_db: None,
            sql,
            transactional: true,
            task_label: format!("Suppression du rôle « {} »", self.role_name),
            refresh,
            invalidate_catalog_db: None,
        }))
    }

    pub(super) fn title(&self) -> String {
        format!(" Supprimer le rôle · {} ", self.role_name)
    }

    pub(super) fn draw(&self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(2), // Avertissement
            Constraint::Length(1), // IF EXISTS
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Min(4),    // Aperçu SQL
            Constraint::Length(1), // Aide
        ])
        .split(area);

        let warn = Paragraph::new(format!(
            "  Action irréversible : supprimer définitivement le rôle « {} » ?",
            self.role_name
        ))
        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD))
        .wrap(Wrap { trim: true });
        f.render_widget(warn, chunks[0]);

        draw_labeled_checkbox(
            f,
            chunks[1],
            "Option        : ",
            16,
            self.if_exists,
            true,
            "IF EXISTS (ne échoue pas si le rôle n'existe plus)",
        );

        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[2], err);
        }

        draw_sql_preview(f, chunks[3], " Aperçu SQL ", &self.preview_sql, 0);

        f.render_widget(
            Paragraph::new(" Ctrl+S / Entrée : confirmer la suppression · Espace : IF EXISTS · Échap : annuler")
                .style(Style::default().fg(Color::DarkGray)),
            chunks[4],
        );
    }
}
