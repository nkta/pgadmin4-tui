//! Modale de sélection de la cible et écran de résultats.

use super::*;

// ---------- Modale de sélection de la cible ----------

/// Colonne active dans la modale de choix de cible Schema Diff.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ModalColumn {
    #[default]
    Server,
    Database,
    Schema,
}

impl ModalColumn {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Server => Self::Database,
            Self::Database => Self::Schema,
            Self::Schema => Self::Server,
        }
    }

    pub(super) fn prev(self) -> Self {
        match self {
            Self::Server => Self::Schema,
            Self::Database => Self::Server,
            Self::Schema => Self::Database,
        }
    }
}

/// Action retournée à `App` lors du traitement d'une touche dans la modale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaDiffAction {
    Consumed,
    Closed,
    LoadDatabases { server_idx: usize },
    LoadSchemas { server_idx: usize, db: String },
    RunDiff { source: SchemaEndpoint, target: SchemaEndpoint },
}

/// Modale permettant de choisir le schéma cible (même base, autre base ou autre serveur).
#[derive(Debug, Default)]
pub struct SchemaDiffModal {
    pub(super) open: bool,
    pub(super) source: Option<SchemaEndpoint>,
    pub(super) servers: Vec<String>,
    pub(super) server_idx: usize,
    pub(super) databases: Vec<String>,
    pub(super) db_idx: usize,
    pub(super) schemas: Vec<String>,
    pub(super) schema_idx: usize,
    pub(super) focus: ModalColumn,
    pub(super) loading: Option<String>,
    pub(super) error: Option<String>,
}

