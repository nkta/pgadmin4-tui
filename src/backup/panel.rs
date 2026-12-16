//! Fenêtre modale et panneau de progression.

use super::*;

// ---------- État de la fenêtre modale et du panneau de progression ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackupField {
    Path,
    Format,
    SchemaOnly,
    DataOnly,
    NoOwner,
    NoPrivileges,
    CleanIfExists,
}

impl BackupField {
    pub(super) const ALL: [Self; 7] = [
        Self::Path,
        Self::Format,
        Self::SchemaOnly,
        Self::DataOnly,
        Self::NoOwner,
        Self::NoPrivileges,
        Self::CleanIfExists,
    ];

    pub(super) fn is_enabled(self, opts: &BackupOptions) -> bool {
        match self {
            Self::CleanIfExists => opts.format == DumpFormat::Plain,
            // Serveur : le format est toujours Plain ; la ligne sert à choisir la portée.
            Self::SchemaOnly | Self::DataOnly => {
                opts.format != DumpFormat::Plain || opts.dumpall_scope.has_databases()
            }
            _ => true,
        }
    }

    pub(super) fn next(self, opts: &BackupOptions, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            let next_idx = idx + step;
            if next_idx >= Self::ALL.len() && !wrap {
                return self;
            }
            let cand = Self::ALL[next_idx % Self::ALL.len()];
            if cand.is_enabled(opts) {
                return cand;
            }
        }
        self
    }

    pub(super) fn prev(self, opts: &BackupOptions, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            if step > idx && !wrap {
                return self;
            }
            let prev_idx = (idx + Self::ALL.len() - step) % Self::ALL.len();
            let cand = Self::ALL[prev_idx];
            if cand.is_enabled(opts) {
                return cand;
            }
        }
        self
    }
}

pub(super) struct BackupFormState {
    pub(super) server: Server,
    pub(super) server_version_num: Option<u32>,
    pub(super) target: BackupTarget,
    pub(super) path_input: TextArea<'static>,
    pub(super) options: BackupOptions,
    pub(super) focused: BackupField,
    pub(super) tool_status: ToolStatus,
    pub(super) probe_rx: Option<Receiver<ToolStatus>>,
    pub(super) error: Option<String>,
    /// Confirmation d'écrasement si le fichier cible existe déjà.
    pub(super) confirm_overwrite: Option<(String, PathBuf)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RestoreField {
    Path,
    Format,
    Clean,
    NoOwner,
    NoPrivileges,
    SchemaOnly,
    DataOnly,
    ExitOnError,
    SingleTransaction,
    Jobs,
}

impl RestoreField {
    pub(super) const ALL: [Self; 10] = [
        Self::Path,
        Self::Format,
        Self::Clean,
        Self::NoOwner,
        Self::SingleTransaction,
        Self::NoPrivileges,
        Self::SchemaOnly,
        Self::DataOnly,
        Self::ExitOnError,
        Self::Jobs,
    ];

    pub(super) fn is_enabled(self, is_plain_sql: bool) -> bool {
        match self {
            Self::Clean
            | Self::NoOwner
            | Self::NoPrivileges
            | Self::SchemaOnly
            | Self::DataOnly
            | Self::Jobs => !is_plain_sql,
            _ => true,
        }
    }

    pub(super) fn next(self, is_plain_sql: bool, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            let next_idx = idx + step;
            if next_idx >= Self::ALL.len() && !wrap {
                return self;
            }
            let cand = Self::ALL[next_idx % Self::ALL.len()];
            if cand.is_enabled(is_plain_sql) {
                return cand;
            }
        }
        self
    }

    pub(super) fn prev(self, is_plain_sql: bool, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            if step > idx && !wrap {
                return self;
            }
            let prev_idx = (idx + Self::ALL.len() - step) % Self::ALL.len();
            let cand = Self::ALL[prev_idx];
            if cand.is_enabled(is_plain_sql) {
                return cand;
            }
        }
        self
    }
}

pub(super) struct RestoreConfirm {
    pub(super) display_path: String,
    pub(super) resolved_path: PathBuf,
    pub(super) format: ResolvedRestoreFormat,
    pub(super) spec: CommandSpec,
}

pub(super) struct RestoreFormState {
    pub(super) server: Server,
    pub(super) server_version_num: Option<u32>,
    pub(super) db: String,
    pub(super) path_input: TextArea<'static>,
    pub(super) options: RestoreOptions,
    pub(super) focused: RestoreField,
    pub(super) pg_restore_status: ToolStatus,
    pub(super) psql_status: ToolStatus,
    pub(super) probe_rx: Option<Receiver<(ToolStatus, ToolStatus)>>,
    pub(super) error: Option<String>,
    pub(super) confirm: Option<RestoreConfirm>,
}

impl RestoreFormState {
    /// Format pressenti en temps réel pour adapter l'affichage de la modale.
    pub(super) fn inferred_format(&self) -> Option<ResolvedRestoreFormat> {
        let raw = self.path_input.lines().join("");
        let trimmed = raw.trim();
        match self.options.format {
            RestoreFormat::Custom => Some(ResolvedRestoreFormat::Custom),
            RestoreFormat::Tar => Some(ResolvedRestoreFormat::Tar),
            RestoreFormat::Directory => Some(ResolvedRestoreFormat::Directory),
            RestoreFormat::PlainSql => Some(ResolvedRestoreFormat::PlainSql),
            RestoreFormat::Auto => {
                if trimmed.is_empty() {
                    return None;
                }
                let path = expand_user_path(trimmed).ok()?;
                resolve_restore_format(RestoreFormat::Auto, &path).ok()
            }
        }
    }

    pub(super) fn is_plain_sql(&self) -> bool {
        matches!(self.inferred_format(), Some(ResolvedRestoreFormat::PlainSql))
    }

    pub(super) fn active_tool(&self) -> PgTool {
        match self.inferred_format() {
            Some(ResolvedRestoreFormat::PlainSql) => PgTool::Psql,
            _ => PgTool::PgRestore,
        }
    }

    pub(super) fn status_for(&self, tool: PgTool) -> &ToolStatus {
        match tool {
            PgTool::Psql => &self.psql_status,
            _ => &self.pg_restore_status,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum OperationKind {
    Backup { target: BackupTarget, format: DumpFormat },
    Restore { db: String, format: ResolvedRestoreFormat },
}

impl OperationKind {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Backup { .. } => "Sauvegarde",
            Self::Restore { .. } => "Restauration",
        }
    }

    pub(super) fn target_desc(&self) -> String {
        match self {
            Self::Backup { target, format } => {
                format!("{} · {}", target.display(), format.short_label())
            }
            Self::Restore { db, format } => format!("Base « {db} » · {}", format.label()),
        }
    }
}

pub(super) enum RunState {
    Running { cancel_tx: Option<oneshot::Sender<()>>, cancelling: bool, rx: Receiver<ProcEvent> },
    Finished(RunSummary),
}

pub(super) struct ProcessView {
    pub(super) kind: OperationKind,
    pub(super) server_name: String,
    pub(super) tool: PgTool,
    pub(super) display_path: String,
    pub(super) command_preview: String,
    pub(super) started: Instant,
    pub(super) lines: Vec<LogLine>,
    pub(super) dropped_lines: usize,
    pub(super) scroll: usize,
    pub(super) auto_scroll: bool,
    pub(super) last_viewport_height: usize,
    pub(super) state: RunState,
}

impl ProcessView {
    pub(super) fn is_running(&self) -> bool {
        matches!(self.state, RunState::Running { .. })
    }

