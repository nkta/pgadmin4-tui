//! Tableau de bord et sessions, transactions manuelles, authentification (mot de passe, clé d'hôte SSH).

use super::*;

impl App {
    // ---------- Tableau de bord ----------

    pub(super) fn toggle_dashboard(&mut self) {
        self.sessions.close();
        if self.view == View::Dashboard {
            self.view = View::Query;
            self.tabs.active_mut().edit.clear_source();
            self.tabs.active_mut().result = QueryResult::default();
            self.reset_result_view();
            self.status = "Tableau de bord fermé.".into();
            return;
        }
        // Cible et périmètre : nœud sélectionné dans l'arbre (serveur ou base), sinon connexion courante.
        let Some((target, scope)) = crate::charts::resolve_dashboard_target(
            &self.nodes,
            self.selected,
            &self.servers,
            self.current(),
        ) else {
            self.status = "Aucun serveur configuré.".into();
            return;
        };
        self.tabs.active_mut().target = Some(target);
        self.view = View::Dashboard;
        self.tabs.active_mut().edit.clear_source();
        self.dashboard.set_scope(Some(scope));
        self.dashboard.reset();
        self.tabs.active_mut().result = QueryResult::default();
        self.reset_result_view();
        self.focus = Focus::Results;
    }

    pub(super) fn refresh_dashboard(&mut self) {
        let Some((srv, db)) = self.current().cloned() else {
            return;
        };
        let tab = self.dashboard.tab;
        let did = self.dashboard.did();
        self.spawn(srv, &db, tab.title(), move |conn, tpl| async move {
            Ok(Outcome::Dashboard(dashboard::fetch(&conn, &tpl, tab, did).await?))
        });
    }

    pub(super) fn own_server_pids(&self, srv: usize) -> Vec<i32> {
        let mut pids: Vec<i32> = self
            .conns
            .iter()
            .filter(|((s, _), _)| *s == srv)
            .map(|(_, d)| d.backend_pid)
            .collect();
        pids.extend(self.transactions.pids_for_server(srv));
        pids
    }

    pub(super) fn on_dashboard_session_key(&mut self, key: KeyEvent) -> bool {
        let Some((srv, db)) = self.current().cloned() else {
            return false;
        };
        let own_pids = self.own_server_pids(srv);
        let dtab = self.dashboard.tab;
        let tab = self.tabs.active();
        let action = self.sessions.handle_dashboard_key(
            key,
            dtab,
            &tab.result,
            tab.selected_original_row(),
            &own_pids,
        );
        match action {
            DashboardKeyAction::NotHandled => false,
            DashboardKeyAction::Status(msg) => {
                self.status = msg;
                true
            }
            DashboardKeyAction::FetchDetail { pid } => {
                self.spawn(srv, &db, format!("Détail session PID {pid}"), move |conn, tpl| async move {
                    let detail = sessions::fetch_detail(&conn, &tpl, pid, &own_pids).await?;
                    Ok(Outcome::SessionDetailReady { pid, detail })
                });
                true
            }
            DashboardKeyAction::FetchForConfirm { signal, pid } => {
                self.spawn(srv, &db, format!("Session PID {pid}"), move |conn, tpl| async move {
                    let detail = sessions::fetch_detail(&conn, &tpl, pid, &own_pids).await?;
                    Ok(Outcome::SessionConfirmReady { signal, pid, detail })
                });
                true
            }
        }
    }

    pub(super) fn on_session_key(&mut self, key: KeyEvent) {
        match self.sessions.on_key(key) {
            SessionAction::Consumed => {}
            SessionAction::Status(msg) => self.status = msg,
            SessionAction::Closed(msg) => {
                if let Some(m) = msg {
                    self.status = m;
                }
            }
            SessionAction::ExecuteSignal { signal, pid } => {
                let Some((srv, db)) = self.current().cloned() else {
                    self.status = "Aucune connexion active.".into();
                    return;
                };
                if let Err(msg) = sessions::check_not_own_session(pid, &self.own_server_pids(srv)) {
                    self.status = msg;
                    return;
                }
                let label = signal.busy_label(pid);
                self.spawn(srv, &db, label, move |conn, tpl| async move {
                    let res = sessions::send_signal(&conn, &tpl, signal, pid).await;
                    Ok(Outcome::SessionSignaled(res))
                });
            }
        }
    }