impl SchemaDiffModal {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.loading = None;
        self.error = None;
    }

    /// Ouvre la modale avec le schéma source et les listes déjà connues (issues de l'arbre).
    /// Renvoie une éventuelle action de chargement asynchrone si les bases/schémas manquent.
    pub fn open(
        &mut self,
        source: SchemaEndpoint,
        servers: Vec<String>,
        initial_databases: Vec<String>,
        initial_schemas: Vec<String>,
    ) -> SchemaDiffAction {
        self.open = true;
        self.server_idx = source.server_idx.min(servers.len().saturating_sub(1));
        self.servers = servers;
        self.databases = initial_databases;
        self.db_idx = self
            .databases
            .iter()
            .position(|d| d == &source.db)
            .unwrap_or(0);
        self.schemas = initial_schemas;
        // Pré-sélectionne un autre schéma que la source si disponible.
        self.schema_idx = self
            .schemas
            .iter()
            .position(|s| s != &source.schema)
            .unwrap_or(0);
        self.source = Some(source);
        self.error = None;

        if self.databases.is_empty() {
            self.focus = ModalColumn::Database;
            self.loading = Some("Chargement des bases…".into());
            SchemaDiffAction::LoadDatabases { server_idx: self.server_idx }
        } else if self.schemas.is_empty() {
            self.focus = ModalColumn::Schema;
            self.loading = Some("Chargement des schémas…".into());
            SchemaDiffAction::LoadSchemas {
                server_idx: self.server_idx,
                db: self.databases[self.db_idx].clone(),
            }
        } else {
            self.focus = ModalColumn::Schema;
            self.loading = None;
            SchemaDiffAction::Consumed
        }
    }

    /// Reçoit la liste des bases chargées pour `server_idx` et déclenche le chargement des
    /// schémas de la première base si la modale vise toujours ce serveur.
    pub fn set_databases(
        &mut self,
        server_idx: usize,
        databases: Vec<String>,
    ) -> Option<SchemaDiffAction> {
        if !self.open || self.server_idx != server_idx {
            return None;
        }
        self.loading = None;
        self.error = None;
        self.databases = databases;
        self.db_idx = self
            .source
            .as_ref()
            .filter(|s| s.server_idx == server_idx)
            .and_then(|s| self.databases.iter().position(|d| d == &s.db))
            .unwrap_or(0);
        self.schemas.clear();
        self.schema_idx = 0;

        if let Some(db) = self.databases.get(self.db_idx).cloned() {
            self.loading = Some(format!("Chargement des schémas de {db}…"));
            Some(SchemaDiffAction::LoadSchemas { server_idx, db })
        } else {
            self.error = Some("Aucune base accessible sur ce serveur.".into());
            None
        }
    }

    /// Reçoit la liste des schémas chargés pour `(server_idx, db)`.
    pub fn set_schemas(&mut self, server_idx: usize, db: &str, schemas: Vec<String>) {
        if !self.open || self.server_idx != server_idx {
            return;
        }
        if self.databases.get(self.db_idx).map(String::as_str) != Some(db) {
            return;
        }
        self.loading = None;
        self.error = None;
        self.schemas = schemas;
        self.schema_idx = match &self.source {
            Some(src) if src.server_idx == server_idx && src.db == db => {
                self.schemas.iter().position(|s| s != &src.schema).unwrap_or(0)
            }
            _ => 0,
        };
        if self.schemas.is_empty() {
            self.error = Some(format!("Aucun schéma utilisateur dans « {db} »."));
        }
    }

    /// Affiche une erreur survenue pendant le chargement des bases ou schémas.
    pub fn set_error(&mut self, msg: String) {
        self.loading = None;
        self.error = Some(msg);
    }

    /// Gère une touche lorsque la modale est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> SchemaDiffAction {
        match key.code {
            KeyCode::Esc => {
                self.close();
                SchemaDiffAction::Closed
            }
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                self.focus = self.focus.next();
                SchemaDiffAction::Consumed
            }
            KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                self.focus = self.focus.prev();
                SchemaDiffAction::Consumed
            }
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::Char('r') => self.reload_current(),
            KeyCode::Enter => self.confirm(),
            _ => SchemaDiffAction::Consumed,
        }
    }

    pub(super) fn step(&mut self, delta: isize) -> SchemaDiffAction {
        self.error = None;
        match self.focus {
            ModalColumn::Server => {
                if self.servers.is_empty() {
                    return SchemaDiffAction::Consumed;
                }
                let next = (self.server_idx as isize + delta)
                    .clamp(0, self.servers.len().saturating_sub(1) as isize)
                    as usize;
                if next != self.server_idx {
                    self.server_idx = next;
                    self.databases.clear();
                    self.db_idx = 0;
                    self.schemas.clear();
                    self.schema_idx = 0;
                    self.loading = Some("Chargement des bases…".into());
                    return SchemaDiffAction::LoadDatabases { server_idx: self.server_idx };
                }
                SchemaDiffAction::Consumed
            }
            ModalColumn::Database => {
                if self.databases.is_empty() {
                    return SchemaDiffAction::Consumed;
                }
                let next = (self.db_idx as isize + delta)
                    .clamp(0, self.databases.len().saturating_sub(1) as isize)
                    as usize;
                if next != self.db_idx {
                    self.db_idx = next;
                    self.schemas.clear();
                    self.schema_idx = 0;
                    let db = self.databases[self.db_idx].clone();
                    self.loading = Some(format!("Chargement des schémas de {db}…"));
                    return SchemaDiffAction::LoadSchemas { server_idx: self.server_idx, db };
                }
                SchemaDiffAction::Consumed
            }
            ModalColumn::Schema => {
                if self.schemas.is_empty() {
                    return SchemaDiffAction::Consumed;
                }
                self.schema_idx = (self.schema_idx as isize + delta)
                    .clamp(0, self.schemas.len().saturating_sub(1) as isize)
                    as usize;
                SchemaDiffAction::Consumed
            }
        }
    }

    pub(super) fn reload_current(&mut self) -> SchemaDiffAction {
        self.error = None;
        match self.focus {
            ModalColumn::Server | ModalColumn::Database => {
                self.loading = Some("Rechargement des bases…".into());
                SchemaDiffAction::LoadDatabases { server_idx: self.server_idx }
            }
            ModalColumn::Schema => {
                if let Some(db) = self.databases.get(self.db_idx).cloned() {
                    self.loading = Some(format!("Rechargement des schémas de {db}…"));
                    SchemaDiffAction::LoadSchemas { server_idx: self.server_idx, db }
                } else {
                    self.loading = Some("Rechargement des bases…".into());
                    SchemaDiffAction::LoadDatabases { server_idx: self.server_idx }
                }
            }
        }
    }

    pub(super) fn confirm(&mut self) -> SchemaDiffAction {
        if self.loading.is_some() {
            return SchemaDiffAction::Consumed;
        }
        if self.databases.is_empty() {
            self.loading = Some("Chargement des bases…".into());
            return SchemaDiffAction::LoadDatabases { server_idx: self.server_idx };
        }
        if self.schemas.is_empty() {
            let db = self.databases[self.db_idx].clone();
            self.loading = Some(format!("Chargement des schémas de {db}…"));
            return SchemaDiffAction::LoadSchemas { server_idx: self.server_idx, db };
        }
        let Some(source) = self.source.clone() else {
            return SchemaDiffAction::Consumed;
        };
        let target = SchemaEndpoint {
            server_idx: self.server_idx,
            server_name: self.servers.get(self.server_idx).cloned().unwrap_or_default(),
            db: self.databases[self.db_idx].clone(),
            schema: self.schemas[self.schema_idx].clone(),
        };
        if source.same_target(&target) {
            self.error =
                Some("La source et la cible doivent être deux schémas distincts.".into());
            return SchemaDiffAction::Consumed;
        }
        self.close();
        SchemaDiffAction::RunDiff { source, target }
    }

    /// Dessine la modale centrée de sélection de cible Schema Diff.
    pub fn draw(&self, f: &mut Frame, area: Rect) {
        let popup = centered_rect(area, 82, 72);
        f.render_widget(Clear, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" Schema Diff — Choisir le schéma cible ");
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let [header_area, cols_area, msg_area, footer_area] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .areas(inner);

        let src_label = self
            .source
            .as_ref()
            .map(SchemaEndpoint::display_label)
            .unwrap_or_else(|| "—".into());
        let tgt_label = match (
            self.servers.get(self.server_idx),
            self.databases.get(self.db_idx),
            self.schemas.get(self.schema_idx),
        ) {
            (Some(s), Some(d), Some(sc)) => format!("{s} / {d} / {sc}"),
            (Some(s), Some(d), None) => format!("{s} / {d} / …"),
            (Some(s), None, _) => format!("{s} / …"),
            _ => "—".into(),
        };
        let header = Paragraph::new(vec![
            Line::from(vec![
                Span::styled("Source (référence) : ", Style::default().fg(Color::Yellow).bold()),
                Span::raw(src_label),
            ]),
            Line::from(vec![
                Span::styled("Cible (à comparer) : ", Style::default().fg(Color::Cyan).bold()),
                Span::raw(tgt_label),
            ]),
        ]);
        f.render_widget(header, header_area);

        let [c_srv, c_db, c_sch] = Layout::horizontal([
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
        ])
        .areas(cols_area);

        draw_list_column(
            f,
            c_srv,
            " 1. Serveur ",
            &self.servers,
            self.server_idx,
            self.focus == ModalColumn::Server,
        );
        draw_list_column(
            f,
            c_db,
            " 2. Base ",
            &self.databases,
            self.db_idx,
            self.focus == ModalColumn::Database,
        );
        draw_list_column(
            f,
            c_sch,
            " 3. Schéma ",
            &self.schemas,
            self.schema_idx,
            self.focus == ModalColumn::Schema,
        );

        let msg_widget = if let Some(err) = &self.error {
            Paragraph::new(err.as_str())
                .style(Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))
                .wrap(Wrap { trim: true })
        } else if let Some(load) = &self.loading {
            Paragraph::new(load.as_str()).style(Style::default().fg(Color::Yellow))
        } else {
            Paragraph::new(
                "Le script de migration alignera la cible sur la source (cible → source).",
            )
            .style(Style::default().fg(Color::DarkGray))
        };
        f.render_widget(msg_widget, msg_area);

        let footer = Paragraph::new(
            "←/→/Tab : colonne · ↑/↓ : choisir · r : recharger · Entrée : comparer · Échap : fermer",
        )
        .style(Style::default().fg(Color::DarkGray));
        f.render_widget(footer, footer_area);
    }
}