    pub(super) fn push_line(&mut self, line: LogLine) {
        if self.lines.len() >= MAX_LOG_LINES {
            self.lines.remove(0);
            self.dropped_lines += 1;
            self.scroll = self.scroll.saturating_sub(1);
        }
        self.lines.push(line);
        if self.auto_scroll {
            self.scroll_to_bottom();
        }
    }

    pub(super) fn max_scroll(&self) -> usize {
        let vh = self.last_viewport_height.max(1);
        self.lines.len().saturating_sub(vh)
    }

    pub(super) fn scroll_to_bottom(&mut self) {
        self.scroll = self.max_scroll();
    }

    pub(super) fn final_status_message(&self) -> String {
        let op = self.kind.title();
        match &self.state {
            RunState::Running { .. } => format!("{op} en cours…"),
            RunState::Finished(sum) if sum.cancelled => {
                format!("{op} annulée après {}.", format_duration(sum.duration))
            }
            RunState::Finished(sum) if sum.success => {
                let size = sum
                    .file_size
                    .as_ref()
                    .map(|s| format!(" · {}", s.display()))
                    .unwrap_or_default();
                format!(
                    "{op} terminée ({}{size}) : {}",
                    format_duration(sum.duration),
                    self.display_path
                )
            }
            RunState::Finished(sum) => {
                let code =
                    sum.exit_code.map(|c| format!("code {c}")).unwrap_or_else(|| "erreur".into());
                let detail = sum.errors.last().map(|e| format!(" — {e}")).unwrap_or_default();
                format!("{op} échouée ({code}, {}){detail}", format_duration(sum.duration))
            }
        }
    }
}

#[derive(Default)]
pub(super) enum Mode {
    #[default]
    Idle,
    BackupForm(Box<BackupFormState>),
    RestoreForm(Box<RestoreFormState>),
    Running(Box<ProcessView>),
}

/// État global du panneau de sauvegarde et de restauration.
#[derive(Default)]
pub struct BackupPanel {
    pub(super) mode: Mode,
}

impl BackupPanel {
    /// Vrai si une fenêtre modale de sauvegarde/restauration ou le panneau d'exécution est ouvert.
    pub fn is_open(&self) -> bool {
        !matches!(self.mode, Mode::Idle)
    }

    /// Interrompt proprement un éventuel processus en cours (ex. à la sortie via `Ctrl+C`).
    pub fn abort(&mut self) {
        if let Mode::Running(view) = &mut self.mode
            && let RunState::Running { cancel_tx, .. } = &mut view.state
            && let Some(tx) = cancel_tx.take()
        {
            let _ = tx.send(());
        }
        self.mode = Mode::Idle;
    }

    /// Ouvre la fenêtre modale de sauvegarde (`b` sur une base, un schéma ou une table).
    pub fn open_backup(
        &mut self,
        server: Server,
        server_version_num: Option<u32>,
        target: BackupTarget,
        rt: &Runtime,
    ) -> String {
        let is_server = target.is_server();
        let default_path = match &target {
            BackupTarget::Server { name, .. } => {
                apply_format_extension(&default_backup_path(name), DumpFormat::Plain)
            }
            _ => default_backup_path(target.db()),
        };
        let tool = if is_server { PgTool::PgDumpall } else { PgTool::PgDump };
        let (tx, rx) = channel();
        let bin_dir = server.pg_bin_dir.clone();
        rt.spawn(async move {
            let status = probe_tool(tool, bin_dir, server_version_num).await;
            let _ = tx.send(status);
        });

        let desc = target.display();
        self.mode = Mode::BackupForm(Box::new(BackupFormState {
            server,
            server_version_num,
            target,
            path_input: new_single_line_textarea(&default_path),
            options: BackupOptions {
                format: if is_server { DumpFormat::Plain } else { DumpFormat::default() },
                ..Default::default()
            },
            focused: BackupField::Path,
            tool_status: ToolStatus::Checking,
            probe_rx: Some(rx),
            error: None,
            confirm_overwrite: None,
        }));
        format!("Sauvegarde ({desc}) · Entrée : lancer · Échap : annuler")
    }

    /// Ouvre la fenêtre modale de restauration (`R` sur une base).
    pub fn open_restore(
        &mut self,
        server: Server,
        server_version_num: Option<u32>,
        db: String,
        rt: &Runtime,
    ) -> String {
        let (tx, rx) = channel();
        let bin_dir = server.pg_bin_dir.clone();
        rt.spawn(async move {
            let (r_status, p_status) = tokio::join!(
                probe_tool(PgTool::PgRestore, bin_dir.clone(), server_version_num),
                probe_tool(PgTool::Psql, bin_dir, server_version_num),
            );
            let _ = tx.send((r_status, p_status));
        });

        let msg = format!("Restauration dans « {db} » · Entrée : confirmer · Échap : annuler");
        self.mode = Mode::RestoreForm(Box::new(RestoreFormState {
            server,
            server_version_num,
            db,
            path_input: new_single_line_textarea(""),
            options: RestoreOptions::default(),
            focused: RestoreField::Path,
            pg_restore_status: ToolStatus::Checking,
            psql_status: ToolStatus::Checking,
            probe_rx: Some(rx),
            error: None,
            confirm: None,
        }));
        msg
    }

