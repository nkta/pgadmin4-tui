//! Panneau `FormPanel` : clavier, exécution.

use super::*;

/// Requête prête à être exécutée en tâche de fond après `Ctrl+S`.
#[derive(Debug, Clone)]
pub struct FormExecuteRequest {
    pub server: usize,
    pub db: String,
    pub task_label: String,
    pub sql: String,
    pub refresh: RefreshPlan,
}

/// Action retournée par `FormPanel::on_key`.
#[derive(Debug)]
pub enum FormAction {
    Consumed,
    Closed(String),
    Execute(Box<FormExecuteRequest>),
}

/// Gestionnaire modal des formulaires d'objets PostgreSQL.
pub struct FormPanel {
    pub(super) templates: Arc<Templates>,
    pub(super) active: Option<ActiveForm>,
    pub(super) pending_refresh: Option<RefreshPlan>,
}

impl FormPanel {
    pub fn new(templates: Arc<Templates>) -> Self {
        Self { templates, active: None, pending_refresh: None }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Ouvre un formulaire à partir d'un [`FormInit`].
    pub fn open(&mut self, init: FormInit) -> String {
        let kind = match init.kind {
            FormInitKind::CreateTable { schema } => {
                FormKind::CreateTable(CreateTableForm::new(schema))
            }
            FormInitKind::AddColumn { schema, table } => {
                FormKind::AddColumn(AddColumnForm::new(schema, table))
            }
            FormInitKind::CreateSchema { default_owner_hint } => {
                FormKind::CreateSchema(CreateSchemaForm::new(default_owner_hint))
            }
            FormInitKind::CreateDatabase { default_owner_hint } => {
                FormKind::CreateDatabase(CreateDatabaseForm::new(default_owner_hint))
            }
            FormInitKind::Rename(target) => FormKind::Rename(RenameForm::new(target)),
            FormInitKind::Drop(target) => FormKind::Drop(DropForm::new(target)),
        };
        let status = match &kind {
            FormKind::CreateTable(f) => {
                format!("Nouvelle table dans {} · Ctrl+S exécuter · Échap annuler", f.schema)
            }
            FormKind::AddColumn(f) => format!(
                "Nouvelle colonne sur {}.{} · Ctrl+S exécuter · Échap annuler",
                f.schema, f.table
            ),
            FormKind::CreateSchema(_) => "Nouveau schéma · Ctrl+S exécuter · Échap annuler".into(),
            FormKind::CreateDatabase(_) => "Nouvelle base · Ctrl+S exécuter · Échap annuler".into(),
            FormKind::Rename(f) => {
                format!("Renommer {} · Ctrl+S exécuter · Échap annuler", f.target.old_name())
            }
            FormKind::Drop(f) => format!(
                "Supprimer {} · tape « {} » puis Ctrl+S · Échap annuler",
                f.target.display_object(),
                f.target.expected_name()
            ),
        };
        self.active = Some(ActiveForm {
            server: init.server,
            db: init.db,
            version_num: init.version_num,
            refresh_parent: init.refresh_parent,
            expand_schema_first: init.expand_schema_first,
            kind,
            error: None,
            submitting: false,
            sql_scroll: 0,
        });
        status
    }

    /// Ferme la modale (après succès) et mémorise le plan de rafraîchissement de l'arbre.
    pub fn on_executed(&mut self, refresh: RefreshPlan) {
        self.active = None;
        self.pending_refresh = Some(refresh);
    }

    /// Affiche une erreur PostgreSQL dans le formulaire sans le fermer (pour permettre de corriger).
    pub fn on_error(&mut self, message: &str) {
        self.pending_refresh = None;
        if let Some(form) = self.active.as_mut() {
            form.submitting = false;
            form.error = Some(message.to_string());
        }
    }

    /// Réinitialise l'état « en cours d'exécution » (ex. annulation de la modale mot de passe).
    pub fn clear_submitting(&mut self) {
        self.pending_refresh = None;
        if let Some(form) = self.active.as_mut() {
            form.submitting = false;
        }
    }

    /// Retourne et consomme le plan de rafraîchissement si le parent correspond.
    pub fn take_pending_refresh_for(&mut self, parent: &NodeKey) -> Option<RefreshPlan> {
        if self.pending_refresh.as_ref().is_some_and(|p| &p.parent_key == parent) {
            self.pending_refresh.take()
        } else {
            None
        }
    }

    /// Gère une touche lorsque la modale de formulaire est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> FormAction {
        let Some(form) = self.active.as_mut() else {
            return FormAction::Consumed;
        };
        if key.code == KeyCode::Esc {
            self.active = None;
            return FormAction::Closed("Formulaire annulé.".into());
        }
        if form.submitting {
            return FormAction::Consumed;
        }
        if key.code == KeyCode::PageDown {
            form.sql_scroll = form.sql_scroll.saturating_add(3);
            return FormAction::Consumed;
        }
        if key.code == KeyCode::PageUp {
            form.sql_scroll = form.sql_scroll.saturating_sub(3);
            return FormAction::Consumed;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit();
        }
        let changed = match &mut form.kind {
            FormKind::CreateTable(f) => f.handle_key(key),
            FormKind::AddColumn(f) => f.handle_key(key),
            FormKind::CreateSchema(f) => f.handle_key(key),
            FormKind::CreateDatabase(f) => f.handle_key(key),
            FormKind::Rename(f) => f.handle_key(key),
            FormKind::Drop(f) => f.handle_key(key),
        };
        if changed {
            form.error = None;
            form.sql_scroll = 0;
        }
        FormAction::Consumed
    }