    // ---------- Mode transaction manuelle (Ctrl+K, F9, F10) ----------

    pub(super) fn on_tx_shortcut(&mut self, shortcut: TxShortcut) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match shortcut {
            TxShortcut::ToggleAutoCommit => {
                let tab = self.tabs.active();
                if !tab.tx.is_manual() {
                    let had_cursor = tab.pager.has_open_cursor();
                    self.tabs.active_mut().tx.mode = TxMode::Manual;
                    if had_cursor {
                        self.close_active_cursor_on_esc();
                    }
                    self.status = "Mode transaction manuelle activé (F9 : COMMIT · F10 : ROLLBACK).".into();
                } else if tab.tx.has_open_tx() {
                    let id = tab.id;
                    let title = tab.title();
                    let status = tab.tx.status;
                    self.status = self.transactions.open_switch_autocommit(id, title, status);
                } else {
                    self.tabs.active_mut().tx.mode = TxMode::AutoCommit;
                    self.status = "Mode auto-commit activé.".into();
                }
            }
            TxShortcut::Commit => {
                let tab = self.tabs.active();
                match tab.tx.status {
                    TxStatus::Idle => {
                        self.status = "Aucune transaction ouverte à valider (COMMIT).".into();
                    }
                    TxStatus::Aborted => {
                        self.status =
                            "Transaction en erreur : COMMIT impossible. Appuie sur F10 pour annuler (ROLLBACK)."
                                .into();
                    }
                    TxStatus::Open => {
                        let tab_id = tab.id;
                        self.start_tx_control(tab_id, TxFinishOp::Commit, TxPostAction::None);
                    }
                }
            }
            TxShortcut::Rollback => {
                let tab = self.tabs.active();
                if !tab.tx.has_open_tx() {
                    self.status = "Aucune transaction ouverte à annuler (ROLLBACK).".into();
                } else {
                    let tab_id = tab.id;
                    self.start_tx_control(tab_id, TxFinishOp::Rollback, TxPostAction::None);
                }
            }
        }
    }

    pub(super) fn start_tx_control(&mut self, tab_id: TabId, op: TxFinishOp, post: TxPostAction) {
        let Some(tab) = self.tabs.get_by_id(tab_id) else {
            return;
        };
        let state = tab.tx;
        let conn_pair = self.transactions.get_any_conn(tab_id);
        let Some(((srv, db), _)) = conn_pair else {
            // Aucune connexion ouverte pour cet onglet : réinitialise l'état directement.
            if let Some(tab) = self.tabs.get_mut_by_id(tab_id) {
                tab.tx.status = TxStatus::Idle;
                if post == TxPostAction::SwitchToAutoCommit {
                    tab.tx.mode = TxMode::AutoCommit;
                }
            }
            match post {
                TxPostAction::None => self.status = format!("{} (aucune session active).", op.done_label()),
                TxPostAction::SwitchToAutoCommit => self.status = "Mode auto-commit activé.".into(),
                TxPostAction::CloseTab => {
                    self.transactions.remove_tab(tab_id);
                    self.view = View::Query;
                    self.export.close();
                    self.status = match self.tabs.close_by_id(tab_id) {
                        Some(t) => format!("Onglet « {t} » fermé."),
                        None => "Impossible de fermer le dernier onglet.".into(),
                    };
                }
            }
            return;
        };
        let util_conn = self.conns.get(&(srv, db.clone())).cloned();
        self.spawn_tab_query(tab_id, srv, &db, op.busy_label(), move |conn, _| async move {
            let outcome = transaction::execute_control(&conn, util_conn.as_deref(), state, op, post).await;
            Ok(Outcome::TxControl(outcome))
        });
    }

    pub(super) fn on_tx_confirm_key(&mut self, key: KeyEvent) {
        match self.transactions.on_key(key) {
            TxConfirmAction::Consumed => {}
            TxConfirmAction::Cancelled(msg) => self.status = msg,
            TxConfirmAction::FinishTab { tab_id, op, post } => {
                self.start_tx_control(tab_id, op, post);
            }
            TxConfirmAction::FinishQuit { tabs, op } => {
                self.start_tx_batch_finish(tabs, op);
            }
        }
    }

    pub(super) fn start_tx_batch_finish(&mut self, open_tabs: Vec<OpenTxTab>, op: TxFinishOp) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let mut items = Vec::new();
        for t in open_tabs {
            if let Some((_, conn)) = self.transactions.get_any_conn(t.tab_id) {
                let effective_op = if t.status == TxStatus::Aborted {
                    TxFinishOp::Rollback
                } else {
                    op
                };
                items.push(BatchFinishItem {
                    tab_id: t.tab_id,
                    title: t.title,
                    conn,
                    op: effective_op,
                });
            } else if let Some(tab) = self.tabs.get_mut_by_id(t.tab_id) {
                tab.tx.status = TxStatus::Idle;
            }
        }
        if items.is_empty() {
            let modified = self.tabs.modified_tab_titles();
            if modified.is_empty() {
                self.backup.abort();
                self.quit = true;
            } else {
                self.status = self.files.open_quit_confirm(modified);
            }
            return;
        }
        let label = format!("{} des transactions ouvertes", op.busy_label());
        self.busy = Some(Busy {
            label,
            started: Instant::now(),
            tab_id: None,
            cancel: None,
        });
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let start = Instant::now();
            let outcome = transaction::execute_batch_finish(items, op).await;
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let _ = tx.send(Done {
                key: (0, String::new()),
                tab_id: None,
                scope: ConnScope::Shared,
                new_conn: None,
                outcome: Ok(Outcome::TxBatchFinished(outcome)),
                elapsed_ms,
                auth_retry: None,
            });
        });
    }

    // ---------- Authentification ----------

    pub(super) fn on_auth_key(&mut self, key: KeyEvent) {
        match self.auth.on_key(key) {
            AuthAction::Consumed => {}
            AuthAction::Cancel => {
                self.pending_auth_job = None;
                self.pending_history = None;
                self.search.cancel_reveal();
                self.forms.clear_submitting();
                if self.view == View::Dashboard
                    && self.current().is_none_or(|k| !self.conns.contains_key(k))
                {
                    self.view = View::Query;
                }
                self.status = "Connexion annulée.".into();
            }
            AuthAction::Submit { server_idx, password } => {
                if let Some(pending) = self.pending_auth_job.take() {
                    self.spawn_boxed(
                        server_idx,
                        &pending.key.1,
                        pending.tab_id,
                        pending.scope,
                        pending.label,
                        pending.job,
                        Some(password),
                    );
                }
            }
            AuthAction::SubmitSshPassword { server_idx, .. }
            | AuthAction::SubmitSshPassphrase { server_idx, .. } => {
                if let Some(pending) = self.pending_auth_job.take() {
                    self.spawn_boxed(
                        server_idx,
                        &pending.key.1,
                        pending.tab_id,
                        pending.scope,
                        pending.label,
                        pending.job,
                        None,
                    );
                }
            }
        }
    }

    pub(super) fn on_ssh_host_key(&mut self, key: KeyEvent) {
        match self.ssh_host_key.on_key(key) {
            HostKeyAction::Consumed => {}
            HostKeyAction::Reject => {
                self.pending_auth_job = None;
                self.pending_history = None;
                self.search.cancel_reveal();
                self.forms.clear_submitting();
                if self.view == View::Dashboard
                    && self.current().is_none_or(|k| !self.conns.contains_key(k))
                {
                    self.view = View::Query;
                }
                self.status = "Clé d'hôte SSH refusée : connexion annulée.".into();
            }
            HostKeyAction::Accept(prompt) => {
                match ssh::save_accepted_host_key(&prompt) {
                    Ok(()) => {
                        self.status = format!(
                            "Clé SSH enregistrée dans known_hosts ({}) ; reprise de la connexion…",
                            prompt.known_host_pattern()
                        );
                        if let Some(pending) = self.pending_auth_job.take() {
                            self.spawn_boxed(
                                pending.key.0,
                                &pending.key.1,
                                pending.tab_id,
                                pending.scope,
                                pending.label,
                                pending.job,
                                None,
                            );
                        }
                    }
                    Err(e) => {
                        self.pending_auth_job = None;
                        self.pending_history = None;
                        self.search.cancel_reveal();
                        self.forms.clear_submitting();
                        self.status = format!("Impossible d'enregistrer la clé SSH : {e:#}");
                    }
                }
            }
        }
    }
}
