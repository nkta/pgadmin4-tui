//! Tâches de fond : lancement (spawn), réception des résultats (tick / on_done) et annulation.

use super::*;

impl App {
    // ---------- Boucle ----------

    /// Appelé à chaque tour de boucle : récupère les résultats et rafraîchit le tableau de bord.
    pub fn tick(&mut self) {
        while let Ok(done) = self.rx.try_recv() {
            self.on_done(done);
        }
        if let Some(msg) = self.backup.tick() {
            self.status = msg;
        }
        if let Some(label) = self.import.progress_label()
            && let Some(b) = &mut self.busy
        {
            b.label = label;
        }
        self.servers_panel.tick();
        if let Some(d) = &mut self.debugger {
            d.tick();
        }
        if let Some(p) = &mut self.pgagent {
            p.tick();
        }
        self.complete.tick();
        if !self.auth.is_open() {
            self.tick_search();
        }
        if self.view == View::Dashboard
            && self.busy.is_none()
            && !self.auth.is_open()
            && !self.search.open
            && !self.backup.is_open()
            && !self.tabs.is_confirming_close()
            && !self.forms.is_open()
            && !self.alter_is_open()
            && !self.servers_panel.is_open()
            && !self.sessions.is_open()
            && !self.import.is_open()
            && !self.maintenance.is_open()
            && !self.schema_diff.is_open()
            && !self.tabs.active().grid_view.is_modal()
            && !self.files.is_open()
            && !self.help.open
            && !self.erd.open
            && !self.viewer.is_open()
            && !self.transactions.is_open()
            && !self.macros.is_open()
            && !self.search.has_pending_reveal()
            && self.dashboard.due()
        {
            self.refresh_dashboard();
        }
    }