    pub(super) fn try_submit(&mut self) -> FormAction {
        let Some(form) = self.active.as_mut() else {
            return FormAction::Consumed;
        };
        let build = match &form.kind {
            FormKind::CreateTable(f) => f.build_spec(true).and_then(|spec| {
                let sql = render_create_table(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Création de la table {}", spec.name);
                let status = format!("Table « {}.{} » créée.", spec.schema, spec.name);
                let select = SelectAfter::Child { kind: NodeKind::Table, label: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::AddColumn(f) => f.build_spec().and_then(|spec| {
                let sql = render_add_column(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Ajout de la colonne {}", spec.name);
                let status = format!("Colonne « {} » ajoutée à {}.", spec.name, spec.table);
                let select = SelectAfter::Column { name: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::CreateSchema(f) => f.build_spec().and_then(|spec| {
                let sql = render_create_schema(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Création du schéma {}", spec.name);
                let status = format!("Schéma « {} » créé.", spec.name);
                let select = SelectAfter::Child { kind: NodeKind::Schema, label: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::CreateDatabase(f) => f.build_spec().and_then(|spec| {
                let sql = render_create_database(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Création de la base {}", spec.name);
                let status = format!("Base « {} » créée.", spec.name);
                let select = SelectAfter::Child { kind: NodeKind::Database, label: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::Rename(f) => f.build_spec().and_then(|spec| {
                let sql = render_rename(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let (label, status, select) = match &spec {
                    RenameSpec::Table { old_name, new_name, .. } => (
                        format!("Renommage de {old_name}"),
                        format!("Table « {old_name} » renommée en « {new_name} »."),
                        SelectAfter::Child { kind: NodeKind::Table, label: new_name.clone() },
                    ),
                    RenameSpec::Column { old_name, new_name, .. } => (
                        format!("Renommage de {old_name}"),
                        format!("Colonne « {old_name} » renommée en « {new_name} »."),
                        SelectAfter::Column { name: new_name.clone() },
                    ),
                    RenameSpec::Schema { old_name, new_name } => (
                        format!("Renommage de {old_name}"),
                        format!("Schéma « {old_name} » renommé en « {new_name} »."),
                        SelectAfter::Child { kind: NodeKind::Schema, label: new_name.clone() },
                    ),
                };
                Ok((sql, label, status, select))
            }),
            FormKind::Drop(f) => {
                if !f.is_confirmed() {
                    Err(format!(
                        "Tape exactement « {} » pour confirmer la suppression.",
                        f.target.expected_name()
                    ))
                } else {
                    let spec = f.target.to_spec(f.cascade);
                    render_drop(&self.templates, form.version_num, &spec)
                        .map_err(|e| format!("{e:#}"))
                        .map(|sql| {
                            let obj = f.target.display_object();
                            let kind = f.target.kind_label();
                            let label = format!("Suppression de {obj}");
                            let status = format!("{kind} « {obj} » supprimé(e).");
                            (sql, label, status, SelectAfter::Parent)
                        })
                }
            }
        };

        match build {
            Ok((sql, task_label, success_status, select_after)) => {
                form.submitting = true;
                form.error = None;
                FormAction::Execute(Box::new(FormExecuteRequest {
                    server: form.server,
                    db: form.db.clone(),
                    task_label,
                    sql,
                    refresh: RefreshPlan {
                        parent_key: form.refresh_parent.clone(),
                        expand_schema_first: form.expand_schema_first.clone(),
                        select_after,
                        success_status,
                    },
                }))
            }
            Err(msg) => {
                form.error = Some(msg);
                FormAction::Consumed
            }
        }
    }

    /// Produit le texte d'aperçu SQL en direct pour le formulaire courant.
    pub fn preview_sql(&self) -> (String, bool) {
        let Some(form) = &self.active else {
            return (String::new(), false);
        };
        match &form.kind {
            FormKind::CreateTable(f) => match f.build_spec(false) {
                Ok(spec) => match render_create_table(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::AddColumn(f) => match f.build_spec() {
                Ok(spec) => match render_add_column(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::CreateSchema(f) => match f.build_spec() {
                Ok(spec) => match render_create_schema(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::CreateDatabase(f) => match f.build_spec() {
                Ok(spec) => {
                    match render_create_database(&self.templates, form.version_num, &spec) {
                        Ok(sql) => (sql, true),
                        Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                    }
                }
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::Rename(f) => match f.build_spec() {
                Ok(spec) => match render_rename(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::Drop(f) => {
                let spec = f.target.to_spec(f.cascade);
                match render_drop(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                }
            }
        }
    }

    // ---------- Rendu TUI ----------

    /// Dessine la fenêtre modale du formulaire actif au-dessus de `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let (preview_text, preview_valid) = self.preview_sql();
        let Some(form) = self.active.as_mut() else {
            return;
        };

        let (width_pct, desired_height, border_color, title, footer) = match &form.kind {
            FormKind::CreateTable(t) => (
                92,
                area.height.saturating_sub(2).clamp(16, 32),
                Color::Cyan,
                format!(" Nouvelle table · schéma {} ", t.schema),
                "Tab/↑↓ : champ · Ctrl+A : +col · Ctrl+D : -col · Ctrl+T/Alt+←→ : type · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::AddColumn(c) => (
                82,
                18,
                Color::Cyan,
                format!(" Ajouter une colonne · {}.{} ", c.schema, c.table),
                "Tab/↑↓ : champ · Espace : NOT NULL · Ctrl+T/Alt+←→ : type · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::CreateSchema(_) => (
                76,
                15,
                Color::Cyan,
                format!(" Nouveau schéma · base {} ", form.db),
                "Tab/↑↓ : champ · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::CreateDatabase(_) => (
                76,
                17,
                Color::Cyan,
                " Nouvelle base de données ".into(),
                "Tab/↑↓ : champ · Ctrl+T/Alt+←→ : suggestion · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::Rename(r) => (
                74,
                13,
                Color::Cyan,
                r.target.title(),
                "Ctrl+S : exécuter · Ctrl+U : vider · Échap : annuler",
            ),
            FormKind::Drop(d) => (
                78,
                15,
                Color::LightRed,
                format!(" Supprimer · {} {} ", d.target.kind_label(), d.target.display_object()),
                "Tab/↑↓ : champ · Espace : CASCADE · Ctrl+S : exécuter · Échap : annuler",
            ),
        };

        let popup = centered_rect(area, width_pct, desired_height);
        if popup.width < 20 || popup.height < 8 {
            return;
        }
        f.render_widget(Clear, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color))
            .title(title);
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let has_notice = form.error.is_some() || form.submitting;
        let sql_lines = preview_text.lines().count().max(1) as u16;
        let max_sql_h = match &form.kind {
            FormKind::CreateTable(_) => (inner.height / 3).clamp(5, 10),
            _ => (sql_lines + 2).clamp(4, 7),
        };

        let constraints = if has_notice {
            vec![
                Constraint::Min(3),
                Constraint::Length(1),
                Constraint::Length(max_sql_h),
                Constraint::Length(1),
            ]
        } else {
            vec![Constraint::Min(3), Constraint::Length(max_sql_h), Constraint::Length(1)]
        };
        let chunks = Layout::vertical(constraints).split(inner);

        let (body_area, notice_area, sql_area, footer_area) = if has_notice {
            (chunks[0], Some(chunks[1]), chunks[2], chunks[3])
        } else {
            (chunks[0], None, chunks[1], chunks[2])
        };

        match &mut form.kind {
            FormKind::CreateTable(t) => draw_create_table(f, t, body_area),
            FormKind::AddColumn(c) => draw_add_column(f, c, body_area),
            FormKind::CreateSchema(s) => draw_create_schema(f, s, body_area),
            FormKind::CreateDatabase(d) => draw_create_database(f, d, body_area),
            FormKind::Rename(r) => draw_rename(f, r, body_area),
            FormKind::Drop(d) => draw_drop(f, d, body_area),
        }

        if let Some(n_area) = notice_area {
            if form.submitting {
                f.render_widget(
                    Paragraph::new(" ⏳ Exécution du SQL en cours…")
                        .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            } else if let Some(err) = &form.error {
                f.render_widget(
                    Paragraph::new(format!(" ✗ {err}"))
                        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            }
        }

        draw_sql_preview(f, &preview_text, preview_valid, form.sql_scroll, sql_area);

        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );
    }
}