pub(super) fn draw_list_column(
    f: &mut Frame,
    area: Rect,
    title: &str,
    items: &[String],
    selected: usize,
    focused: bool,
) {
    let border_color = if focused { Color::Cyan } else { Color::DarkGray };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let list_items: Vec<ListItem> = if items.is_empty() {
        vec![ListItem::new(Span::styled("(vide)", Style::default().fg(Color::DarkGray)))]
    } else {
        items.iter().map(|s| ListItem::new(s.as_str())).collect()
    };
    let mut state = ListState::default();
    if !items.is_empty() {
        state.select(Some(selected.min(items.len() - 1)));
    }
    let highlight = if focused {
        Style::default().bg(Color::Cyan).fg(Color::Black).add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::REVERSED)
    };
    let list = List::new(list_items).block(block).highlight_style(highlight);
    f.render_stateful_widget(list, area, &mut state);
}

pub(super) fn centered_rect(area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let w = ((area.width as u32 * pct_x as u32) / 100).clamp(50, area.width as u32) as u16;
    let h = ((area.height as u32 * pct_y as u32) / 100).clamp(14, area.height as u32) as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w.min(area.width), h.min(area.height))
}

/// Erreur utilitaire lorsque le nœud sélectionné dans l'arbre n'est pas un schéma.
pub fn not_a_schema_error() -> anyhow::Error {
    anyhow!("Placez-vous sur un schéma dans l'arbre pour lancer Schema Diff (Ctrl+D).")
}
