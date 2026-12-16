//! Formulaire Rôle (création, modification).

use super::*;

// ---------- Formulaires internes (TUI) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoleTab {
    General,
    Privileges,
    Memberships,
    Settings,
}

impl RoleTab {
    pub(super) const ALL: [Self; 4] =
        [Self::General, Self::Privileges, Self::Memberships, Self::Settings];

    pub(super) fn step(self, delta: isize) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        let n = Self::ALL.len() as isize;
        Self::ALL[(idx as isize + delta).rem_euclid(n) as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoleGeneralField {
    Name,
    Password,
    ClearPassword,
    ValidUntil,
    ConnLimit,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingEditField {
    Name,
    Value,
    Database,
}

#[derive(Debug, Clone)]
pub(super) struct SettingEditor {
    /// `None` = ajout d'un nouveau paramètre ; `Some(idx)` = modification d'un paramètre existant.
    pub(super) editing_idx: Option<usize>,
    pub(super) with_database: bool,
    pub(super) name: TextInput,
    pub(super) value: TextInput,
    pub(super) database: TextInput,
    pub(super) focus: SettingEditField,
}

impl SettingEditor {
    pub(super) fn new_add(with_database: bool) -> Self {
        Self {
            editing_idx: None,
            with_database,
            name: TextInput::new(""),
            value: TextInput::new(""),
            database: TextInput::new(""),
            focus: SettingEditField::Name,
        }
    }

    pub(super) fn new_edit(
        idx: usize,
        name: &str,
        value: &str,
        database: Option<&str>,
        with_database: bool,
    ) -> Self {
        Self {
            editing_idx: Some(idx),
            with_database,
            name: TextInput::new(name),
            value: TextInput::new(value),
            database: TextInput::new(database.unwrap_or("")),
            focus: SettingEditField::Value,
        }
    }

    pub(super) fn move_field(&mut self, down: bool) {
        self.focus = match (self.focus, down, self.with_database) {
            (SettingEditField::Name, true, _) => SettingEditField::Value,
            (SettingEditField::Value, true, true) => SettingEditField::Database,
            (SettingEditField::Value, true, false) => SettingEditField::Name,
            (SettingEditField::Database, true, _) => SettingEditField::Name,
            (SettingEditField::Name, false, true) => SettingEditField::Database,
            (SettingEditField::Name, false, false) => SettingEditField::Value,
            (SettingEditField::Value, false, _) => SettingEditField::Name,
            (SettingEditField::Database, false, _) => SettingEditField::Value,
        };
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, databases: &[String]) -> Option<bool> {
        // Retourne Some(true) si validé, Some(false) si annulé, None si en cours d'édition.
        match key.code {
            KeyCode::Esc => return Some(false),
            KeyCode::Enter => return Some(true),
            KeyCode::Up => {
                self.move_field(false);
                return None;
            }
            KeyCode::Down => {
                self.move_field(true);
                return None;
            }
            _ => {}
        }
        if self.focus == SettingEditField::Database && key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Right | KeyCode::Down => {
                    let mut choices = vec![String::new()];
                    choices.extend(databases.iter().cloned());
                    if let Some(next) = cycle_choice(&self.database.value(), &choices, true) {
                        self.database.set(&next);
                    }
                    return None;
                }
                KeyCode::Left | KeyCode::Up => {
                    let mut choices = vec![String::new()];
                    choices.extend(databases.iter().cloned());
                    if let Some(prev) = cycle_choice(&self.database.value(), &choices, false) {
                        self.database.set(&prev);
                    }
                    return None;
                }
                _ => {}
            }
        }
        match self.focus {
            SettingEditField::Name => {
                self.name.handle_key(key);
            }
            SettingEditField::Value => {
                self.value.handle_key(key);
            }
            SettingEditField::Database => {
                self.database.handle_key(key);
            }
        }
        None
    }
}

pub(super) struct RoleForm {
    pub(super) server: usize,
    pub(super) maintenance_db: String,
    pub(super) parent_key: NodeKey,
    pub(super) version_num: u32,
    /// `None` en mode création, `Some(initial)` en mode modification.
    pub(super) original: Option<RoleFormData>,
    pub(super) tab: RoleTab,

    // Onglet 1 : Général
    pub(super) name: TextInput,
    pub(super) password: TextInput,
    pub(super) clear_password: bool,
    pub(super) valid_until: TextInput,
    pub(super) conn_limit: TextInput,
    pub(super) comment: TextInput,
    pub(super) general_focus: usize,