    /// Appelé à chaque tour de boucle : récupère les détections d'outils et les lignes du processus.
    pub fn tick(&mut self) -> Option<String> {
        match &mut self.mode {
            Mode::Idle => None,
            Mode::BackupForm(form) => {
                let status = form.probe_rx.as_ref().and_then(|rx| rx.try_recv().ok())?;
                form.probe_rx = None;
                let msg = status.blocking_error();
                form.tool_status = status;
                msg
            }
            Mode::RestoreForm(form) => {
                let (r_status, p_status) =
                    form.probe_rx.as_ref().and_then(|rx| rx.try_recv().ok())?;
                form.probe_rx = None;
                form.pg_restore_status = r_status;
                form.psql_status = p_status;
                let active = form.active_tool();
                form.status_for(active).blocking_error()
            }
            Mode::Running(view) => {
                let mut finished = None;
                let mut new_lines = Vec::new();
                if let RunState::Running { rx, .. } = &view.state {
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            ProcEvent::Line(l) => new_lines.push(l),
                            ProcEvent::Done(sum) => {
                                finished = Some(sum);
                                break;
                            }
                        }
                    }
                }
                for line in new_lines {
                    view.push_line(line);
                }
                if let Some(sum) = finished {
                    view.state = RunState::Finished(sum);
                    if view.auto_scroll {
                        view.scroll_to_bottom();
                    }
                    return Some(view.final_status_message());
                }
                None
            }
        }
    }

    /// Traite une touche lorsque la modale ou le panneau de progression est ouvert.
    pub fn on_key(&mut self, key: KeyEvent, rt: &Runtime) -> Option<String> {
        match &mut self.mode {
            Mode::Idle => None,
            Mode::BackupForm(_) => self.on_backup_form_key(key, rt),
            Mode::RestoreForm(_) => self.on_restore_form_key(key, rt),
            Mode::Running(_) => self.on_running_key(key),
        }
    }

    pub(super) fn on_backup_form_key(&mut self, key: KeyEvent, rt: &Runtime) -> Option<String> {
        let Mode::BackupForm(form) = &mut self.mode else {
            return None;
        };

        // Confirmation d'écrasement si le fichier cible existe déjà.
        if let Some((display_path, resolved_path)) = form.confirm_overwrite.clone() {
            match key.code {
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    form.confirm_overwrite = None;
                    let spec = build_backup_command(
                        &form.server,
                        &form.target,
                        &resolved_path,
                        &form.options,
                    );
                    let server_name = form.server.name.clone();
                    let kind = OperationKind::Backup {
                        target: form.target.clone(),
                        format: form.options.format,
                    };
                    self.start_process(rt, kind, server_name, display_path, resolved_path, spec);
                    return Some("Sauvegarde en cours… (Échap pour annuler)".into());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    form.confirm_overwrite = None;
                    return Some("Écrasement annulé.".into());
                }
                _ => return None,
            }
        }

        if key.code == KeyCode::Esc {
            self.mode = Mode::Idle;
            return Some("Sauvegarde annulée.".into());
        }

        if key.code == KeyCode::Enter
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
        {
            return self.try_launch_backup(rt);
        }

        match key.code {
            KeyCode::Down => {
                form.focused = form.focused.next(&form.options, false);
                return None;
            }
            KeyCode::Up => {
                form.focused = form.focused.prev(&form.options, false);
                return None;
            }
            KeyCode::Tab => {
                form.focused = form.focused.next(&form.options, true);
                return None;
            }
            KeyCode::BackTab => {
                form.focused = form.focused.prev(&form.options, true);
                return None;
            }
            _ => {}
        }

        form.error = None;
        match form.focused {
            BackupField::Path => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
                    form.path_input = new_single_line_textarea("");
                    return None;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('j') | KeyCode::Char('m'))
                {
                    return None;
                }
                form.path_input.input(key);
                let current = form.path_input.lines().join("");
                if form.target.is_server() {
                    return None;
                }
                if let Some(inferred) = DumpFormat::from_extension(Path::new(current.trim())) {
                    form.options.format = inferred;
                }
            }
            BackupField::Format if form.target.is_server() => {
                let forward = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => Some(true),
                    KeyCode::Left | KeyCode::Char('h') => Some(false),
                    _ => None,
                };
                if let Some(fwd) = forward {
                    form.options.dumpall_scope = form.options.dumpall_scope.step(fwd);
                }
            }
            BackupField::Format => {
                let next_fmt = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => {
                        Some(form.options.format.next())
                    }
                    KeyCode::Left | KeyCode::Char('h') => Some(form.options.format.prev()),
                    KeyCode::Char('c') | KeyCode::Char('C') => Some(DumpFormat::Custom),
                    KeyCode::Char('p') | KeyCode::Char('P') => Some(DumpFormat::Plain),
                    KeyCode::Char('d') | KeyCode::Char('D') => Some(DumpFormat::Directory),
                    KeyCode::Char('t') | KeyCode::Char('T') => Some(DumpFormat::Tar),
                    _ => None,
                };
                if let Some(fmt) = next_fmt {
                    form.options.format = fmt;
                    let current = form.path_input.lines().join("");
                    let updated = apply_format_extension(&current, fmt);
                    form.path_input = new_single_line_textarea(&updated);
                }
            }
            BackupField::SchemaOnly => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.schema_only = !form.options.schema_only;
                    if form.options.schema_only {
                        form.options.data_only = false;
                    }
                }
            }
            BackupField::DataOnly => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.data_only = !form.options.data_only;
                    if form.options.data_only {
                        form.options.schema_only = false;
                        form.options.clean_if_exists = false;
                    }
                }
            }
            BackupField::NoOwner => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.no_owner = !form.options.no_owner;
                }
            }
            BackupField::NoPrivileges => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.no_privileges = !form.options.no_privileges;
                }
            }
            BackupField::CleanIfExists => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x'))
                    && form.options.format == DumpFormat::Plain
                {
                    form.options.clean_if_exists = !form.options.clean_if_exists;
                    if form.options.clean_if_exists {
                        form.options.data_only = false;
                    }
                }
            }
        }
        None
    }

    pub(super) fn try_launch_backup(&mut self, rt: &Runtime) -> Option<String> {
        let Mode::BackupForm(form) = &mut self.mode else {
            return None;
        };

        if let Some(err) = form.tool_status.blocking_error() {
            form.error = Some(err.clone());
            return Some(err);
        }

        let display_path = form.path_input.lines().join("").trim().to_string();
        let resolved_path = match expand_user_path(&display_path) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("{e:#}");
                form.error = Some(msg.clone());
                return Some(msg);
            }
        };

        if let Some(parent) = resolved_path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            let msg = format!("Le dossier parent « {} » n'existe pas.", parent.display());
            form.error = Some(msg.clone());
            return Some(msg);
        }

        if form.options.format == DumpFormat::Directory {
            if resolved_path.exists() {
                if !resolved_path.is_dir() {
                    let msg = "Le chemin cible existe déjà et n'est pas un dossier.".to_string();
                    form.error = Some(msg.clone());
                    return Some(msg);
                }
                let non_empty =
                    fs::read_dir(&resolved_path).ok().and_then(|mut it| it.next()).is_some();
                if non_empty {
                    let msg =
                        "Le dossier cible existe déjà et n'est pas vide (pg_dump -Fd exige un dossier vide ou inexistant)."
                            .to_string();
                    form.error = Some(msg.clone());
                    return Some(msg);
                }
            }
        } else if resolved_path.is_dir() {
            let msg = "Le chemin cible est un dossier existant : choisis le format Directory ou un nom de fichier.".to_string();
            form.error = Some(msg.clone());
            return Some(msg);
        } else if resolved_path.exists() {
            let msg = format!("Le fichier « {display_path} » existe déjà. Écraser ? (o/n)");
            form.confirm_overwrite = Some((display_path, resolved_path));
            return Some(msg);
        }

        let spec = build_backup_command(&form.server, &form.target, &resolved_path, &form.options);
        let server_name = form.server.name.clone();
        let kind =
            OperationKind::Backup { target: form.target.clone(), format: form.options.format };
        self.start_process(rt, kind, server_name, display_path, resolved_path, spec);
        Some("Sauvegarde en cours… (Échap pour annuler)".into())
    }

    pub(super) fn on_restore_form_key(&mut self, key: KeyEvent, rt: &Runtime) -> Option<String> {
        let Mode::RestoreForm(form) = &mut self.mode else {
            return None;
        };

        // Confirmation explicite avant toute restauration.
        if let Some(confirm) = form.confirm.take() {
            match key.code {
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    let server_name = form.server.name.clone();
                    let kind =
                        OperationKind::Restore { db: form.db.clone(), format: confirm.format };
                    self.start_process(
                        rt,
                        kind,
                        server_name,
                        confirm.display_path,
                        confirm.resolved_path,
                        confirm.spec,
                    );
                    return Some("Restauration en cours… (Échap pour annuler)".into());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    return Some("Confirmation annulée.".into());
                }
                _ => {
                    form.confirm = Some(confirm);
                    return None;
                }
            }
        }

        if key.code == KeyCode::Esc {
            self.mode = Mode::Idle;
            return Some("Restauration annulée.".into());
        }

        if key.code == KeyCode::Enter
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
        {
            return self.prepare_restore_confirm();
        }

        let is_plain = form.is_plain_sql();
        match key.code {
            KeyCode::Down => {
                form.focused = form.focused.next(is_plain, false);
                return None;
            }
            KeyCode::Up => {
                form.focused = form.focused.prev(is_plain, false);
                return None;
            }
            KeyCode::Tab => {
                form.focused = form.focused.next(is_plain, true);
                return None;
            }
            KeyCode::BackTab => {
                form.focused = form.focused.prev(is_plain, true);
                return None;
            }
            _ => {}
        }

        form.error = None;
        match form.focused {
            RestoreField::Path => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
                    form.path_input = new_single_line_textarea("");
                    return None;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('j') | KeyCode::Char('m'))
                {
                    return None;
                }
                form.path_input.input(key);
            }
            RestoreField::Format => {
                let next_fmt = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => {
                        Some(form.options.format.next())
                    }
                    KeyCode::Left | KeyCode::Char('h') => Some(form.options.format.prev()),
                    KeyCode::Char('a') | KeyCode::Char('A') => Some(RestoreFormat::Auto),
                    KeyCode::Char('c') | KeyCode::Char('C') => Some(RestoreFormat::Custom),
                    KeyCode::Char('t') | KeyCode::Char('T') => Some(RestoreFormat::Tar),
                    KeyCode::Char('d') | KeyCode::Char('D') => Some(RestoreFormat::Directory),
                    KeyCode::Char('p')
                    | KeyCode::Char('P')
                    | KeyCode::Char('s')
                    | KeyCode::Char('S') => Some(RestoreFormat::PlainSql),
                    _ => None,
                };
                if let Some(fmt) = next_fmt {
                    form.options.format = fmt;
                }
            }
            RestoreField::Clean => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) && !is_plain {
                    form.options.clean = !form.options.clean;
                }
            }
            RestoreField::NoOwner => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) && !is_plain {
                    form.options.no_owner = !form.options.no_owner;
                }
            }
            RestoreField::SingleTransaction => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.single_transaction = !form.options.single_transaction;
                }
            }
            RestoreField::NoPrivileges
            | RestoreField::SchemaOnly
            | RestoreField::DataOnly
            | RestoreField::ExitOnError => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    let o = &mut form.options;
                    match form.focused {
                        RestoreField::NoPrivileges if !is_plain => {
                            o.no_privileges = !o.no_privileges
                        }
                        RestoreField::SchemaOnly if !is_plain => {
                            o.schema_only = !o.schema_only;
                            o.data_only &= !o.schema_only;
                        }
                        RestoreField::DataOnly if !is_plain => {
                            o.data_only = !o.data_only;
                            o.schema_only &= !o.data_only;
                        }
                        RestoreField::ExitOnError => o.exit_on_error = !o.exit_on_error,
                        _ => {}
                    }
                }
            }
            RestoreField::Jobs => {
                let forward = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => Some(true),
                    KeyCode::Left | KeyCode::Char('h') => Some(false),
                    _ => None,
                };
                if let (Some(fwd), false) = (forward, is_plain) {
                    let i = RESTORE_JOBS
                        .iter()
                        .position(|&j| j == form.options.jobs.max(1))
                        .unwrap_or(0);
                    let n = RESTORE_JOBS.len();
                    form.options.jobs =
                        RESTORE_JOBS[if fwd { (i + 1) % n } else { (i + n - 1) % n }];
                }
            }
        }
        None
    }

    pub(super) fn prepare_restore_confirm(&mut self) -> Option<String> {
        let Mode::RestoreForm(form) = &mut self.mode else {
            return None;
        };

        let display_path = form.path_input.lines().join("").trim().to_string();
        let resolved_path = match expand_user_path(&display_path) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("{e:#}");
                form.error = Some(msg.clone());
                return Some(msg);
            }
        };

        if !resolved_path.exists() {
            let msg = format!("Fichier ou dossier introuvable : « {display_path} ».");
            form.error = Some(msg.clone());
            return Some(msg);
        }

        let format = match resolve_restore_format(form.options.format, &resolved_path) {
            Ok(f) => f,
            Err(e) => {
                let msg = format!("{e:#}");
                form.error = Some(msg.clone());
                return Some(msg);
            }
        };

        if format == ResolvedRestoreFormat::Directory && !resolved_path.is_dir() {
            let msg = "Le format Directory attend un dossier de sauvegarde.".to_string();
            form.error = Some(msg.clone());
            return Some(msg);
        }
        if format != ResolvedRestoreFormat::Directory && resolved_path.is_dir() {
            let msg = "Le chemin est un dossier : choisis le format Auto ou Directory.".to_string();
            form.error = Some(msg.clone());
            return Some(msg);
        }

        let tool = format.tool();
        if let Some(err) = form.status_for(tool).blocking_error() {
            form.error = Some(err.clone());
            return Some(err);
        }

        let spec =
            build_restore_command(&form.server, &form.db, &resolved_path, format, &form.options);
        form.confirm = Some(RestoreConfirm { display_path, resolved_path, format, spec });
        Some(format!("Confirmer la restauration dans « {} » ? (o/n)", form.db))
    }

    pub(super) fn start_process(
        &mut self,
        rt: &Runtime,
        kind: OperationKind,
        server_name: String,
        display_path: String,
        resolved_path: PathBuf,
        spec: CommandSpec,
    ) {
        let tool = spec.tool;
        let command_preview = format_command_preview(&spec);
        let (rx, cancel_tx) = spawn_process(rt, spec, resolved_path);
        self.mode = Mode::Running(Box::new(ProcessView {
            kind,
            server_name,
            tool,
            display_path,
            command_preview,
            started: Instant::now(),
            lines: Vec::new(),
            dropped_lines: 0,
            scroll: 0,
            auto_scroll: true,
            last_viewport_height: 10,
            state: RunState::Running { cancel_tx: Some(cancel_tx), cancelling: false, rx },
        }));
    }

    pub(super) fn on_running_key(&mut self, key: KeyEvent) -> Option<String> {
        let Mode::Running(view) = &mut self.mode else {
            return None;
        };

        match key.code {
            KeyCode::Esc => {
                if view.is_running() {
                    if let RunState::Running { cancel_tx, cancelling, .. } = &mut view.state
                        && !*cancelling
                    {
                        *cancelling = true;
                        if let Some(tx) = cancel_tx.take() {
                            let _ = tx.send(());
                        }
                        view.push_line(LogLine {
                            text: "Annulation demandée — arrêt du processus…".into(),
                            is_err: true,
                        });
                    }
                    return Some("Annulation du processus en cours…".into());
                }
                let msg = view.final_status_message();
                self.mode = Mode::Idle;
                return Some(msg);
            }
            KeyCode::Enter | KeyCode::Char('q') if !view.is_running() => {
                let msg = view.final_status_message();
                self.mode = Mode::Idle;
                return Some(msg);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                view.auto_scroll = false;
                view.scroll = view.scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let max = view.max_scroll();
                view.scroll = (view.scroll + 1).min(max);
                if view.scroll >= max {
                    view.auto_scroll = true;
                }
            }
            KeyCode::PageUp => {
                view.auto_scroll = false;
                let step = view.last_viewport_height.saturating_sub(2).max(1);
                view.scroll = view.scroll.saturating_sub(step);
            }
            KeyCode::PageDown => {
                let max = view.max_scroll();
                let step = view.last_viewport_height.saturating_sub(2).max(1);
                view.scroll = (view.scroll + step).min(max);
                if view.scroll >= max {
                    view.auto_scroll = true;
                }
            }
            KeyCode::Home => {
                view.auto_scroll = false;
                view.scroll = 0;
            }
            KeyCode::End => {
                view.auto_scroll = true;
                view.scroll_to_bottom();
            }
            _ => {}
        }
        None
    }

    // ---------- Rendu TUI ----------

    /// Dessine la fenêtre modale ou le panneau de progression au-dessus de la zone principale.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        match &mut self.mode {
            Mode::Idle => {}
            Mode::BackupForm(form) => draw_backup_form(f, form, area),
            Mode::RestoreForm(form) => draw_restore_form(f, form, area),
            Mode::Running(view) => draw_running_panel(f, view, area),
        }
    }
}