    pub(super) fn on_done(&mut self, done: Done) {
        let label = self.busy.take().map(|b| b.label).unwrap_or_default();
        self.pager_cancel = None;
        if let Some(tab_id) = done.tab_id {
            self.tabs.set_running(tab_id, false);
        }
        let auth_note = if let Some(db) = done.new_conn {
            match done.scope {
                ConnScope::Shared => {
                    self.conns.insert(done.key.clone(), db.clone());
                    self.complete.load_catalog(
                        done.key.clone(),
                        db,
                        &self.rt,
                        &self.templates,
                        true,
                    );
                }
                ConnScope::TabDedicated(id) => {
                    self.transactions.set_conn(id, done.key.clone(), db);
                }
            }
            self.auth.on_connect_success(done.key.0)
        } else {
            None
        };
        if let Some(retry) = done.auth_retry {
            let srv_idx = done.key.0;
            let server = &self.servers[srv_idx];
            let status_msg = match retry.kind {
                AuthRetryKind::Postgres(failure) => {
                    // Mot de passe refusé : un jeton en cache (ex. IAM expiré) sera redemandé.
                    if let Some(cmd) = server.password_command() {
                        crate::passcmd::forget(cmd);
                    }
                    let warning = crate::auth::pgpass_warning_for(server, &done.key.1);
                    self.auth.open_prompt(srv_idx, server, &failure, warning);
                    format!(
                        "Mot de passe requis pour {}@{}:{}",
                        server.user, server.host, server.port
                    )
                }
                AuthRetryKind::SshHostKey(prompt) => {
                    let pattern = prompt.known_host_pattern();
                    self.ssh_host_key.open(*prompt);
                    format!("Vérification de la clé SSH requise pour {pattern}")
                }
                AuthRetryKind::SshPassword { ssh_host, ssh_port, ssh_user, reason } => {
                    self.auth.open_ssh_password_prompt(
                        srv_idx,
                        &ssh_host,
                        ssh_port,
                        &ssh_user,
                        Some(reason),
                    );
                    format!("Mot de passe SSH requis pour {ssh_user}@{ssh_host}:{ssh_port}")
                }
                AuthRetryKind::SshPassphrase { key_path, reason } => {
                    let srv_name = server.name.clone();
                    self.auth.open_ssh_passphrase_prompt(
                        srv_idx,
                        &srv_name,
                        &key_path,
                        Some(reason),
                    );
                    format!("Passphrase requise pour la clé SSH {key_path}")
                }
            };
            self.pending_auth_job = Some(PendingJob {
                key: done.key,
                tab_id: done.tab_id,
                scope: done.scope,
                label: retry.label,
                job: retry.job,
            });
            self.status = status_msg;
            return;
        }
        let pending = self.pending_history.take();
        match done.outcome {
            Err(e) => {
                self.auth.on_connect_failed(done.key.0);
                self.search.on_error();
                let msg = format!("{e:#}");
                self.forms.on_error(&msg);
                self.alter_on_error(&msg);
                self.grant.on_error(&msg);
                self.import.on_error(&msg);
                self.maintenance.on_error(&msg);
                if self.schema_diff.is_open() {
                    self.schema_diff.set_error(msg.clone());
                }
                let warn = pending.and_then(|p| {
                    self.history.record(p.finish_err(msg.clone(), done.elapsed_ms)).err()
                });
                if let Some(id) = done.tab_id
                    && let Some(tab) = self.tabs.get_mut_by_id(id)
                    && tab.pager.phase == pager::PagerPhase::LoadingMore
                {
                    tab.pager.apply_status(pager::PagerFetchStatus::Cancelled, self.max_rows);
                }
                let routed = done.tab_id.and_then(|id| self.tabs.route_error(id, msg.clone()));
                let base = match routed {
                    Some(Routed { tab_title, is_active: false }) => {
                        format!("Erreur ({tab_title}) : {msg}")
                    }
                    _ => format!("Erreur : {msg}"),
                };
                self.status = match warn {
                    Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                    None => base,
                };
                // Évite de relancer en boucle une requête de tableau de bord qui échoue.
                self.dashboard.last_refresh = Some(Instant::now());
            }
            Ok(Outcome::Children { parent, kind, items }) => {
                let parent_key = parent.clone();
                self.insert_children(parent, kind, items);
                if let Some(plan) = self.forms.take_pending_refresh_for(&parent_key) {
                    self.finish_form_refresh(&parent_key, plan);
                }
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Tables { parent, items }) => {
                let parent_key = parent.clone();
                let srv = parent.1;
                let db_name = parent.2.clone().unwrap_or_default();
                for t in &items {
                    if t.is_partitioned {
                        self.tree_meta.mark_partitioned(srv, &db_name, t.oid);
                    }
                }
                self.insert_nodes(parent, |p| {
                    items
                        .into_iter()
                        .map(|t| p.child(NodeKind::Table, t.name, Some(t.oid)))
                        .collect()
                });
                if let Some(plan) = self.forms.take_pending_refresh_for(&parent_key) {
                    self.finish_form_refresh(&parent_key, plan);
                }
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Partitions { parent, items }) => {
                let srv = parent.1;
                let db_name = parent.2.clone().unwrap_or_default();
                for pt in &items {
                    if pt.is_partitioned {
                        self.tree_meta.mark_partitioned(srv, &db_name, pt.oid);
                    }
                }
                self.insert_nodes(parent, |p| {
                    items
                        .into_iter()
                        .map(|pt| Node {
                            kind: NodeKind::Table,
                            label: objects::format_partition_label(&pt.name, &pt.bound),
                            depth: p.depth + 1,
                            expanded: false,
                            server: p.server,
                            db: p.db.clone(),
                            schema: Some(pt.schema),
                            table: Some(pt.name),
                            oid: Some(pt.oid),
                        })
                        .collect()
                });
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Roles { parent, items }) => {
                let parent_key = parent.clone();
                self.insert_nodes(parent, |p| {
                    items
                        .into_iter()
                        .map(|r| {
                            let kind =
                                if r.can_login { NodeKind::LoginRole } else { NodeKind::GroupRole };
                            p.child(kind, r.name, Some(r.oid))
                        })
                        .collect()
                });
                if let Some(plan) = self.forms.take_pending_refresh_for(&parent_key) {
                    self.finish_form_refresh(&parent_key, plan);
                }
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Editor { text, status }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_editor_text(target_id, &text) {
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::Rows { res, status }) => {
                let warn = pending
                    .and_then(|p| self.history.record(p.finish_ok(&res, done.elapsed_ms)).err());
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                let base = match self.tabs.route_rows(target_id, res) {
                    Some(routed) => {
                        if routed.is_active {
                            self.export.close();
                        }
                        format_routed_status(&routed, status)
                    }
                    None => status,
                };
                self.status = match warn {
                    Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                    None => base,
                };
            }
            Ok(Outcome::Depends { res, view, status }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_depends(target_id, res, view) {
                    if routed.is_active {
                        self.export.close();
                    }
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::TablePreview { res, status, server, db, schema, table, pk_cols }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self
                    .tabs
                    .route_table_preview(target_id, res, server, db, schema, table, pk_cols)
                {
                    if routed.is_active {
                        self.export.close();
                    }
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::CellUpdated { row_idx, row }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some((routed, msg)) = self.tabs.route_cell_updated(target_id, row_idx, row) {
                    self.status = format_routed_status(&routed, msg.into());
                }
            }
            Ok(Outcome::RowsPasted(rows)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                let n = rows.len();
                let mut last = None;
                for row in rows {
                    last = self.tabs.route_row_inserted(target_id, Some(row));
                }
                if let Some((routed, _)) = last {
                    self.status = format_routed_status(
                        &routed,
                        format!("{n} ligne(s) collée(s) et insérée(s) (une transaction)."),
                    );
                }
            }
            Ok(Outcome::BatchSaved(saved)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some((routed, msg)) = self.tabs.route_batch_saved(target_id, saved) {
                    self.status = format_routed_status(&routed, msg);
                }
            }
            Ok(Outcome::RowDeleted { row_idx, affected }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some((routed, msg)) =
                    self.tabs.route_row_deleted(target_id, row_idx, affected)
                {
                    self.status = format_routed_status(&routed, msg);
                }
            }
            Ok(Outcome::InsertFormReady { server, db, schema, table, columns }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                let expected = (server, db, schema, table);
                if let Some((routed, res)) =
                    self.tabs.route_insert_form_ready(target_id, &expected, columns)
                {
                    let msg = match res {
                        Ok(m) | Err(m) => m,
                    };
                    self.status = format_routed_status(&routed, msg);
                }
            }
            Ok(Outcome::RowInserted { row }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some((routed, msg)) = self.tabs.route_row_inserted(target_id, row) {
                    self.status = format_routed_status(&routed, msg.into());
                }
            }
            Ok(Outcome::Explain(plan)) => {
                if let Some(tab) = done.tab_id.and_then(|id| self.tabs.get_mut_by_id(id)) {
                    tab.clear_error();
                }
                self.status = plan.status_line();
                self.explain.open(plan);
            }
            Ok(Outcome::Erd(diagram)) => {
                self.status = format!(
                    "Diagramme ERD · {} ({} tables, {} FK) · +/- : colonnes · Tab/Entrée : table · m/t : export",
                    diagram.scope_label(),
                    diagram.tables.len(),
                    diagram.foreign_keys.len()
                );
                self.erd.server_idx = done.key.0;
                self.erd.show(diagram);
            }
            Ok(Outcome::SearchResults { generation, query, results, truncated }) => {
                self.search.apply_results(generation, query, results, truncated);
            }
            Ok(Outcome::Dashboard(snap)) => {
                if self.view == View::Dashboard {
                    self.dashboard.apply(&snap);
                    let tab = self.tabs.active_mut();
                    tab.edit.clear_source();
                    let keep_orig = tab.selected_original_row();
                    let same_shape = tab.result.columns == snap.table.columns;
                    let next_orig =
                        sessions::preserve_selection_by_pid(&tab.result, keep_orig, &snap.table);
                    tab.result = snap.table;
                    if same_shape {
                        // Garde la sélection sur le même PID entre deux rafraîchissements.
                        if tab.grid_view.is_active() {
                            tab.grid_view.rebuild_keeping_row(
                                &tab.result,
                                next_orig,
                                &mut tab.result_state,
                            );
                        } else {
                            tab.result_state.select(next_orig);
                        }
                        tab.edit.clamp_col(tab.result.columns.len());
                    } else {
                        tab.reset_result_view();
                        self.export.close();
                    }
                    self.status = self.sessions.active_status().unwrap_or_else(|| {
                        format!(
                            "{} · rafraîchi toutes les {} s",
                            label,
                            dashboard::REFRESH.as_secs()
                        )
                    });
                }
            }
            Ok(Outcome::SessionDetailReady { pid, detail }) => match detail {
                Some(d) => self.status = self.sessions.open_detail(d),
                None => {
                    self.status =
                        format!("Session PID {pid} introuvable (peut-être déjà terminée).")
                }
            },
            Ok(Outcome::SessionConfirmReady { signal, pid, detail }) => match detail {
                Some(d) => {
                    if d.is_own_session {
                        self.status = sessions::own_session_refusal_message(pid);
                    } else {
                        self.status = self.sessions.open_confirm(signal, d.to_summary());
                    }
                }
                None => {
                    self.status =
                        format!("Session PID {pid} introuvable (peut-être déjà terminée).");
                    self.refresh_dashboard();
                }
            },
            Ok(Outcome::SessionSignaled(res)) => {
                let msg = res.status_message();
                self.status = msg.clone();
                self.sessions.keep_status(msg);
                if self.view == View::Dashboard {
                    self.refresh_dashboard();
                }
            }
            Ok(Outcome::AlterTableReady(init)) => {
                self.alter_table.open(*init);
                self.status = "F4 : modifiez puis Ctrl+S pour exécuter, Échap pour fermer.".into();
            }
            Ok(Outcome::CreateObjectReady(b)) => {
                let (kind, ctx, lk) = *b;
                self.status = self.create_obj.open(kind, ctx, lk);
            }
            Ok(Outcome::AlterObjectReady(loaded)) => {
                self.alter_objects.open(*loaded);
                self.status = "F4 : modifiez puis Ctrl+S pour exécuter, Échap pour fermer.".into();
            }
            Ok(Outcome::AlterRoleBundle(b)) => {
                self.alter_role.finish_load_role(*b, &self.templates)
            }
            Ok(Outcome::AlterDatabaseBundle(b)) => {
                self.alter_role.finish_load_database(*b, &self.templates)
            }
            Ok(Outcome::AlterSchemaBundle(b)) => {
                self.alter_role.finish_load_schema(*b, &self.templates)
            }
            Ok(Outcome::AlterMiscReady(l)) => {
                self.status = self.create_obj.open_form(crate::alter_misc::into_form(*l));
            }
            Ok(Outcome::FormReady(init)) => {
                self.status = self.forms.open(init);
            }
            Ok(Outcome::FormExecuted(refresh)) => {
                if let Some(db) = self.conns.get(&done.key).cloned() {
                    self.complete.load_catalog(
                        done.key.clone(),
                        db,
                        &self.rt,
                        &self.templates,
                        true,
                    );
                }
                self.alter_on_executed();
                self.forms.on_executed(refresh.clone());
                self.start_form_refresh(refresh);
            }
            Ok(Outcome::GrantReady(init)) => {
                self.status = self.grant.open(*init);
            }
            Ok(Outcome::GrantExecuted { res, status }) => {
                self.grant.close();
                self.view = View::Query;
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_rows(target_id, res) {
                    self.export.close();
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::ImportReady(init)) => {
                let target = format!("{}.{}", init.schema, init.table);
                self.import.open(*init);
                self.status =
                    format!("Import de données dans {target} · Tab : compléter · Ctrl+S : lancer");
            }
            Ok(Outcome::ImportFinished(res)) => {
                self.status = self.import.on_finished(&res);
            }
            Ok(Outcome::MaintenanceReady(init)) => {
                self.status = self.maintenance.open(*init);
            }
            Ok(Outcome::MaintenanceExecuted { res, status }) => {
                self.maintenance.close();
                self.view = View::Query;
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_rows(target_id, res) {
                    if routed.is_active {
                        self.export.close();
                    }
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::TxQuery(tx_out)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if tx_out.connection_closed {
                    self.transactions.remove_tab(target_id);
                }
                if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                    tab.tx = tx_out.next_state;
                }
                match tx_out.result {
                    Ok(res) => {
                        let warn = pending.and_then(|p| {
                            self.history.record(p.finish_ok(&res, tx_out.elapsed_ms)).err()
                        });
                        let extra = if res.truncated { " (tronqué)" } else { "" };
                        let raw = format!("{}{extra} · {} ms", res.message, tx_out.elapsed_ms);
                        let status = transaction::format_query_status(
                            raw,
                            &tx_out.next_state,
                            tx_out.implicit_begin,
                        );
                        let base = match self.tabs.route_rows(target_id, res) {
                            Some(routed) => {
                                if routed.is_active {
                                    self.export.close();
                                }
                                format_routed_status(&routed, status)
                            }
                            None => status,
                        };
                        self.status = match warn {
                            Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                            None => base,
                        };
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        let warn = pending.and_then(|p| {
                            self.history.record(p.finish_err(msg.clone(), tx_out.elapsed_ms)).err()
                        });
                        let routed = self.tabs.route_error(target_id, msg.clone());
                        let mut base = match routed {
                            Some(Routed { tab_title, is_active: false }) => {
                                format!("Erreur ({tab_title}) : {msg}")
                            }
                            _ => format!("Erreur : {msg}"),
                        };
                        if tx_out.next_state.is_aborted() {
                            base.push_str(" · tx en erreur (F10 : ROLLBACK requis)");
                        }
                        self.status = match warn {
                            Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                            None => base,
                        };
                    }
                }
            }
            Ok(Outcome::ScriptQuery(script_out)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if script_out.connection_closed {
                    self.transactions.remove_tab(target_id);
                }
                if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                    tab.tx = script_out.next_state;
                }
                let routed = self.tabs.route_script_outcome(target_id, &script_out);
                if routed.as_ref().is_some_and(|r| r.is_active) {
                    self.export.close();
                    self.viewer.close();
                }
                if let Some(err_banner) = script_out.format_error_banner() {
                    let warn = pending.and_then(|p| {
                        self.history.record(p.finish_err(err_banner.clone(), done.elapsed_ms)).err()
                    });
                    let base = match routed {
                        Some(Routed { tab_title, is_active: false }) => {
                            format!("[{tab_title}] {err_banner}")
                        }
                        _ => err_banner,
                    };
                    self.status = match warn {
                        Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                        None => base,
                    };
                } else {
                    let summary = script_out.history_summary();
                    let warn = pending.and_then(|p| {
                        self.history.record(p.finish_ok(&summary, done.elapsed_ms)).err()
                    });
                    let status = script_out.format_ok_status(done.elapsed_ms);
                    let base = match routed {
                        Some(r) => format_routed_status(&r, status),
                        None => status,
                    };
                    self.status = match warn {
                        Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                        None => base,
                    };
                }
            }
            Ok(Outcome::TxControl(ctrl)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if ctrl.connection_closed {
                    self.transactions.remove_tab(target_id);
                }
                if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                    tab.tx = ctrl.next_state;
                }
                match ctrl.result {
                    Ok(()) => {
                        if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                            tab.clear_error();
                        }
                        match ctrl.post {
                            TxPostAction::None => {
                                let msg =
                                    format!("{} · {} ms", ctrl.op.done_label(), ctrl.elapsed_ms);
                                let is_active = self.tabs.active_id() == target_id;
                                self.status = match self.tabs.get_by_id(target_id) {
                                    Some(tab) if !is_active => format!("[{}] {msg}", tab.title()),
                                    _ => msg,
                                };
                            }
                            TxPostAction::SwitchToAutoCommit => {
                                self.status =
                                    format!("{} · Mode auto-commit activé.", ctrl.op.done_label());
                            }
                            TxPostAction::CloseTab => {
                                self.transactions.remove_tab(target_id);
                                self.view = View::Query;
                                self.export.close();
                                self.status = match self.tabs.close_by_id(target_id) {
                                    Some(t) => {
                                        format!("{} · Onglet « {t} » fermé.", ctrl.op.done_label())
                                    }
                                    None => format!(
                                        "{} · Impossible de fermer le dernier onglet.",
                                        ctrl.op.done_label()
                                    ),
                                };
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        let _ = self.tabs.route_error(target_id, msg.clone());
                        self.status = format!("Erreur {} : {msg}", ctrl.op.busy_label());
                    }
                }
            }
            Ok(Outcome::TxBatchFinished(batch)) => {
                for id in batch.finished {
                    self.transactions.remove_tab(id);
                    if let Some(tab) = self.tabs.get_mut_by_id(id) {
                        tab.tx.status = TxStatus::Idle;
                        tab.clear_error();
                    }
                }
                match batch.error {
                    Some((tab_id, title, msg)) => {
                        let _ = self.tabs.route_error(tab_id, msg.clone());
                        self.status =
                            format!("Erreur {} sur « {title} » : {msg}", batch.op.busy_label());
                    }
                    None => {
                        let modified = self.tabs.modified_tab_titles();
                        if modified.is_empty() {
                            self.backup.abort();
                            self.quit = true;
                        } else {
                            self.status = self.files.open_quit_confirm(modified);
                        }
                    }
                }
            }
            Ok(Outcome::PagerFirst(out)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if out.connection_closed {
                    self.transactions.remove_tab(target_id);
                }
                match out.result {
                    Ok(res) => {
                        let warn = pending.and_then(|p| {
                            self.history.record(p.finish_ok(&res, out.elapsed_ms)).err()
                        });
                        let loaded = res.rows.len();
                        let status = if out.fell_back {
                            let extra = if res.truncated { " (tronqué)" } else { "" };
                            format!("{}{extra} · {} ms", res.message, out.elapsed_ms)
                        } else {
                            pager::format_status_line(loaded, out.status, out.elapsed_ms)
                        };
                        let base = match self.tabs.route_rows(target_id, res) {
                            Some(routed) => {
                                if !out.fell_back
                                    && let Some(tab) = self.tabs.get_mut_by_id(target_id)
                                {
                                    tab.pager.apply_status(out.status, self.max_rows);
                                }
                                if routed.is_active {
                                    self.export.close();
                                    self.pager_prompt.close();
                                }
                                format_routed_status(&routed, status)
                            }
                            None => status,
                        };
                        self.status = match warn {
                            Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                            None => base,
                        };
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        let warn = pending.and_then(|p| {
                            self.history.record(p.finish_err(msg.clone(), out.elapsed_ms)).err()
                        });
                        if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                            tab.pager.reset();
                        }
                        let routed = self.tabs.route_error(target_id, msg.clone());
                        let base = match routed {
                            Some(Routed { tab_title, is_active: false }) => {
                                format!("Erreur ({tab_title}) : {msg}")
                            }
                            _ => format!("Erreur : {msg}"),
                        };
                        self.status = match warn {
                            Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                            None => base,
                        };
                    }
                }
            }
            Ok(Outcome::PagerMore(out)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if out.connection_closed {
                    self.transactions.remove_tab(target_id);
                }
                match out.rows {
                    Ok(rows) => {
                        let is_active = self.tabs.active_id() == target_id;
                        if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                            tab.append_pager_rows(rows, out.jump_to_end);
                            tab.pager.apply_status(out.status, self.max_rows);
                            let total = tab.result.rows.len();
                            let status =
                                pager::format_status_line(total, out.status, out.elapsed_ms);
                            self.status = if is_active {
                                status
                            } else {
                                format!("{} : {status}", tab.title())
                            };
                            if is_active && let Some(action) = out.pending_action {
                                self.execute_grid_action(action);
                            }
                        }
                    }
                    Err(e) => {
                        if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                            tab.pager.apply_status(out.status, self.max_rows);
                        }
                        self.status = format!("Erreur chargement curseur : {e:#}");
                    }
                }
            }
            Ok(Outcome::PagerClosed) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                    tab.pager.apply_status(pager::PagerFetchStatus::Cancelled, self.max_rows);
                    let n = pager::format_count(tab.result.rows.len());
                    self.status = format!("Curseur fermé · {n} lignes chargées conservées.");
                }
            }
            Ok(Outcome::SchemaDiffDatabases { server_idx, databases }) => {
                if let Some(next) = self.schema_diff.set_databases(server_idx, databases) {
                    self.handle_schema_diff_action(next);
                }
            }
            Ok(Outcome::SchemaDiffSchemas { server_idx, db, schemas }) => {
                self.schema_diff.set_schemas(server_idx, &db, schemas);
            }
            Ok(Outcome::SchemaDiffResult { report, extra_conn }) => {
                if let Some((k, db)) = extra_conn {
                    self.conns.insert(k, db);
                }
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                let summary =
                    format!("{} · {} ms", report.to_query_result().message, done.elapsed_ms);
                if let Some(routed) = self.tabs.route_schema_diff(target_id, *report) {
                    if routed.is_active {
                        self.export.close();
                        self.focus = Focus::Results;
                    }
                    self.status = format_routed_status(&routed, summary);
                } else {
                    self.status = summary;
                }
            }
        }
        if let Some(note) = auth_note {
            if self.status.is_empty() {
                self.status = note;
            } else {
                self.status.push_str(&format!(" · {note}"));
            }
        }
    }

    // ---------- Tâches de fond ----------

    /// Lance `job` en tâche globale (arbre, recherche, tableau de bord) sur `(srv, db)`.
    pub(super) fn spawn<F, Fut>(&mut self, srv: usize, db: &str, label: impl Into<String>, job: F)
    where
        F: FnOnce(Arc<Db>, Arc<Templates>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        let boxed: BoxJob = Box::new(move |conn, tpl| Box::pin(job(conn, tpl)));
        self.spawn_boxed(srv, db, None, ConnScope::Shared, label.into(), boxed, None);
    }

    /// Lance `job` rattaché à l'onglet actif sur la connexion utilitaire partagée
    /// (aperçu, propriétés, DDL, droits, édition de grille, EXPLAIN).
    pub(super) fn spawn_for_tab<F, Fut>(
        &mut self,
        srv: usize,
        db: &str,
        label: impl Into<String>,
        job: F,
    ) where
        F: FnOnce(Arc<Db>, Arc<Templates>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        let tab_id = self.tabs.active_id();
        let boxed: BoxJob = Box::new(move |conn, tpl| Box::pin(job(conn, tpl)));
        self.spawn_boxed(srv, db, Some(tab_id), ConnScope::Shared, label.into(), boxed, None);
    }

    /// Lance `job` sur la connexion dédiée de l'onglet `tab_id` (exécution `F5`, `COMMIT`, `ROLLBACK`).
    pub(super) fn spawn_tab_query<F, Fut>(
        &mut self,
        tab_id: TabId,
        srv: usize,
        db: &str,
        label: impl Into<String>,
        job: F,
    ) where
        F: FnOnce(Arc<Db>, Arc<Templates>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        let boxed: BoxJob = Box::new(move |conn, tpl| Box::pin(job(conn, tpl)));
        self.spawn_boxed(
            srv,
            db,
            Some(tab_id),
            ConnScope::TabDedicated(tab_id),
            label.into(),
            boxed,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_boxed(
        &mut self,
        srv: usize,
        db: &str,
        tab_id: Option<TabId>,
        scope: ConnScope,
        label: String,
        job: BoxJob,
        override_password: Option<String>,
    ) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let key: ConnKey = (srv, db.to_string());
        if self.current() != Some(&key) && self.view == View::Dashboard {
            self.dashboard.reset();
        }
        if let Some(id) = tab_id {
            if let Some(tab) = self.tabs.get_mut_by_id(id) {
                if matches!(scope, ConnScope::TabDedicated(_)) || !tab.tx.has_open_tx() {
                    tab.target = Some(key.clone());
                }
                tab.running = true;
                tab.clear_error();
            }
        } else if (self.tabs.active().target.is_none()
            || (self.tabs.len() == 1 && self.tabs.active().is_editor_empty()))
            && !self.tabs.active().tx.has_open_tx()
        {
            self.tabs.active_mut().target = Some(key.clone());
        }

        let existing = match scope {
            ConnScope::Shared => self.conns.get(&key).cloned(),
            ConnScope::TabDedicated(id) => self.transactions.get_conn(id, &key),
        };
        let task_label = label.clone();
        self.busy = Some(Busy {
            label,
            started: Instant::now(),
            tab_id,
            cancel: existing.as_ref().map(|d| d.canceller()),
        });

        let session_pw =
            override_password.or_else(|| self.auth.session_password(srv).map(str::to_string));
        let ssh_pw = self.auth.session_ssh_password(srv).map(str::to_string);
        let ssh_passphrase = self.auth.session_ssh_passphrase(srv).map(str::to_string);
        let tunnels = self.tunnels.clone();
        let server = self.servers[srv].clone();
        let templates = self.templates.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let connect_start = Instant::now();
            let (conn, new_conn) = match existing {
                Some(c) => (c, None),
                None => {
                    let endpoint = if server.has_tunnel() {
                        match tunnels
                            .ensure_tunnel(
                                srv,
                                &server,
                                ssh_pw.as_deref(),
                                ssh_passphrase.as_deref(),
                            )
                            .await
                        {
                            Ok(local_port) => Some(("127.0.0.1", local_port)),
                            Err(ssh_err) => {
                                let elapsed_ms = connect_start.elapsed().as_millis() as u64;
                                let (auth_retry, err_msg) = match ssh_err {
                                    SshError::UnknownHostKey(prompt) => (
                                        Some(AuthRetry {
                                            kind: AuthRetryKind::SshHostKey(prompt),
                                            label: task_label,
                                            job,
                                        }),
                                        "Clé SSH inconnue".to_string(),
                                    ),
                                    SshError::PasswordRequired { ssh_host, ssh_user, reason } => (
                                        Some(AuthRetry {
                                            kind: AuthRetryKind::SshPassword {
                                                ssh_host,
                                                ssh_port: server.ssh_port,
                                                ssh_user,
                                                reason,
                                            },
                                            label: task_label,
                                            job,
                                        }),
                                        "Mot de passe SSH requis".to_string(),
                                    ),
                                    SshError::PassphraseRequired { key_path, reason } => (
                                        Some(AuthRetry {
                                            kind: AuthRetryKind::SshPassphrase { key_path, reason },
                                            label: task_label,
                                            job,
                                        }),
                                        "Passphrase de clé SSH requise".to_string(),
                                    ),
                                    other => (None, format!("{other}")),
                                };
                                let _ = tx.send(Done {
                                    key,
                                    tab_id,
                                    scope,
                                    new_conn: None,
                                    outcome: Err(anyhow!("{err_msg}")),
                                    elapsed_ms,
                                    auth_retry,
                                });
                                return;
                            }
                        }
                    } else {
                        None
                    };
                    match Db::connect_with_endpoint(
                        &server,
                        &key.1,
                        session_pw.as_deref(),
                        endpoint,
                    )
                    .await
                    {
                        Ok(c) => {
                            let c = Arc::new(c);
                            (c.clone(), Some(c))
                        }
                        Err(e) => {
                            let elapsed_ms = connect_start.elapsed().as_millis() as u64;
                            let auth_retry =
                                crate::auth::classify_connect_error(&e).map(|failure| AuthRetry {
                                    kind: AuthRetryKind::Postgres(failure),
                                    label: task_label,
                                    job,
                                });
                            let _ = tx.send(Done {
                                key,
                                tab_id,
                                scope,
                                new_conn: None,
                                outcome: Err(e),
                                elapsed_ms,
                                auth_retry,
                            });
                            return;
                        }
                    }
                }
            };
            let start = Instant::now();
            let outcome = job(conn, templates).await;
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let _ = tx.send(Done {
                key,
                tab_id,
                scope,
                new_conn,
                outcome,
                elapsed_ms,
                auth_retry: None,
            });
        });
    }

    pub(super) fn cancel(&mut self) {
        self.search.cancel_reveal();
        self.forms.clear_submitting();
        self.import.request_cancel();
        if let Some(flag) = &self.pager_cancel {
            flag.store(true, Ordering::Release);
        }
        let Some(busy) = &self.busy else { return };
        match busy.cancel.clone() {
            Some(canceller) => {
                self.rt.spawn(async move {
                    let _ = canceller.cancel().await;
                });
                self.status = "Annulation demandée…".into();
            }
            None => {
                self.status = "Connexion en cours : annulation impossible pour l'instant.".into()
            }
        }
    }
}
