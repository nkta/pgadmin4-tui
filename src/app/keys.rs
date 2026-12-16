//! Dispatch des touches : modales, puis zone active (arbre, éditeur, résultats), onglets et fichiers.

use super::*;

/// Touche fictive servant à savoir si un collage atteint la grille (voir `App::on_paste`).
const PASTE_PROBE: KeyCode = KeyCode::F(63);

impl App {
    // ---------- Touches ----------

    pub fn on_key(&mut self, key: KeyEvent) {
        let key = self.keymap.translate(key);
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.request_quit(true);
            return;
        }
        if self.menu.is_some() {
            self.on_menu_key(key);
            return;
        }
        if menu::is_menu_key(&key) && self.open_menu_by_key() {
            return;
        }
        if self.help.open {
            self.help.on_key(key);
            return;
        }
        if self.prefs.is_open() {
            self.on_prefs_key(key);
            return;
        }
        if let Some(p) = &mut self.pgagent {
            if p.on_key(key) {
                self.pgagent = None;
            }
            return;
        }
        if let Some(d) = &mut self.debugger {
            if d.on_key(key) {
                self.debugger = None;
            }
            return;
        }
        if self.paste.is_some() {
            self.on_paste_dialog_key(key);
            return;
        }
        if self.macros.is_open() {
            let act = self.macros.on_key(key);
            self.handle_macro_action(act);
            return;
        }
        if self.macros.is_prefix_active() {
            let act = self.macros.on_prefix_key(key);
            self.handle_macro_action(act);
            return;
        }
        if self.files.is_open() {
            self.on_file_key(key);
            return;
        }
        if self.transactions.is_open() {
            self.on_tx_confirm_key(key);
            return;
        }
        if self.ssh_host_key.is_open() {
            self.on_ssh_host_key(key);
            return;
        }
        if self.auth.is_open() {
            self.on_auth_key(key);
            return;
        }
        if self.forms.is_open() {
            self.on_form_key(key);
            return;
        }
        if self.alter_is_open() {
            self.on_alter_key(key);
            return;
        }
        if self.servers_panel.is_open() {
            self.on_server_panel_key(key);
            return;
        }
        if self.grant.is_open() {
            self.on_grant_key(key);
            return;
        }
        if self.import.is_open() {
            self.on_import_key(key);
            return;
        }
        if self.maintenance.is_open() {
            self.on_maintenance_key(key);
            return;
        }
        if self.schema_diff.is_open() {
            let action = self.schema_diff.on_key(key);
            self.handle_schema_diff_action(action);
            return;
        }
        if self.backup.is_open() {
            if let Some(msg) = self.backup.on_key(key, &self.rt) {
                self.status = msg;
            }
            return;
        }
        if self.tabs.is_confirming_close() {
            let closing_id = self.tabs.close_confirm().map(|c| c.tab_id);
            let had_cursor = closing_id
                .and_then(|id| self.tabs.get_by_id(id))
                .is_some_and(|t| t.pager.has_open_cursor());
            match self.tabs.handle_confirm_key(key) {
                ConfirmAction::Consumed => {}
                ConfirmAction::Closed(msg) => {
                    if let Some(id) = closing_id {
                        self.close_tab_cursor_if(id, had_cursor);
                        self.transactions.remove_tab(id);
                    }
                    self.view = View::Query;
                    self.export.close();
                    self.pager_prompt.close();
                    self.status = msg;
                }
                ConfirmAction::Cancelled(msg) => self.status = msg,
            }
            return;
        }
        if key.code == KeyCode::F(3) {
            self.complete.close();
            self.history.toggle();
            return;
        }
        if key.code == KeyCode::Char('b')
            && key.modifiers == KeyModifiers::CONTROL
            && !self.favorites.open
            && !self.history.open
        {
            self.complete.close();
            self.editor_tools.close();
            self.favorites.open();
            return;
        }
        if self.favorites.open {
            self.on_favorites_key(key);
            return;
        }
        if self.history.open {
            if let HistoryAction::Load(sql) = self.history.on_key(key) {
                self.tabs.active_mut().set_editor_text(&sql);
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = "Requête chargée depuis l'historique.".into();
            }
            return;
        }
        if self.search.open {
            self.on_search_key(key);
            return;
        }
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            return;
        }
        if self.tabs.active().edit.is_modal() {
            self.on_edit_modal_key(key);
            return;
        }
        if self.explain.open {
            self.explain.on_key(key);
            return;
        }
        if self.erd.open {
            self.on_erd_key(key);
            return;
        }
        if self.sessions.is_open() {
            self.on_session_key(key);
            return;
        }
        if self.export.is_modal() {
            let tab = self.tabs.active();
            let exported = tab.grid_view.visible_result(&tab.result);
            if let Some(msg) = self.export.handle_modal_key(key, &exported) {
                let mut status = tab.grid_view.annotate_export_status(msg, &tab.result);
                if status.contains("exporté") {
                    status =
                        pager::annotate_partial_status(status, tab.result.rows.len(), &tab.pager);
                }
                self.status = status;
            }
            return;
        }
        if self.tabs.active().grid_view.is_modal() {
            let tab = self.tabs.active_mut();
            if let Some(msg) =
                tab.grid_view.handle_modal_key(key, &tab.result, &mut tab.result_state)
            {
                self.status = if msg.starts_with("Filtre «") {
                    pager::annotate_partial_status(msg, tab.result.rows.len(), &tab.pager)
                } else {
                    msg
                };
            }
            return;
        }
        if self.pager_prompt.is_open() {
            let action = self.pager_prompt.on_key(key);
            self.handle_pager_prompt_action(action);
            return;
        }
        if self.viewer.is_open() {
            match self.viewer.on_key(key) {
                ViewerAction::Consumed => {}
                ViewerAction::Status(msg) => self.status = msg,
                ViewerAction::Closed => {}
            }
            return;
        }
        if key.code == KeyCode::Esc
            && !self.complete.is_open()
            && self.tabs.active().pager.has_open_cursor()
        {
            self.close_active_cursor_on_esc();
            return;
        }
        if key.code == KeyCode::F(12) {
            self.theme.cycle();
            self.status = format!(
                "Thème : {} (F12 pour changer ; à garder dans {}).",
                self.theme.name.label(),
                crate::theme::default_path().display()
            );
            return;
        }
        if key.code == KeyCode::F(11) {
            self.complete.close();
            self.open_prefs();
            return;
        }
        if key.code == KeyCode::F(1) {
            self.complete.close();
            self.help.open_for(HelpGroup::from_context(self.focus, self.view));
            return;
        }
        if let Some(shortcut) = tabs::match_shortcut(key) {
            self.complete.close();
            self.on_tab_shortcut(shortcut);
            return;
        }
        if files::is_open_shortcut(key) {
            self.complete.close();
            self.on_file_shortcut(FileShortcut::Open);
            return;
        }
        if let Some(shortcut) = transaction::match_shortcut(key) {
            self.complete.close();
            self.on_tx_shortcut(shortcut);
            return;
        }
        if let Some(act) = self.macros.match_shortcut(key) {
            self.complete.close();
            self.handle_macro_action(act);
            return;
        }
        if format::is_format_shortcut(key) {
            self.complete.close();
            self.format_active_editor();
            return;
        }
        if key.code == KeyCode::F(5) {
            self.complete.close();
            if self.focus == Focus::Tree {
                self.refresh_tree_and_catalog();
            } else {
                self.execute_editor();
            }
            return;
        }
        if self.focus != Focus::Tree
            && let Some(action) = crate::script::match_global_shortcut(key)
        {
            self.complete.close();
            match action {
                crate::script::ScriptShortcut::ExecCurrentOrSelection => {
                    self.execute_current_statement();
                }
                other if self.view == View::Query => self.switch_script_result(other),
                _ => {}
            }
            return;
        }
        if key.code == KeyCode::F(7) && !key.modifiers.contains(KeyModifiers::SHIFT) {
            self.complete.close();
            self.explain_editor(false);
            return;
        }
        if (key.code == KeyCode::F(7) && key.modifiers.contains(KeyModifiers::SHIFT))
            || key.code == KeyCode::F(8)
            || key.code == KeyCode::F(19)
        {
            self.complete.close();
            self.explain_editor(true);
            return;
        }
        if key.code == KeyCode::Tab && self.focus != Focus::Editor {
            self.focus = match self.focus {
                Focus::Tree => Focus::Editor,
                Focus::Editor => Focus::Results,
                Focus::Results => Focus::Tree,
            };
            return;
        }
        if self.focus != Focus::Editor
            && self.view == View::Dashboard
            && let KeyCode::Char(c @ '1'..='5') = key.code
        {
            self.sessions.close();
            self.dashboard.tab = Tab::ALL[c as usize - '1' as usize];
            self.dashboard.last_refresh = None; // rafraîchit tout de suite
            self.tabs.active_mut().result = QueryResult::default();
            self.reset_result_view();
            return;
        }
        let res = match self.focus {
            Focus::Tree => self.on_tree_key(key),
            Focus::Editor => {
                self.on_editor_key(key);
                Ok(())
            }
            Focus::Results => {
                self.on_results_key(key);
                Ok(())
            }
        };
        if let Err(e) = res {
            self.status = format!("Erreur : {e:#}");
        }
    }

    pub(super) fn on_tree_key(&mut self, key: KeyEvent) -> Result<()> {
        let on_group =
            self.nodes.get(self.selected).is_some_and(|n| n.kind == NodeKind::ServerGroup);
        if on_group
            && !matches!(
                key.code,
                KeyCode::Char('q' | 'k' | 'j' | 'h' | 'l' | 'A' | '/' | '?')
                    | KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Enter
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::Tab
                    | KeyCode::BackTab
                    | KeyCode::Esc
                    | KeyCode::F(1 | 3 | 5..=12)
            )
        {
            self.status = "Groupe de serveurs : → pour déplier, puis choisis un serveur.".into();
            return Ok(());
        }
        match key.code {
            KeyCode::Char('q') => self.request_quit(false),
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                if self.selected + 1 < self.nodes.len() {
                    self.selected += 1;
                }
            }
            KeyCode::Left | KeyCode::Char('h') => self.collapse_or_parent(),
            KeyCode::Right | KeyCode::Char('l') => self.expand(),
            KeyCode::Enter => match self.nodes.get(self.selected).map(|n| (n.kind, n.expanded)) {
                Some((k, _)) if k.is_relation() => self.preview_table(),
                Some((k, _))
                    if k.is_leaf()
                        && (k.definition_kind().is_some()
                            || DdlKind::from_node_kind(k).is_some()
                            || crate::objects2::DdlKind2::from_node_kind(k).is_some()) =>
                {
                    self.show_definition();
                }
                Some((k, _)) if k.is_leaf() => {}
                Some((_, true)) => self.collapse_or_parent(),
                Some((_, false)) => self.expand(),
                None => {}
            },
            KeyCode::Char('p') => self.properties(),
            KeyCode::Char('g') => self.object_grants(),
            KeyCode::Char('G') => self.open_grant_wizard(),
            KeyCode::Char('c') => self.table_columns()?,
            KeyCode::Char('s') => self.show_definition(),
            KeyCode::Char('S') => self.object_stats(),
            KeyCode::Char('D') => self.object_depends(),
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.open_schema_diff();
            }
            KeyCode::Char('d') => self.toggle_dashboard(),
            KeyCode::Char('/') => self.open_search(),
            KeyCode::Char('n') => self.on_tree_n(),
            KeyCode::Char('N') => self.step_search_match(-1),
            KeyCode::Char('A') => self.open_add_server(),
            KeyCode::Char('E') => self.open_edit_server(),
            KeyCode::Char('X') => self.disconnect_selected_server(),
            KeyCode::Char('B') => self.open_debugger(),
            KeyCode::Char('J') => self.open_pgagent(),
            KeyCode::F(2) => self.open_rename_form(),
            KeyCode::F(4) => self.open_alter_form(),
            KeyCode::Delete => self.on_tree_delete(),
            KeyCode::Char('b') => self.open_backup(),
            KeyCode::Char('R') => self.open_restore(),
            KeyCode::Char('r')
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.open_erd();
            }
            KeyCode::Char('I') => self.open_import(),
            KeyCode::Char('M') => self.open_maintenance(),
            KeyCode::Char('P') => self.open_psql(),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn on_results_key(&mut self, key: KeyEvent) {
        if key.code == PASTE_PROBE {
            if let Some(text) = self.paste_text.take() {
                self.open_paste(text);
            }
            return;
        }
        if self.view == View::Dashboard && self.on_dashboard_session_key(key) {
            return;
        }
        if self.view == View::Query
            && let Some(action) = crate::script::match_results_shortcut(key)
        {
            self.switch_script_result(action);
            return;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                let tab = self.tabs.active_mut();
                if tab.visible_row_count() > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some(sel.saturating_sub(1)));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let tab = self.tabs.active_mut();
                let n = tab.visible_row_count();
                if n > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some((sel + 1).min(n - 1)));
                }
                self.maybe_prefetch_next_page();
            }
            KeyCode::PageUp => {
                let tab = self.tabs.active_mut();
                if tab.visible_row_count() > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some(sel.saturating_sub(20)));
                }
            }
            KeyCode::PageDown => {
                let tab = self.tabs.active_mut();
                let n = tab.visible_row_count();
                if n > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some((sel + 20).min(n - 1)));
                }
                self.maybe_prefetch_next_page();
            }
            KeyCode::Home => {
                let tab = self.tabs.active_mut();
                if tab.visible_row_count() > 0 {
                    tab.result_state.select(Some(0));
                }
            }
            KeyCode::End if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.fetch_all_pages(true, None);
            }
            KeyCode::End => {
                let tab = self.tabs.active_mut();
                let n = tab.visible_row_count();
                if n > 0 {
                    tab.result_state.select(Some(n - 1));
                }
                self.maybe_prefetch_next_page();
            }
            KeyCode::Left | KeyCode::Char('h') => {
                let tab = self.tabs.active_mut();
                tab.edit.move_left(&mut tab.col_offset);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                let tab = self.tabs.active_mut();
                let cols = tab.result.columns.len();
                tab.edit.move_right(cols);
            }
            KeyCode::Char('v')
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                let tab = self.tabs.active();
                self.status = self.viewer.open_cell(
                    &tab.result,
                    tab.selected_original_row(),
                    tab.result_state.selected(),
                    tab.edit.selected_col,
                );
            }
            KeyCode::Char('o') => self.trigger_grid_action(PendingGridAction::Sort),
            KeyCode::Char('f') => self.trigger_grid_action(PendingGridAction::Filter),
            KeyCode::Char('F') => {
                let tab = self.tabs.active_mut();
                self.status = tab.grid_view.clear_filter(&tab.result, &mut tab.result_state);
            }
            KeyCode::Char('e') => self.start_cell_edit(),
            KeyCode::Enter if self.view == View::Query => self.on_results_enter(),
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.save_pending_batch()
            }
            KeyCode::Char('s') if self.view == View::Query => self.open_schema_diff_migration(),
            KeyCode::Char('D') => self.start_row_delete(),
            KeyCode::Char('a') | KeyCode::Char('i') => self.start_row_insert(),
            KeyCode::Char('x') => self.trigger_grid_action(PendingGridAction::Export),
            KeyCode::Char('y') => {
                let tab = self.tabs.active();
                self.status = self.export.copy_cell(
                    &tab.result,
                    tab.selected_original_row(),
                    tab.edit.selected_col,
                );
            }
            KeyCode::Char('Y') => {
                let tab = self.tabs.active();
                self.status = self.export.copy_row(&tab.result, tab.selected_original_row());
            }
            KeyCode::Char('L') => self.toggle_batch_mode(),
            KeyCode::Char('u') if self.tabs.active().pending.enabled => {
                self.status = self.tabs.active_mut().pending.undo_last();
            }
            KeyCode::Char('U') if self.tabs.active().pending.enabled => {
                self.status = self.tabs.active_mut().pending.discard();
            }
            KeyCode::Char('C') => {
                let tab = self.tabs.active();
                let visible = tab.grid_view.visible_result(&tab.result);
                self.status = self.export.copy_grid(&visible);
            }
            KeyCode::Char('g') if self.view == View::Dashboard => {
                self.status = self.dashboard.charts.toggle_visible();
            }
            KeyCode::Char('d') => self.toggle_dashboard(),
            KeyCode::Char('q') => self.request_quit(false),
            _ => {}
        }
    }

    // ---------- Onglets ----------

    pub(super) fn on_tab_shortcut(&mut self, shortcut: TabShortcut) {
        match shortcut {
            TabShortcut::New => {
                let target = self.target_for_new_tab();
                self.tabs.open(target);
                self.ensure_active_catalog();
                self.view = View::Query;
                self.focus = Focus::Editor;
                let idx = self.tabs.active_index() + 1;
                let total = self.tabs.len();
                let title = self.tabs.active().title();
                self.status = format!("Nouvel onglet « {title} » ({idx}/{total})");
            }
            TabShortcut::Close => {
                if self.tabs.len() <= 1 {
                    self.status = "Impossible de fermer le dernier onglet.".into();
                    return;
                }
                let tab = self.tabs.active();
                if tab.tx.has_open_tx() {
                    if self.busy.is_some() {
                        self.status =
                            "Une requête est déjà en cours (Échap pour l'annuler).".into();
                        return;
                    }
                    self.status = self.transactions.open_close_tab(
                        tab.id,
                        tab.title(),
                        tab.tx.status,
                        tab.is_modified(),
                    );
                    return;
                }
                let closing_id = tab.id;
                let had_cursor = tab.pager.has_open_cursor();
                match self.tabs.request_close_active() {
                    CloseOutcome::LastTab => {
                        self.status = "Impossible de fermer le dernier onglet.".into();
                    }
                    CloseOutcome::NeedsConfirm { prompt } => {
                        self.status = prompt;
                    }
                    CloseOutcome::Closed { closed_title, .. } => {
                        self.close_tab_cursor_if(closing_id, had_cursor);
                        self.transactions.remove_tab(closing_id);
                        self.view = View::Query;
                        self.export.close();
                        self.pager_prompt.close();
                        self.status = format!("Onglet « {closed_title} » fermé.");
                    }
                }
            }
            TabShortcut::Next => {
                if self.tabs.next() {
                    self.after_tab_switch();
                }
            }
            TabShortcut::Prev => {
                if self.tabs.prev() {
                    self.after_tab_switch();
                }
            }
            TabShortcut::GoTo(n) => {
                if self.tabs.select_one_based(n) {
                    self.after_tab_switch();
                }
            }
        }
    }

    pub(super) fn target_for_new_tab(&self) -> Option<ConnKey> {
        if let Some(node) = self.nodes.get(self.selected)
            && let Some(db) = &node.db
        {
            return Some((node.server, db.clone()));
        }
        self.tabs.active().target.clone()
    }

    pub(super) fn after_tab_switch(&mut self) {
        self.ensure_active_catalog();
        self.view = View::Query;
        self.sessions.close();
        self.export.close();
        self.pager_prompt.close();
        let idx = self.tabs.active_index() + 1;
        let total = self.tabs.len();
        let tab = self.tabs.active();
        let title = tab.title();
        self.status = match &tab.last_error {
            Some(err) => format!("Onglet {idx}/{total} « {title} » · Erreur : {err}"),
            None => format!("Onglet {idx}/{total} : {title}"),
        };
    }

    // ---------- Collage ----------

    /// Texte collé par le terminal (collage entre crochets).
    ///
    /// Une touche sonde passe par l'aiguillage normal : si elle atteint la grille de résultats
    /// (aucune fenêtre ouverte, focus sur la grille), le texte est proposé à l'insertion ;
    /// sinon il est rejoué touche par touche, comme sans collage entre crochets.
    pub fn on_paste(&mut self, text: String) {
        self.paste_text = Some(text);
        self.on_key(KeyEvent::new(PASTE_PROBE, KeyModifiers::NONE));
        let Some(text) = self.paste_text.take() else { return };
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let code = match c {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        continue;
                    }
                    KeyCode::Enter
                }
                '\n' => KeyCode::Enter,
                '\t' => KeyCode::Tab,
                c => KeyCode::Char(c),
            };
            self.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
    }

    fn open_paste(&mut self, text: String) {
        if self.view != View::Query {
            self.status = "Collage impossible dans le tableau de bord.".into();
            return;
        }
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let tab = self.tabs.active();
        if tab.pending.enabled {
            self.status =
                "Collage indisponible en mode lot : Ctrl+S ou U, puis L pour quitter le mode."
                    .into();
            return;
        }
        let target = match tab.edit.prepare_insert(false) {
            Ok(t) => t,
            Err(msg) => {
                self.status = format!("Collage : {msg}");
                return;
            }
        };
        if !self.guard_write(target.server, crate::server_meta::WriteAction::InsertRow) {
            return;
        }
        match crate::paste::PasteDialog::new(
            target,
            self.tabs.active().result.columns.clone(),
            &text,
        ) {
            Ok(dlg) => {
                self.status = format!(
                    "{}: vérifie les colonnes puis Entrée pour insérer.",
                    dlg.title().trim()
                );
                self.paste = Some(dlg);
            }
            Err(msg) => self.status = msg,
        }
    }

    fn on_paste_dialog_key(&mut self, key: KeyEvent) {
        use crate::paste::PasteAction;
        let Some(dlg) = self.paste.as_mut() else { return };
        match dlg.on_key(key) {
            PasteAction::Consumed => {}
            PasteAction::Cancel(msg) => {
                self.paste = None;
                self.status = msg;
            }
            PasteAction::Submit(req) => {
                self.paste = None;
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Collage de {} ligne(s) dans {}", req.rows.len(), req.table);
                self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                    let rows = crate::paste::paste_rows(&conn, &req).await?;
                    Ok(Outcome::RowsPasted(rows))
                });
            }
        }
    }

    // ---------- Favoris ----------

    /// Sélection de l'éditeur (ou tout son contenu).
    fn editor_selection_or_all(&self) -> String {
        let ed = &self.tabs.active().editor;
        ed.selection_range()
            .filter(|(s, e)| s != e)
            .map(|(s, e)| crate::format::extract_selection(ed.lines(), s, e))
            .unwrap_or_else(|| ed.lines().join("\n"))
    }

    fn on_favorites_key(&mut self, key: KeyEvent) {
        use crate::favorites::FavAction;
        let sql = self.editor_selection_or_all();
        match self.favorites.on_key(key, || sql) {
            FavAction::None => {}
            FavAction::Status(msg) => self.status = msg,
            FavAction::Load(sql) => {
                let editor = &mut self.tabs.active_mut().editor;
                let lines: Vec<String> = sql.split('\n').map(str::to_string).collect();
                crate::editor_tools::set_text_undoable(editor, &lines, (0, 0));
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status =
                    "Favori chargé dans l'éditeur (Ctrl+Z pour revenir au texte précédent).".into();
            }
            FavAction::Insert(sql) => {
                let editor = &mut self.tabs.active_mut().editor;
                editor.insert_str(&sql);
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = "Favori inséré au curseur.".into();
            }
        }
    }

    // ---------- Éditeur ----------

    pub(super) fn on_editor_key(&mut self, key: KeyEvent) {
        use crate::editor_tools::{Mode, Shortcut, ToolAction};
        if self.editor_tools.is_open() {
            match self.editor_tools.on_key(key, &mut self.tabs.active_mut().editor) {
                ToolAction::Consumed => {}
                ToolAction::Closed(msg) => {
                    if let Some(m) = msg {
                        self.status = m;
                    }
                }
                ToolAction::Status(msg) => self.status = msg,
            }
            return;
        }
        if let Some(sc) = crate::editor_tools::match_shortcut(key) {
            self.complete.close();
            let editor = &mut self.tabs.active_mut().editor;
            self.status = match sc {
                Shortcut::Find => self.editor_tools.open(Mode::Find, editor),
                Shortcut::Replace => self.editor_tools.open(Mode::Replace, editor),
                Shortcut::Goto => self.editor_tools.open(Mode::Goto, editor),
                Shortcut::ToggleComment => crate::editor_tools::toggle_comment(editor),
                Shortcut::Undo => {
                    if editor.undo() {
                        String::new()
                    } else {
                        "Rien à annuler.".into()
                    }
                }
                Shortcut::Redo => {
                    if editor.redo() {
                        String::new()
                    } else {
                        "Rien à rétablir.".into()
                    }
                }
            };
            return;
        }
        if let Some(shortcut) = files::match_editor_shortcut(key) {
            self.complete.close();
            self.on_file_shortcut(shortcut);
            return;
        }
        let conn_key = self.current().cloned();
        if let Some(k) = &conn_key
            && let Some(db) = self.conns.get(k).cloned()
        {
            self.complete.load_catalog(k.clone(), db, &self.rt, &self.templates, false);
        }
        match self.complete.on_editor_key(
            key,
            &mut self.tabs.active_mut().editor,
            conn_key.as_ref(),
        ) {
            EditorKeyResult::Consumed => {}
            EditorKeyResult::SwitchFocus => self.focus = Focus::Results,
            EditorKeyResult::LeaveEditor => self.focus = Focus::Tree,
            EditorKeyResult::Status(msg) => self.status = msg,
        }
    }

    // ---------- Formulaires (création, renommage, suppression) ----------

    pub(super) fn on_tree_n(&mut self) {
        if self.open_create_object_form() {
            return;
        }
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        if node.kind == NodeKind::Folder(crate::app::node::Coll::Roles) {
            self.open_new_role_form();
            return;
        }
        let srv = node.server;
        let user = self.servers[srv].user.clone();
        let maint_db = self.servers[srv].dbname.clone();
        let ver = self.server_version(srv).unwrap_or(0);
        match forms::resolve_create(&self.nodes, self.selected, &user, &maint_db, ver) {
            CreateResolution::Open(init) => {
                if self.busy.is_some() {
                    self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
                    return;
                }
                if !self.guard_write(srv, crate::server_meta::WriteAction::CreateObject) {
                    return;
                }
                self.status = self.forms.open(*init);
            }
            CreateResolution::Rejected(msg) => self.status = msg,
            CreateResolution::NotACreateTarget => self.step_search_match(1),
        }
    }

    pub(super) fn on_tree_delete(&mut self) {
        if self.nodes.get(self.selected).is_some_and(|n| n.kind == NodeKind::Server) {
            self.open_delete_server();
        } else if self.nodes.get(self.selected).is_some_and(|n| n.kind.is_role()) {
            self.open_drop_role_form();
        } else {
            self.open_drop_form();
        }
    }

    pub(super) fn on_file_shortcut(&mut self, shortcut: FileShortcut) {
        match shortcut {
            FileShortcut::Open => {
                let tab = self.tabs.active();
                self.status = self.files.start_open(tab.title(), tab.is_modified());
            }
            FileShortcut::Save => {
                let sql = self.tabs.active().editor_sql();
                let action = self.files.start_save(&self.tabs.active().file, &sql);
                self.apply_file_action(action);
            }
            FileShortcut::SaveAs => {
                self.status = self.files.start_save_as(&self.tabs.active().file);
            }
        }
    }

    pub(super) fn on_file_key(&mut self, key: KeyEvent) {
        let sql = self.tabs.active().editor_sql();
        let action = self.files.on_key(key, &sql);
        self.apply_file_action(action);
    }

    pub(super) fn apply_file_action(&mut self, action: FileAction) {
        match action {
            FileAction::Consumed => {}
            FileAction::Status(msg) => self.status = msg,
            FileAction::Opened { path, content, status } => {
                self.tabs.active_mut().open_file(path, &content);
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = status;
            }
            FileAction::Saved { path, content, status } => {
                self.tabs.active_mut().mark_file_saved(path, content);
                self.status = status;
            }
            FileAction::Quit => {
                self.backup.abort();
                self.quit = true;
            }
        }
    }

    /// Touche `Entrée` dans la grille : ouvre le diff unifié Schema Diff si actif, sinon dépendances.
    pub(super) fn on_results_enter(&mut self) {
        if self.tabs.active().schema_diff.is_some() {
            self.open_schema_diff_item();
        } else {
            self.jump_to_depends_row();
        }
    }
}