pub(super) fn draw_backup_form(f: &mut Frame, form: &mut BackupFormState, area: Rect) {
    let popup = centered_rect(area, 86, 19);
    if popup.width < 20 || popup.height < 8 {
        return;
    }
    crate::mouse::popup(f, popup);

    let title = format!(" Sauvegarde ({}) — {} ", form.server.name, form.target.display());
    let border_color = if form.error.is_some() || form.confirm_overwrite.is_some() {
        Color::Yellow
    } else {
        Color::Cyan
    };
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height < 6 || inner.width < 12 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1), // 0: statut binaire
        Constraint::Length(1), // 1: label fichier
        Constraint::Length(1), // 2: saisie chemin
        Constraint::Length(1), // 3: format
        Constraint::Length(1), // 4: espace
        Constraint::Length(1), // 5: schema_only
        Constraint::Length(1), // 6: data_only
        Constraint::Length(1), // 7: no_owner
        Constraint::Length(1), // 8: no_privileges
        Constraint::Length(1), // 9: clean_if_exists
        Constraint::Length(1), // 10: espace
        Constraint::Length(1), // 11: aperçu commande
        Constraint::Length(1), // 12: erreur éventuelle
        Constraint::Min(1),    // 13: aide
    ])
    .areas::<14>(inner);

    // 0: Statut de détection pg_dump
    let tool = if form.target.is_server() { PgTool::PgDumpall } else { PgTool::PgDump };
    let (tool_text, tool_color) = form.tool_status.summary_line(tool, form.server_version_num);
    f.render_widget(Paragraph::new(tool_text).style(Style::default().fg(tool_color)), chunks[0]);

    // 1-2: Chemin du fichier
    let path_focused = form.focused == BackupField::Path && form.confirm_overwrite.is_none();
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if path_focused { "▸ " } else { "  " },
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::styled("Fichier cible", field_label_style(path_focused, true)),
            Span::styled(
                " (extension → format automatique) :",
                Style::default().fg(Color::DarkGray),
            ),
        ])),
        chunks[1],
    );

    form.path_input.set_placeholder_text("~/sauvegarde.dump");
    form.path_input.set_cursor_line_style(Style::default());
    form.path_input.set_cursor_style(if path_focused {
        Style::default().reversed()
    } else {
        Style::default()
    });
    let input_rect = Rect {
        x: chunks[2].x.saturating_add(2),
        y: chunks[2].y,
        width: chunks[2].width.saturating_sub(2),
        height: 1,
    };
    f.render_widget(&form.path_input, input_rect);
    crate::mouse::auto_field(chunks[1], path_focused, None);
    crate::mouse::auto_extra(input_rect, None, 0);

    // 3: Format
    let fmt_focused = form.focused == BackupField::Format && form.confirm_overwrite.is_none();
    let mut fmt_spans = vec![
        Span::styled(
            if fmt_focused { "▸ " } else { "  " },
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if form.target.is_server() { "Contenu : " } else { "Format : " },
            field_label_style(fmt_focused, true),
        ),
    ];
    let pick = |selected: bool| {
        if selected && fmt_focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        }
    };
    if form.target.is_server() {
        for scope in DumpallScope::ALL {
            fmt_spans.push(Span::styled(
                format!(" {} ", scope.label()),
                pick(form.options.dumpall_scope == scope),
            ));
            fmt_spans.push(Span::raw(" "));
        }
        fmt_spans.push(Span::styled("(SQL)", Style::default().fg(Color::DarkGray)));
    }
    for fmt in DumpFormat::ALL.into_iter().filter(|_| !form.target.is_server()) {
        let selected = form.options.format == fmt;
        let style = if selected && fmt_focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        fmt_spans.push(Span::styled(format!(" {} ", fmt.short_label()), style));
        fmt_spans.push(Span::raw(" "));
    }
    let current = if form.target.is_server() {
        DumpallScope::ALL.iter().position(|&s| s == form.options.dumpall_scope)
    } else {
        DumpFormat::ALL.iter().position(|&s| s == form.options.format)
    };
    let line = Line::from(fmt_spans);
    crate::mouse::auto_field(chunks[3], fmt_focused, None);
    crate::mouse::auto_choices(
        chunks[3],
        &line,
        &[2, 4, 6, 8],
        current.unwrap_or(0),
        KeyCode::Right,
    );
    f.render_widget(Paragraph::new(line), chunks[3]);

    // 5-9: Options cochables
    let plain = form.options.format == DumpFormat::Plain;
    let with_data = BackupField::SchemaOnly.is_enabled(&form.options);
    draw_checkbox(
        f,
        chunks[5],
        form.focused == BackupField::SchemaOnly && form.confirm_overwrite.is_none(),
        form.options.schema_only && with_data,
        with_data,
        "Schéma seul (--schema-only)",
    );
    draw_checkbox(
        f,
        chunks[6],
        form.focused == BackupField::DataOnly && form.confirm_overwrite.is_none(),
        form.options.data_only && with_data,
        with_data,
        "Données seules (--data-only)",
    );
    draw_checkbox(
        f,
        chunks[7],
        form.focused == BackupField::NoOwner && form.confirm_overwrite.is_none(),
        form.options.no_owner,
        true,
        "Sans propriétaire (--no-owner)",
    );
    draw_checkbox(
        f,
        chunks[8],
        form.focused == BackupField::NoPrivileges && form.confirm_overwrite.is_none(),
        form.options.no_privileges,
        true,
        "Sans privilèges (--no-privileges)",
    );
    draw_checkbox(
        f,
        chunks[9],
        form.focused == BackupField::CleanIfExists && form.confirm_overwrite.is_none(),
        form.options.clean_if_exists && plain,
        plain,
        if plain {
            "Nettoyer avant création (--clean --if-exists)"
        } else {
            "Nettoyer avant création (--clean --if-exists · format plain uniquement)"
        },
    );

    // 11: Aperçu de la commande
    let preview_path = form.path_input.lines().join("");
    let preview_spec = build_backup_command(
        &form.server,
        &form.target,
        Path::new(preview_path.trim()),
        &form.options,
    );
    let cmd_text = format!("Commande : {}", format_command_preview(&preview_spec));
    f.render_widget(
        Paragraph::new(cmd_text).style(Style::default().fg(Color::DarkGray)),
        chunks[11],
    );

    // 12: Erreur éventuelle
    if let Some(err) = &form.error {
        f.render_widget(
            Paragraph::new(err.as_str()).style(Style::default().fg(Color::Yellow)),
            chunks[12],
        );
    }

    // 13: Aide
    let hint = "↑/↓ Tab : champ · ←/→ : format · Espace : cocher · Ctrl+U : vider · Entrée : lancer · Échap : annuler";
    f.render_widget(Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)), chunks[13]);

    // Surcouche de confirmation d'écrasement si besoin
    if let Some((display_path, _)) = &form.confirm_overwrite {
        draw_confirm_dialog(
            f,
            popup,
            " Confirmer l'écrasement ",
            vec![
                Line::from(format!("Le fichier « {display_path} » existe déjà.")),
                Line::from(vec![
                    Span::raw("Écraser ? "),
                    Span::styled(
                        "o",
                        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" : oui · "),
                    Span::styled(
                        "n / Échap",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" : non"),
                ]),
            ],
        );
    }
}