    // Onglet 2 : Privilèges
    pub(super) can_login: bool,
    pub(super) superuser: bool,
    pub(super) createdb: bool,
    pub(super) createrole: bool,
    pub(super) inherit: bool,
    pub(super) replication: bool,
    pub(super) bypassrls: bool,
    pub(super) priv_focus: usize,

    // Onglet 3 : Appartenances (liste filtrable)
    pub(super) available_roles: Vec<String>,
    /// Rôles cochés : nom_rôle -> admin_option.
    pub(super) selected_memberships: BTreeMap<String, bool>,
    pub(super) member_filter: TextInput,
    /// Vrai si le focus est sur le champ filtre ; faux s'il est dans la liste.
    pub(super) member_filter_focused: bool,
    pub(super) member_cursor: usize,
    pub(super) member_scroll: usize,

    // Onglet 4 : Paramètres
    pub(super) all_databases: Vec<String>,
    pub(super) settings: Vec<RoleSetting>,
    pub(super) setting_cursor: usize,
    pub(super) setting_scroll: usize,
    pub(super) setting_editor: Option<SettingEditor>,

    pub(super) preview_sql: String,
    pub(super) preview_scroll: u16,
    pub(super) error: Option<String>,
}

impl RoleForm {
    pub(super) fn from_bundle(
        server: usize,
        maintenance_db: String,
        parent_key: NodeKey,
        bundle: RoleLoadBundle,
        tpl: &Templates,
    ) -> Self {
        let (original, initial) = match &bundle.details {
            Some(d) => {
                let data = RoleFormData::from_details(d);
                (Some(data.clone()), data)
            }
            None => (None, RoleFormData::new_default()),
        };
        let self_name = initial.name.clone();
        let available_roles: Vec<String> = bundle
            .all_roles
            .into_iter()
            .filter(|r| original.is_none() || r != &self_name)
            .collect();
        let mut selected_memberships = BTreeMap::new();
        for m in &initial.member_of {
            selected_memberships.insert(m.role.clone(), m.admin);
        }

        let mut form = Self {
            server,
            maintenance_db,
            parent_key,
            version_num: bundle.version_num,
            original,
            tab: RoleTab::General,
            name: TextInput::new(&initial.name),
            password: TextInput::new(""),
            clear_password: false,
            valid_until: TextInput::new(initial.valid_until.as_deref().unwrap_or("")),
            conn_limit: TextInput::new(&initial.conn_limit.to_string()),
            comment: TextInput::new(initial.comment.as_deref().unwrap_or("")),
            general_focus: 0,
            can_login: initial.can_login,
            superuser: initial.superuser,
            createdb: initial.createdb,
            createrole: initial.createrole,
            inherit: initial.inherit,
            replication: initial.replication,
            bypassrls: initial.bypassrls,
            priv_focus: 0,
            available_roles,
            selected_memberships,
            member_filter: TextInput::new(""),
            member_filter_focused: true,
            member_cursor: 0,
            member_scroll: 0,
            all_databases: bundle.all_databases,
            settings: initial.settings,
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

    pub(super) fn is_edit(&self) -> bool {
        self.original.is_some()
    }

    pub(super) fn general_fields(&self) -> Vec<RoleGeneralField> {
        if self.is_edit() {
            vec![
                RoleGeneralField::Name,
                RoleGeneralField::Password,
                RoleGeneralField::ClearPassword,
                RoleGeneralField::ValidUntil,
                RoleGeneralField::ConnLimit,
                RoleGeneralField::Comment,
            ]
        } else {
            vec![
                RoleGeneralField::Name,
                RoleGeneralField::Password,
                RoleGeneralField::ValidUntil,
                RoleGeneralField::ConnLimit,
                RoleGeneralField::Comment,
            ]
        }
    }

    pub(super) fn priv_count(&self) -> usize {
        if self.version_num >= PG_VERSION_9_5 { 7 } else { 6 }
    }

    pub(super) fn filtered_roles(&self) -> Vec<String> {
        let needle = self.member_filter.trimmed().to_ascii_lowercase();
        let cur_name = self.name.trimmed();
        self.available_roles
            .iter()
            .filter(|r| {
                r.as_str() != cur_name
                    && (needle.is_empty() || r.to_ascii_lowercase().contains(&needle))
            })
            .cloned()
            .collect()
    }

    pub(super) fn to_data(&self) -> std::result::Result<RoleFormData, String> {
        let conn_limit = parse_conn_limit(&self.conn_limit.value())?;
        let password = if self.clear_password {
            None
        } else {
            let p = self.password.value();
            if p.is_empty() { None } else { Some(p.to_string()) }
        };
        let member_of = self
            .selected_memberships
            .iter()
            .map(|(role, &admin)| RoleMembershipChoice { role: role.clone(), admin })
            .collect();
        let data = RoleFormData {
            name: self.name.trimmed(),
            can_login: self.can_login,
            password,
            clear_password: self.clear_password,
            valid_until: normalize_opt(&Some(self.valid_until.trimmed())),
            superuser: self.superuser,
            createdb: self.createdb,
            createrole: self.createrole,
            inherit: self.inherit,
            replication: self.replication,
            bypassrls: self.bypassrls,
            conn_limit,
            member_of,
            comment: normalize_opt(&Some(self.comment.trimmed())),
            settings: self.settings.clone(),
        };
        validate_role_data(&data)?;
        Ok(data)
    }

    pub(super) fn generate_sql(
        &self,
        tpl: &Templates,
        masked: bool,
    ) -> std::result::Result<String, String> {
        let data = self.to_data()?;
        let res = match &self.original {
            None => render_create_role_sql(tpl, &data, self.version_num, masked),
            Some(orig) => render_alter_role_sql(tpl, orig, &data, self.version_num, masked),
        };
        res.map_err(|e| format!("{e:#}"))
    }

    pub(super) fn refresh_preview(&mut self, tpl: &Templates) {
        match self.generate_sql(tpl, true) {
            Ok(sql) => self.preview_sql = sql,
            Err(msg) => self.preview_sql = format!("-- {msg}"),
        }
    }

    pub(super) fn toggle_priv(&mut self, idx: usize) {
        match idx {
            0 => self.can_login = !self.can_login,
            1 => self.superuser = !self.superuser,
            2 => self.createdb = !self.createdb,
            3 => self.createrole = !self.createrole,
            4 => self.inherit = !self.inherit,
            5 => self.replication = !self.replication,
            6 if self.version_num >= PG_VERSION_9_5 => self.bypassrls = !self.bypassrls,
            _ => {}
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        // Éditeur inline de paramètre ouvert : il consomme prioritairement les touches.
        if self.tab == RoleTab::Settings
            && let Some(mut editor) = self.setting_editor.take()
        {
            if let Some(confirmed) = editor.handle_key(key, &self.all_databases) {
                if confirmed {
                    let pname = editor.name.trimmed();
                    if pname.is_empty() {
                        self.error = Some("Le nom du paramètre est obligatoire.".into());
                        self.setting_editor = Some(editor);
                        return AlterRoleAction::Consumed;
                    }
                    let setting = RoleSetting {
                        name: pname,
                        value: editor.value.value().to_string(),
                        database: normalize_opt(&Some(editor.database.trimmed())),
                    };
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

        // Touches communes à toute la modale
        if key.code == KeyCode::Esc {
            return AlterRoleAction::Closed("Modification du rôle annulée.".into());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(tpl);
        }
        match key.code {
            KeyCode::Tab => {
                self.tab = self.tab.step(1);
                return AlterRoleAction::Consumed;
            }
            KeyCode::BackTab => {
                self.tab = self.tab.step(-1);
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
        if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Char('1') => {
                    self.tab = RoleTab::General;
                    return AlterRoleAction::Consumed;
                }
                KeyCode::Char('2') => {
                    self.tab = RoleTab::Privileges;
                    return AlterRoleAction::Consumed;
                }
                KeyCode::Char('3') => {
                    self.tab = RoleTab::Memberships;
                    return AlterRoleAction::Consumed;
                }
                KeyCode::Char('4') => {
                    self.tab = RoleTab::Settings;
                    return AlterRoleAction::Consumed;
                }
                _ => {}
            }
        }

        self.error = None;
        match self.tab {
            RoleTab::General => self.handle_general_key(key),
            RoleTab::Privileges => self.handle_priv_key(key),
            RoleTab::Memberships => self.handle_memberships_key(key),
            RoleTab::Settings => self.handle_settings_key(key),
        }
        self.refresh_preview(tpl);
        AlterRoleAction::Consumed
    }

    pub(super) fn handle_general_key(&mut self, key: KeyEvent) {
        let fields = self.general_fields();
        let len = fields.len();
        match key.code {
            KeyCode::Up => {
                self.general_focus = self.general_focus.saturating_sub(1);
                return;
            }
            KeyCode::Down => {
                if self.general_focus + 1 < len {
                    self.general_focus += 1;
                }
                return;
            }
            KeyCode::Enter => {
                if fields.get(self.general_focus) == Some(&RoleGeneralField::ClearPassword) {
                    self.clear_password = !self.clear_password;
                    if self.clear_password {
                        self.password.set("");
                    }
                } else if self.general_focus + 1 < len {
                    self.general_focus += 1;
                }
                return;
            }
            _ => {}
        }
        match fields.get(self.general_focus).copied() {
            Some(RoleGeneralField::Name) => {
                self.name.handle_key(key);
            }
            Some(RoleGeneralField::Password) => {
                if self.password.handle_key(key) && !self.password.value().is_empty() {
                    self.clear_password = false;
                }
            }
            Some(RoleGeneralField::ClearPassword) => {
                if key.code == KeyCode::Char(' ') {
                    self.clear_password = !self.clear_password;
                    if self.clear_password {
                        self.password.set("");
                    }
                }
            }
            Some(RoleGeneralField::ValidUntil) => {
                self.valid_until.handle_key(key);
            }
            Some(RoleGeneralField::ConnLimit) => {
                self.conn_limit.handle_key(key);
            }
            Some(RoleGeneralField::Comment) => {
                self.comment.handle_key(key);
            }
            None => {}
        }
    }

    pub(super) fn handle_priv_key(&mut self, key: KeyEvent) {
        let count = self.priv_count();
        match key.code {
            KeyCode::Up => self.priv_focus = self.priv_focus.saturating_sub(1),
            KeyCode::Down => {
                if self.priv_focus + 1 < count {
                    self.priv_focus += 1;
                }
            }
            KeyCode::Char(' ') | KeyCode::Enter => self.toggle_priv(self.priv_focus),
            _ => {}
        }
    }

    pub(super) fn handle_memberships_key(&mut self, key: KeyEvent) {
        let filtered = self.filtered_roles();
        if self.member_filter_focused {
            match key.code {
                KeyCode::Down | KeyCode::Enter => {
                    if !filtered.is_empty() {
                        self.member_filter_focused = false;
                        self.member_cursor = self.member_cursor.min(filtered.len() - 1);
                    }
                }
                _ => {
                    if self.member_filter.handle_key(key) {
                        self.member_cursor = 0;
                        self.member_scroll = 0;
                    }
                }
            }
            return;
        }

        if filtered.is_empty() {
            self.member_filter_focused = true;
            return;
        }
        self.member_cursor = self.member_cursor.min(filtered.len() - 1);
        match key.code {
            KeyCode::Up => {
                if self.member_cursor == 0 {
                    self.member_filter_focused = true;
                } else {
                    self.member_cursor -= 1;
                }
            }
            KeyCode::Down => {
                if self.member_cursor + 1 < filtered.len() {
                    self.member_cursor += 1;
                }
            }
            KeyCode::Char('/') => {
                self.member_filter_focused = true;
            }
            KeyCode::Char(' ') => {
                let role = filtered[self.member_cursor].clone();
                if self.selected_memberships.remove(&role).is_none() {
                    self.selected_memberships.insert(role, false);
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Enter => {
                let role = filtered[self.member_cursor].clone();
                match self.selected_memberships.get_mut(&role) {
                    Some(admin) => *admin = !*admin,
                    None => {
                        self.selected_memberships.insert(role, true);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_settings_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => {
                self.setting_cursor = self.setting_cursor.saturating_sub(1);
            }
            KeyCode::Down => {
                if self.setting_cursor + 1 < self.settings.len() {
                    self.setting_cursor += 1;
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Char('+') | KeyCode::Char('n') => {
                self.setting_editor = Some(SettingEditor::new_add(true));
            }
            KeyCode::Char('e') | KeyCode::Char('E') | KeyCode::Enter => {
                if let Some(s) = self.settings.get(self.setting_cursor) {
                    self.setting_editor = Some(SettingEditor::new_edit(
                        self.setting_cursor,
                        &s.name,
                        &s.value,
                        s.database.as_deref(),
                        true,
                    ));
                } else {
                    self.setting_editor = Some(SettingEditor::new_add(true));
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
        let sql = match self.generate_sql(tpl, false) {
            Ok(s) => s,
            Err(msg) => {
                self.error = Some(msg);
                return AlterRoleAction::Consumed;
            }
        };
        if sql.trim() == NO_CHANGE_SQL {
            self.error = Some("Aucun changement à appliquer.".into());
            return AlterRoleAction::Consumed;
        }
        let new_name = self.name.trimmed();
        let kind = if self.can_login { NodeKind::LoginRole } else { NodeKind::GroupRole };
        let (task_label, success_status) = if self.is_edit() {
            (
                format!("Modification du rôle « {new_name} »"),
                format!("Rôle « {new_name} » mis à jour."),
            )
        } else {
            (format!("Création du rôle « {new_name} »"), format!("Rôle « {new_name} » créé."))
        };
        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Child { kind, label: new_name },
            success_status,
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: self.maintenance_db.clone(),
            disconnect_db: None,
            renamed_db: None,
            sql,
            transactional: true,
            task_label,
            refresh,
            invalidate_catalog_db: None,
        }))
    }

    pub(super) fn title(&self) -> String {
        match &self.original {
            None => " Nouveau rôle ".into(),
            Some(orig) => format!(" Propriétés du rôle · {} ", orig.name),
        }
    }

    pub(super) fn draw(&mut self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(1), // Onglets
            Constraint::Min(9),    // Contenu de l'onglet actif
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Length(9), // Aperçu SQL en direct
            Constraint::Length(1), // Aide clavier
        ])
        .split(area);

        // Barre d'onglets
        let tab_specs = [
            (RoleTab::General, "1 Général".to_string()),
            (RoleTab::Privileges, "2 Privilèges".to_string()),
            (RoleTab::Memberships, format!("3 Membre de ({})", self.selected_memberships.len())),
            (RoleTab::Settings, format!("4 Paramètres ({})", self.settings.len())),
        ];
        let next = self.setting_editor.is_none().then_some(KeyCode::Tab);
        draw_tab_bar(f, chunks[0], &tab_specs, self.tab, next);

        // Contenu de l'onglet actif
        match self.tab {
            RoleTab::General => self.draw_general(f, chunks[1]),
            RoleTab::Privileges => self.draw_privileges(f, chunks[1]),
            RoleTab::Memberships => self.draw_memberships(f, chunks[1]),
            RoleTab::Settings => self.draw_settings(f, chunks[1]),
        }

        // Bannière d'erreur
        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[2], err);
        }

        // Aperçu SQL
        draw_sql_preview(
            f,
            chunks[3],
            " Aperçu SQL (en direct · mot de passe masqué) ",
            &self.preview_sql,
            self.preview_scroll,
        );

        // Aide clavier contextuelle
        let help = match self.tab {
            RoleTab::Memberships => {
                " Ctrl+S : exécuter · Tab : onglet · Espace : membre · a : ADMIN · / : filtrer · PgUp/PgDn : SQL · Échap : fermer"
            }
            RoleTab::Settings if self.setting_editor.is_some() => {
                " Entrée : valider paramètre · ↑/↓ : champ · Alt+←/→ : base · Échap : annuler saisie"
            }
            RoleTab::Settings => {
                " Ctrl+S : exécuter · Tab : onglet · a/+ : ajouter · e/Entrée : modifier · d/Suppr : supprimer · Échap : fermer"
            }
            _ => {
                " Ctrl+S : exécuter · Tab / Shift+Tab : onglet · ↑/↓ : champ · Espace : cocher · PgUp/PgDn : SQL · Échap : fermer"
            }
        };
        f.render_widget(
            Paragraph::new(help).style(Style::default().fg(Color::DarkGray)),
            chunks[4],
        );
    }

    pub(super) fn draw_general(&self, f: &mut Frame, area: Rect) {
        crate::mouse::arrow_nav();
        let fields = self.general_fields();
        let label_w = 24u16;
        for (i, field) in fields.iter().enumerate() {
            if i as u16 >= area.height {
                break;
            }
            let row = Rect::new(area.x, area.y + i as u16, area.width, 1);
            let focused = self.general_focus == i;
            match field {
                RoleGeneralField::Name => {
                    draw_labeled_input(
                        f,
                        row,
                        "Nom                 : ",
                        label_w,
                        &self.name,
                        focused,
                        "ex. app_reader",
                    );
                }
                RoleGeneralField::Password => {
                    let ph = if self.is_edit() {
                        if self.clear_password {
                            "(effacé — PASSWORD NULL)"
                        } else {
                            "(inchangé — saisir pour modifier)"
                        }
                    } else {
                        "optionnel (masqué ●)"
                    };
                    draw_labeled_masked_input(
                        f,
                        row,
                        "Mot de passe        : ",
                        label_w,
                        &self.password,
                        focused,
                        ph,
                    );
                }
                RoleGeneralField::ClearPassword => {
                    draw_labeled_checkbox(
                        f,
                        row,
                        "Effacer mot de passe: ",
                        label_w,
                        self.clear_password,
                        focused,
                        "PASSWORD NULL (supprime le mot de passe actuel)",
                    );
                }
                RoleGeneralField::ValidUntil => {
                    draw_labeled_input(
                        f,
                        row,
                        "Valide jusqu'au     : ",
                        label_w,
                        &self.valid_until,
                        focused,
                        "ex. 2026-12-31 23:59:59+00 (vide = illimité)",
                    );
                }
                RoleGeneralField::ConnLimit => {
                    draw_labeled_input(
                        f,
                        row,
                        "Limite connexions   : ",
                        label_w,
                        &self.conn_limit,
                        focused,
                        "-1 = illimitée",
                    );
                }
                RoleGeneralField::Comment => {
                    draw_labeled_input(
                        f,
                        row,
                        "Commentaire         : ",
                        label_w,
                        &self.comment,
                        focused,
                        "optionnel",
                    );
                }
            }
        }
    }

    pub(super) fn draw_privileges(&self, f: &mut Frame, area: Rect) {
        let mut items: Vec<(&str, bool, &str)> = vec![
            ("LOGIN       ", self.can_login, "Peut se connecter (rôle de connexion)"),
            (
                "SUPERUSER   ",
                self.superuser,
                "Superutilisateur (contourne toutes les vérifications)",
            ),
            ("CREATEDB    ", self.createdb, "Peut créer des bases de données"),
            ("CREATEROLE  ", self.createrole, "Peut créer / gérer d'autres rôles"),
            ("INHERIT     ", self.inherit, "Hérite des privilèges des rôles membres"),
            ("REPLICATION ", self.replication, "Peut initier une réplication en flux / sauvegarde"),
        ];
        crate::mouse::arrow_nav();
        if self.version_num >= PG_VERSION_9_5 {
            items.push((
                "BYPASSRLS   ",
                self.bypassrls,
                "Contourne les politiques Row-Level Security (PG >= 9.5)",
            ));
        }
        for (i, (label, checked, note)) in items.iter().enumerate() {
            if i as u16 >= area.height {
                break;
            }
            let row = Rect::new(area.x, area.y + i as u16, area.width, 1);
            draw_labeled_checkbox(f, row, label, 14, *checked, self.priv_focus == i, note);
        }
        if self.version_num < PG_VERSION_9_5 && (items.len() as u16) < area.height {
            let row = Rect::new(area.x, area.y + items.len() as u16, area.width, 1);
            f.render_widget(
                Paragraph::new("  BYPASSRLS indisponible (requiert PostgreSQL >= 9.5)")
                    .style(Style::default().fg(Color::DarkGray).italic()),
                row,
            );
        }
    }

    pub(super) fn draw_memberships(&mut self, f: &mut Frame, area: Rect) {
        if area.height < 3 {
            return;
        }
        let parts =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)])
                .split(area);

        draw_labeled_input(
            f,
            parts[0],
            "Filtrer les rôles : ",
            20,
            &self.member_filter,
            self.member_filter_focused,
            "taper pour filtrer, ↓ pour la liste",
        );

        if !self.member_filter_focused {
            crate::mouse::keys(parts[0], vec![KeyCode::Char('/')]);
        }
        let filtered = self.filtered_roles();
        let hdr = format!(
            "  Rôles ({} affiché(s), {} sélectionné(s)) — [x] membre · [A] WITH ADMIN OPTION",
            filtered.len(),
            self.selected_memberships.len()
        );
        f.render_widget(Paragraph::new(hdr).style(Style::default().fg(Color::DarkGray)), parts[1]);

        let list_area = parts[2];
        let visible = list_area.height as usize;
        if filtered.is_empty() {
            f.render_widget(
                Paragraph::new("  Aucun rôle correspondant.")
                    .style(Style::default().fg(Color::DarkGray).italic()),
                list_area,
            );
            return;
        }
        self.member_cursor = self.member_cursor.min(filtered.len() - 1);
        if self.member_cursor < self.member_scroll {
            self.member_scroll = self.member_cursor;
        } else if visible > 0 && self.member_cursor >= self.member_scroll + visible {
            self.member_scroll = self.member_cursor + 1 - visible;
        }

        let end = (self.member_scroll + visible).min(filtered.len());
        for (k, idx) in (self.member_scroll..end).enumerate() {
            // Ligne : sélection ; case [ ] / [x] / [A] : sélection puis Espace.
            let mut keys = if self.member_filter_focused { vec![KeyCode::Down] } else { vec![] };
            keys.extend(crate::mouse::steps(self.member_cursor, idx, KeyCode::Up, KeyCode::Down));
            let y = list_area.y + k as u16;
            crate::mouse::keys(Rect::new(list_area.x, y, list_area.width, 1), keys.clone());
            keys.push(KeyCode::Char(' '));
            crate::mouse::keys(Rect::new(list_area.x + 2, y, 3, 1).intersection(list_area), keys);
        }
        let mut lines = Vec::new();
        for (idx, role) in filtered.iter().enumerate().take(end).skip(self.member_scroll) {
            let is_cur = !self.member_filter_focused && idx == self.member_cursor;
            let (badge, badge_style, suffix) = match self.selected_memberships.get(role) {
                None => ("[ ]", Style::default().fg(Color::DarkGray), ""),
                Some(false) => {
                    ("[x]", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD), "")
                }
                Some(true) => (
                    "[A]",
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    "  WITH ADMIN OPTION",
                ),
            };
            let row_style = if is_cur {
                Style::default().bg(Color::DarkGray).fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(if is_cur { "▸ " } else { "  " }, row_style),
                Span::styled(
                    badge,
                    if is_cur { badge_style.bg(Color::DarkGray) } else { badge_style },
                ),
                Span::styled(format!(" {role}"), row_style),
                Span::styled(
                    suffix,
                    if is_cur {
                        Style::default().fg(Color::Yellow).bg(Color::DarkGray)
                    } else {
                        Style::default().fg(Color::Yellow)
                    },
                ),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list_area);
    }

    pub(super) fn draw_settings(&mut self, f: &mut Frame, area: Rect) {
        if area.height < 3 {
            return;
        }
        if let Some(editor) = &self.setting_editor {
            let title = if editor.editing_idx.is_some() {
                " Modifier le paramètre (ALTER ROLE … SET) "
            } else {
                " Nouveau paramètre (ALTER ROLE … SET) "
            };
            let parts = Layout::vertical([
                Constraint::Length(1),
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
                "ex. statement_timeout, search_path, work_mem",
            );
            draw_labeled_input(
                f,
                parts[2],
                "Valeur           : ",
                20,
                &editor.value,
                editor.focus == SettingEditField::Value,
                "ex. 30s, public, 64MB",
            );
            draw_labeled_input(
                f,
                parts[3],
                "Base (Alt+←/→)   : ",
                20,
                &editor.database,
                editor.focus == SettingEditField::Database,
                "(vide = toutes les bases)",
            );
            crate::mouse::cycle_with(KeyCode::Down);
            if !editor.with_database {
                let focus = usize::from(editor.focus == SettingEditField::Value);
                crate::mouse::fields(focus, 2);
            }
            return;
        }

        let parts = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(area);
        f.render_widget(
            Paragraph::new(
                "  Paramètres ALTER ROLE … SET (a : ajouter · e : modifier · d : supprimer)",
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
            let scope = match &s.database {
                Some(db) => format!(" [base {db}]"),
                None => String::new(),
            };
            let style = if is_cur {
                Style::default().bg(Color::DarkGray).fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(if is_cur { "▸ " } else { "  " }, style),
                Span::styled(format!("{} = {}", s.name, s.value), style),
                Span::styled(
                    scope,
                    if is_cur {
                        Style::default().fg(Color::Cyan).bg(Color::DarkGray)
                    } else {
                        Style::default().fg(Color::Cyan)
                    },
                ),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list_area);
    }
}