pub(super) fn draw_restore_form(f: &mut Frame, form: &mut RestoreFormState, area: Rect) {
    let popup = centered_rect(area, 86, 22);
    if popup.width < 20 || popup.height < 8 {
        return;
    }
    crate::mouse::popup(f, popup);

    let title = format!(" Restauration ({}) — Base « {} » ", form.server.name, form.db);
    let border_color =
        if form.error.is_some() || form.confirm.is_some() { Color::Yellow } else { Color::Cyan };
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height < 6 || inner.width < 12 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1), // 0: statut outil actif
        Constraint::Length(1), // 1: label fichier
        Constraint::Length(1), // 2: saisie chemin
        Constraint::Length(1), // 3: format
        Constraint::Length(1), // 4: espace
        Constraint::Length(1), // 5: --clean
        Constraint::Length(1), // 6: --no-owner
        Constraint::Length(1), // 7: --single-transaction
        Constraint::Length(1), // 8: espace
        Constraint::Length(1), // 9: aperçu commande
        Constraint::Length(1), // 10: erreur
        Constraint::Min(1),    // 11: aide
    ])
    .areas::<12>(inner);
    // Options avancées : insérées après --single-transaction (lignes 8 à 12 de la fenêtre).
    let base = inner;
    let row = |i: u16| Rect { x: base.x, y: base.y + i, width: base.width, height: 1 };
    let chunks = {
        let extra = 5u16;
        if inner.height < 12 + extra {
            chunks
        } else {
            let mut c = chunks;
            for (k, i) in [(8usize, 8 + extra), (9, 9 + extra), (10, 10 + extra)] {
                c[k] = row(i);
            }
            c[11] = Rect { y: base.y + 11 + extra, height: inner.height - 11 - extra, ..c[11] };
            c
        }
    };
    let advanced = inner.height >= 17;

    let active_tool = form.active_tool();
    let (tool_text, tool_color) =
        form.status_for(active_tool).summary_line(active_tool, form.server_version_num);
    f.render_widget(Paragraph::new(tool_text).style(Style::default().fg(tool_color)), chunks[0]);

    let has_confirm = form.confirm.is_some();
    let path_focused = form.focused == RestoreField::Path && !has_confirm;
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if path_focused { "▸ " } else { "  " },
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::styled("Fichier ou dossier source", field_label_style(path_focused, true)),
            Span::styled(" (.dump, .tar, .sql ou dossier) :", Style::default().fg(Color::DarkGray)),
        ])),
        chunks[1],
    );

    form.path_input.set_placeholder_text("~/sauvegarde.dump ou ~/sauvegarde.sql");
    form.path_input.set_cursor_line_style(Style::default());
    form.path_input.set_cursor_style(if path_focused {
        Style::default().reversed()
    } else {
        Style::default()
    });
    let input_rect = Rect {
        x: chunks[2].x.saturating_add(2),
        y: chunks[2].y,
        width: chunks[2].width.saturating_sub(2),
        height: 1,
    };
    f.render_widget(&form.path_input, input_rect);
    crate::mouse::auto_field(chunks[1], path_focused, None);
    crate::mouse::auto_extra(input_rect, None, 0);

    let fmt_focused = form.focused == RestoreField::Format && !has_confirm;
    let mut fmt_spans = vec![
        Span::styled(
            if fmt_focused { "▸ " } else { "  " },
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::styled("Format : ", field_label_style(fmt_focused, true)),
    ];
    for fmt in RestoreFormat::ALL {
        let selected = form.options.format == fmt;
        let style = if selected && fmt_focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        fmt_spans.push(Span::styled(format!(" {} ", fmt.short_label()), style));
        fmt_spans.push(Span::raw(" "));
    }
    if form.options.format == RestoreFormat::Auto
        && let Some(resolved) = form.inferred_format()
    {
        fmt_spans.push(Span::styled(
            format!("→ {}", resolved.label()),
            Style::default().fg(Color::Yellow),
        ));
    }
    let line = Line::from(fmt_spans);
    let current = RestoreFormat::ALL.iter().position(|&s| s == form.options.format);
    crate::mouse::auto_field(chunks[3], fmt_focused, None);
    crate::mouse::auto_choices(
        chunks[3],
        &line,
        &[2, 4, 6, 8, 10],
        current.unwrap_or(0),
        KeyCode::Right,
    );
    f.render_widget(Paragraph::new(line), chunks[3]);

    let is_plain = form.is_plain_sql();
    draw_checkbox(
        f,
        chunks[5],
        form.focused == RestoreField::Clean && !has_confirm,
        form.options.clean && !is_plain,
        !is_plain,
        if is_plain {
            "Nettoyer avant restauration (--clean --if-exists · pg_restore uniquement)"
        } else {
            "Nettoyer avant restauration (--clean --if-exists)"
        },
    );
    draw_checkbox(
        f,
        chunks[6],
        form.focused == RestoreField::NoOwner && !has_confirm,
        form.options.no_owner && !is_plain,
        !is_plain,
        if is_plain {
            "Sans propriétaire (--no-owner · pg_restore uniquement)"
        } else {
            "Sans propriétaire (--no-owner)"
        },
    );
    draw_checkbox(
        f,
        chunks[7],
        form.focused == RestoreField::SingleTransaction && !has_confirm,
        form.options.single_transaction,
        true,
        "Une seule transaction (--single-transaction)",
    );
    if advanced {
        let o = &form.options;
        let only = |s: &'static str| {
            if is_plain { format!("{s} · pg_restore uniquement") } else { s.to_string() }
        };
        let rows: [(RestoreField, bool, bool, String); 4] = [
            (
                RestoreField::NoPrivileges,
                o.no_privileges && !is_plain,
                !is_plain,
                only("Sans privilèges (--no-privileges)"),
            ),
            (
                RestoreField::SchemaOnly,
                o.schema_only && !is_plain,
                !is_plain,
                only("Schéma seul (--schema-only)"),
            ),
            (
                RestoreField::DataOnly,
                o.data_only && !is_plain,
                !is_plain,
                only("Données seules (--data-only)"),
            ),
            (
                RestoreField::ExitOnError,
                o.exit_on_error,
                true,
                if is_plain {
                    "Arrêt à la première erreur (ON_ERROR_STOP)".into()
                } else {
                    "Arrêt à la première erreur (--exit-on-error)".into()
                },
            ),
        ];
        for (i, (field, checked, enabled, label)) in rows.into_iter().enumerate() {
            draw_checkbox(
                f,
                row(8 + i as u16),
                form.focused == field && !has_confirm,
                checked,
                enabled,
                &label,
            );
        }
        let jobs_focused = form.focused == RestoreField::Jobs && !has_confirm;
        let fmt = form.inferred_format().unwrap_or(ResolvedRestoreFormat::Custom);
        let mut spans = vec![
            Span::styled(
                if jobs_focused { "▸ " } else { "  " },
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Processus parallèles (--jobs) : ",
                field_label_style(jobs_focused, !is_plain),
            ),
        ];
        for j in RESTORE_JOBS {
            let sel = o.jobs.max(1) == j;
            let style = if sel && jobs_focused {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if sel {
                Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(format!(" {j} "), style));
            spans.push(Span::raw(" "));
        }
        if o.jobs > 1 && o.effective_jobs(fmt) == 1 {
            spans.push(Span::styled(
                "(ignoré : transaction unique ou format tar)",
                Style::default().fg(Color::DarkGray),
            ));
        }
        let line = Line::from(spans);
        if !is_plain {
            let current = RESTORE_JOBS.iter().position(|&j| j == o.jobs.max(1)).unwrap_or(0);
            let opts: Vec<usize> = (0..RESTORE_JOBS.len()).map(|i| 2 + 2 * i).collect();
            crate::mouse::auto_field(row(12), jobs_focused, None);
            crate::mouse::auto_choices(row(12), &line, &opts, current, KeyCode::Right);
        }
        f.render_widget(Paragraph::new(line), row(12));
    } else {
        // Champs atteignables au clavier mais non affichés (fenêtre trop basse).
        crate::mouse::auto_skip(if is_plain { 1 } else { 5 });
    }

    let preview_path = form.path_input.lines().join("");
    let preview_fmt = form.inferred_format().unwrap_or(ResolvedRestoreFormat::Custom);
    let preview_spec = build_restore_command(
        &form.server,
        &form.db,
        Path::new(preview_path.trim()),
        preview_fmt,
        &form.options,
    );
    let cmd_text = format!("Commande : {}", format_command_preview(&preview_spec));
    f.render_widget(
        Paragraph::new(cmd_text).style(Style::default().fg(Color::DarkGray)),
        chunks[9],
    );

    if let Some(err) = &form.error {
        f.render_widget(
            Paragraph::new(err.as_str()).style(Style::default().fg(Color::Yellow)),
            chunks[10],
        );
    }

    let hint =
        "↑/↓ Tab : champ · ←/→ : format · Espace : cocher · Entrée : confirmer · Échap : annuler";
    f.render_widget(Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)), chunks[11]);

    // Boîte de confirmation explicite avant restauration
    if let Some(confirm) = &form.confirm {
        draw_confirm_dialog(
            f,
            popup,
            " Confirmer la restauration ",
            vec![
                Line::from(vec![
                    Span::styled(
                        "Attention : ",
                        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!("cette opération va modifier la base « {} ».", form.db)),
                ]),
                Line::from(format!(
                    "Source : {} ({})",
                    confirm.display_path,
                    confirm.format.label()
                )),
                Line::from(vec![
                    Span::raw("Lancer ? "),
                    Span::styled(
                        "o",
                        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" : oui, restaurer · "),
                    Span::styled(
                        "n / Échap",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" : annuler"),
                ]),
            ],
        );
    }
}

pub(super) fn draw_running_panel(f: &mut Frame, view: &mut ProcessView, area: Rect) {
    let w = (area.width * 92 / 100).max(40).min(area.width);
    let h = (area.height * 88 / 100).max(12).min(area.height);
    let popup = centered_rect(area, w, h);
    if popup.width < 16 || popup.height < 8 {
        return;
    }
    crate::mouse::popup(f, popup);

    let (title, border_color) = match &view.state {
        RunState::Running { cancelling, .. } => {
            const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let ms = view.started.elapsed().as_millis();
            let spin = SPIN[(ms / 100) as usize % 10];
            let suffix = if *cancelling { " · annulation…" } else { "" };
            (
                format!(
                    " {spin} {} en cours ({}) · {}{suffix} ",
                    view.kind.title(),
                    view.tool.binary_name(),
                    format_duration(view.started.elapsed())
                ),
                Color::Cyan,
            )
        }
        RunState::Finished(sum) if sum.cancelled => (
            format!(" ⚠ {} annulée ({}) ", view.kind.title(), view.tool.binary_name()),
            Color::Yellow,
        ),
        RunState::Finished(sum) if sum.success => (
            format!(" ✓ {} terminée ({}) ", view.kind.title(), view.tool.binary_name()),
            Color::Green,
        ),
        RunState::Finished(_) => {
            (format!(" ✗ {} échouée ({}) ", view.kind.title(), view.tool.binary_name()), Color::Red)
        }
    };

    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height < 4 || inner.width < 10 {
        return;
    }

    let summary_height = match &view.state {
        RunState::Running { .. } => 0,
        RunState::Finished(sum) => {
            let err_lines = if sum.errors.is_empty() { 0 } else { sum.errors.len().min(4) + 1 };
            (3 + err_lines).min(inner.height.saturating_sub(4) as usize) as u16
        }
    };

    let [header_area, log_area, summary_area, footer_area] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(2),
        Constraint::Length(summary_height),
        Constraint::Length(1),
    ])
    .areas(inner);

    // En-tête : cible, fichier et commande
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Cible : ", Style::default().fg(Color::DarkGray)),
            Span::raw(format!("{} · {} · ", view.server_name, view.kind.target_desc())),
            Span::styled(&view.display_path, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::styled("Commande : ", Style::default().fg(Color::DarkGray)),
            Span::styled(&view.command_preview, Style::default().fg(Color::Gray)),
        ]),
    ];
    f.render_widget(Paragraph::new(header_lines), header_area);

    // Journal défilant
    let log_block =
        Block::bordered().border_style(Style::default().fg(Color::DarkGray)).title(format!(
            " Progression ({} ligne(s){}{}) ",
            view.lines.len(),
            if view.dropped_lines > 0 {
                format!(", {} masquée(s)", view.dropped_lines)
            } else {
                String::new()
            },
            if view.auto_scroll { " · suivi auto" } else { "" }
        ));
    let log_inner = log_block.inner(log_area);
    f.render_widget(log_block, log_area);

    let vh = log_inner.height.max(1) as usize;
    view.last_viewport_height = vh;
    let max_scroll = view.max_scroll();
    if view.auto_scroll || view.scroll > max_scroll {
        view.scroll = max_scroll;
    }

    let visible: Vec<Line> = if view.lines.is_empty() {
        vec![Line::from(Span::styled(
            if view.is_running() {
                "En attente de la sortie du processus…"
            } else {
                "(aucune sortie)"
            },
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        view.lines
            .iter()
            .skip(view.scroll)
            .take(vh)
            .map(|l| {
                let style = if is_error_line(&l.text) {
                    Style::default().fg(Color::Red)
                } else if is_warning_line(&l.text) {
                    Style::default().fg(Color::Yellow)
                } else if l.is_err {
                    Style::default().fg(Color::Gray)
                } else {
                    Style::default().fg(Color::White)
                };
                Line::from(Span::styled(l.text.as_str(), style))
            })
            .collect()
    };
    f.render_widget(Paragraph::new(visible), log_inner);

    // Résumé final une fois terminé
    if let RunState::Finished(sum) = &view.state
        && summary_area.height >= 2
    {
        let sum_block =
            Block::bordered().border_style(Style::default().fg(border_color)).title(" Résumé ");
        let sum_inner = sum_block.inner(summary_area);
        f.render_widget(sum_block, summary_area);

        let code_str = match (sum.cancelled, sum.exit_code, &sum.spawn_error) {
            (true, _, _) => "annulé (processus tué)".to_string(),
            (false, Some(c), _) => c.to_string(),
            (false, None, Some(_)) => "échec de lancement".to_string(),
            (false, None, None) => "interrompu par signal".to_string(),
        };
        let size_str =
            sum.file_size.as_ref().map(FileSizeInfo::display).unwrap_or_else(|| "—".into());

        let mut lines = vec![Line::from(vec![
            Span::styled("Durée : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format_duration(sum.duration),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled("Taille : ", Style::default().fg(Color::DarkGray)),
            Span::styled(size_str, Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("   "),
            Span::styled("Code de sortie : ", Style::default().fg(Color::DarkGray)),
            Span::styled(code_str, Style::default().fg(border_color).add_modifier(Modifier::BOLD)),
        ])];

        if !sum.errors.is_empty() {
            lines.push(Line::from(Span::styled(
                "Dernières erreurs :",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )));
            for err in sum.errors.iter().rev().take(4).rev() {
                lines.push(Line::from(Span::styled(
                    format!("  • {err}"),
                    Style::default().fg(Color::LightRed),
                )));
            }
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), sum_inner);
    }

    // Barre d'aide du panneau
    let footer = if view.is_running() {
        "↑/↓ PgUp/PgDn Home/End : défiler · Échap : annuler et tuer le processus"
    } else {
        "↑/↓ PgUp/PgDn Home/End : défiler · Entrée / Échap : fermer"
    };
    f.render_widget(
        Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
        footer_area,
    );
}

pub(super) fn draw_checkbox(
    f: &mut Frame,
    area: Rect,
    focused: bool,
    checked: bool,
    enabled: bool,
    label: &str,
) {
    if enabled {
        crate::mouse::auto_field(area, focused, Some(KeyCode::Char(' ')));
    }
    let prefix = if focused { "▸ " } else { "  " };
    let mark = if checked { "[x] " } else { "[ ] " };
    let mark_style = if !enabled {
        Style::default().fg(Color::DarkGray)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let line = Line::from(vec![
        Span::styled(prefix, Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::styled(mark, mark_style),
        Span::styled(label, field_label_style(focused, enabled)),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

pub(super) fn field_label_style(focused: bool, enabled: bool) -> Style {
    if !enabled {
        Style::default().fg(Color::DarkGray)
    } else if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    }
}

pub(super) fn draw_confirm_dialog(f: &mut Frame, parent: Rect, title: &str, lines: Vec<Line<'_>>) {
    let height = (lines.len() as u16).saturating_add(2);
    let popup = centered_rect(parent, 74, height);
    if popup.width < 12 || popup.height < 3 {
        return;
    }
    crate::mouse::popup(f, popup);
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Yellow))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

pub(super) fn new_single_line_textarea(initial: &str) -> TextArea<'static> {
    let mut ta = TextArea::from([initial.to_string()]);
    ta.move_cursor(CursorMove::End);
    ta
}

pub(super) fn centered_rect(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(max_height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect { x, y, width: w, height: h }
}
