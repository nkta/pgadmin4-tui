//! Éditeur et grille : exécution, EXPLAIN, aperçu, définition, propriétés, édition des données, macros.

use super::*;

impl App {
    /// Affiche dans l'éditeur la définition SQL de l'objet sélectionné (table, vue, fonction, index…).
    pub(super) fn show_definition(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        if n.kind.is_role() {
            let Some(oid) = n.oid else {
                self.status = "Pas de définition SQL pour cet élément.".into();
                return;
            };
            let db = self.servers[n.server].dbname.clone();
            let name = n.label.clone();
            self.spawn_for_tab(
                n.server,
                &db,
                format!("DDL de {name}"),
                move |conn, tpl| async move {
                    let text = roles::fetch_role_ddl(&conn, &tpl, oid).await?;
                    Ok(Outcome::Editor {
                        text,
                        status: format!("DDL du rôle {name} · modifiable dans l'éditeur"),
                    })
                },
            );
            return;
        }
        if n.kind == NodeKind::Table {
            let (Some(oid), Some(db)) = (n.oid, n.db.clone()) else {
                self.status = "Pas de définition SQL pour cet élément.".into();
                return;
            };
            let name = n.table.clone().unwrap_or_else(|| n.label.clone());
            self.spawn_for_tab(
                n.server,
                &db,
                format!("DDL de {name}"),
                move |conn, tpl| async move {
                    let text = objects::fetch_table_or_partition_ddl(&conn, &tpl, oid).await?;
                    Ok(Outcome::Editor {
                        text,
                        status: format!("DDL de {name} · modifiable dans l'éditeur"),
                    })
                },
            );
            return;
        }
        if let Some(ddl_kind) = DdlKind::from_node_kind(n.kind) {
            let Some(oid) = n.oid else {
                self.status = "Pas de définition SQL pour cet élément.".into();
                return;
            };
            let db = if ddl_kind.uses_server_db() {
                self.servers[n.server].dbname.clone()
            } else {
                let Some(db) = n.db.clone() else {
                    self.status = "Pas de définition SQL pour cet élément.".into();
                    return;
                };
                db
            };
            let name = n.label.clone();
            self.spawn_for_tab(
                n.server,
                &db,
                format!("DDL de {name}"),
                move |conn, tpl| async move {
                    let text = objects::fetch_object_ddl(&conn, &tpl, ddl_kind, oid).await?;
                    Ok(Outcome::Editor {
                        text,
                        status: format!(
                            "DDL {} {name} · modifiable dans l'éditeur",
                            ddl_kind.label_fr()
                        ),
                    })
                },
            );
            return;
        }
        if let Some(ddl_kind) = crate::objects2::DdlKind2::from_node_kind(n.kind) {
            let (Some(oid), Some(db)) = (n.oid, n.db.clone()) else {
                self.status = "Pas de définition SQL pour cet élément.".into();
                return;
            };
            let name = n.label.clone();
            self.spawn_for_tab(
                n.server,
                &db,
                format!("DDL de {name}"),
                move |conn, tpl| async move {
                    let text =
                        crate::objects2::fetch_object_ddl2(&conn, &tpl, ddl_kind, oid).await?;
                    Ok(Outcome::Editor {
                        text,
                        status: format!(
                            "DDL {} {name} · modifiable dans l'éditeur",
                            ddl_kind.label_fr()
                        ),
                    })
                },
            );
            return;
        }
        let (Some(kind), Some(oid), Some(db)) = (n.kind.definition_kind(), n.oid, n.db.clone())
        else {
            self.status = "Pas de définition SQL pour cet élément.".into();
            return;
        };
        let name = n.label.clone();
        self.spawn_for_tab(
            n.server,
            &db,
            format!("Définition de {name}"),
            move |conn, tpl| async move {
                let sql = tpl.render(
                    "nodes",
                    "definition.sql",
                    conn.version_num,
                    minijinja::context! { kind, oid },
                )?;
                let text = conn.scalar(&sql).await?.ok_or_else(|| anyhow!("objet introuvable"))?;
                Ok(Outcome::Editor {
                    text,
                    status: format!("Définition de {name} · modifiable dans l'éditeur"),
                })
            },
        );
    }

    pub(super) fn preview_table(&mut self) {
        let Some((srv, db, schema, table)) = self.selected_table() else {
            return;
        };
        if self.pending_blocks() {
            return;
        }
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let is_table = self.nodes.get(self.selected).is_some_and(|n| n.kind == NodeKind::Table);
        match self.templates.render_str(
            "SELECT * FROM {{ conn|qtIdent(schema, table) }} LIMIT 100;",
            minijinja::context! { schema => &schema, table => &table },
        ) {
            Ok(sql) => {
                self.tabs.active_mut().set_editor_text(&sql);
                if is_table {
                    self.view = View::Query;
                    let db_name = db.clone();
                    let label = format!("Aperçu de {table}");
                    self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                        let start = Instant::now();
                        let pk_cols = edit::fetch_primary_key(&conn, &schema, &table).await?;
                        let res = conn.run(&sql).await?;
                        let extra = if res.truncated { " (tronqué)" } else { "" };
                        let status =
                            format!("{}{extra} · {} ms", res.message, start.elapsed().as_millis());
                        Ok(Outcome::TablePreview {
                            res,
                            status,
                            server: srv,
                            db: db_name,
                            schema,
                            table,
                            pk_cols,
                        })
                    });
                } else {
                    // Aperçu de vue / vue matérialisée / séquence sur la connexion utilitaire
                    // afin de ne jamais ouvrir ni perturber une transaction manuelle de l'onglet.
                    self.view = View::Query;
                    let label = format!("Aperçu de {table}");
                    self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                        let start = Instant::now();
                        let res = conn.run(&sql).await?;
                        let extra = if res.truncated { " (tronqué)" } else { "" };
                        let status =
                            format!("{}{extra} · {} ms", res.message, start.elapsed().as_millis());
                        Ok(Outcome::Rows { res, status })
                    });
                }
            }
            Err(e) => self.status = format!("Erreur : {e:#}"),
        }
    }

    /// Propriétés de l'objet sélectionné, sous forme de liste « Propriété / Valeur ».
    pub(super) fn properties(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        if n.kind.is_role() {
            let Some(oid) = n.oid else {
                self.status = "Rôle introuvable.".into();
                return;
            };
            let db = self.servers[n.server].dbname.clone();
            let name = n.label.clone();
            self.view = View::Query;
            self.spawn_for_tab(
                n.server,
                &db,
                format!("Propriétés de {name}"),
                move |conn, tpl| async move {
                    let res = roles::fetch_role_properties(&conn, &tpl, oid).await?;
                    Ok(Outcome::Rows { res, status: format!("Propriétés du rôle {name}") })
                },
            );
            return;
        }
        let Some(kind) = n.kind.properties_kind() else {
            self.status = "Pas de propriétés pour un dossier : sélectionne un objet.".into();
            return;
        };
        let db = match n.kind {
            NodeKind::Server | NodeKind::Tablespace => self.servers[n.server].dbname.clone(),
            _ => n.db.clone().unwrap_or_default(),
        };
        let name = if n.kind == NodeKind::Table {
            n.table.clone().unwrap_or_else(|| n.label.clone())
        } else {
            n.label.clone()
        };
        let file = format!("{kind}.sql");
        let ctx = minijinja::context! { oid => n.oid, schema => n.schema, table => n.table, name => n.label };
        self.view = View::Query;
        self.spawn_for_tab(
            n.server,
            &db,
            format!("Propriétés de {name}"),
            move |conn, tpl| async move {
                let sql = tpl.render("properties", &file, conn.version_num, ctx)?;
                let res =
                    transpose(conn.run(&sql).await?).ok_or_else(|| anyhow!("objet introuvable"))?;
                Ok(Outcome::Rows { res, status: format!("Propriétés de {name}") })
            },
        );
    }

    /// Statistiques de l'objet ou du dossier sélectionné (`S`), inspiré de pgAdmin4.
    pub(super) fn object_stats(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let default_db = &self.servers[n.server].dbname;
        let target = match stats::StatsTarget::from_node(&n, default_db) {
            Ok(t) => t,
            Err(msg) => {
                self.status = msg.into();
                return;
            }
        };
        let db = target.db().to_string();
        let label = target.busy_label();
        self.view = View::Query;
        self.spawn(n.server, &db, label, move |conn, tpl| async move {
            let (res, status) = stats::fetch(&conn, &tpl, &target).await?;
            Ok(Outcome::Rows { res, status })
        });
    }

    /// Dépendances (« Dépend de ») et dépendants (« Dépendants ») de l'objet sélectionné (`D`).
    pub(super) fn object_depends(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let default_db = &self.servers[n.server].dbname;
        let active_db =
            self.current().and_then(|(srv, db)| (*srv == n.server).then_some(db.as_str()));
        let target = match DependsTarget::from_node(&n, default_db, active_db) {
            Ok(t) => t,
            Err(msg) => {
                self.status = msg.into();
                return;
            }
        };
        let srv = target.server();
        let db = target.db().to_string();
        let label = target.busy_label();
        self.view = View::Query;
        self.spawn_for_tab(srv, &db, label, move |conn, tpl| async move {
            let (res, view, status) = depends::fetch(&conn, &tpl, &target).await?;
            Ok(Outcome::Depends { res, view, status })
        });
    }

    /// Saute dans l'arbre vers l'objet de la ligne sélectionnée dans la grille des dépendances (`Entrée`).
    pub(super) fn jump_to_depends_row(&mut self) {
        let tab = self.tabs.active();
        let Some(view) = &tab.depends else {
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(orig_row) = tab.selected_original_row() else {
            return;
        };
        match view.row_target(orig_row).cloned() {
            Some(RowTarget::Navigable { steps, status }) => {
                self.search.start_reveal_steps(steps, status);
                self.advance_search_reveal();
            }
            Some(RowTarget::Unreachable { reason }) => {
                self.status = reason;
            }
            Some(RowTarget::SectionHeader | RowTarget::EmptyPlaceholder) | None => {
                self.status = "Sélectionne une ligne d'objet puis appuie sur Entrée pour l'atteindre dans l'arbre.".into();
            }
        }
    }

    /// Colonnes d'une table ou d'une vue, en détail (une ligne par colonne).
    pub(super) fn table_columns(&mut self) -> Result<()> {
        let Some((srv, db, schema, table)) = self.selected_table() else {
            return Err(anyhow!("sélectionne une table ou une vue"));
        };
        self.view = View::Query;
        let label = format!("Colonnes de {table}");
        self.spawn_for_tab(srv, &db, label.clone(), move |conn, tpl| async move {
            let ctx = minijinja::context! { schema, table };
            let sql = tpl.render("nodes", "columns.sql", conn.version_num, ctx)?;
            let res = conn.run(&sql).await?;
            Ok(Outcome::Rows { res, status: label })
        });
        Ok(())
    }

    pub(super) fn execute_editor(&mut self) {
        self.run_editor(crate::script::ExecutionMode::AllOrSelection, true);
    }

    pub(super) fn execute_current_statement(&mut self) {
        self.run_editor(crate::script::ExecutionMode::CurrentOrSelection, true);
    }

    pub(super) fn switch_script_result(&mut self, action: crate::script::ScriptShortcut) {
        let switched = {
            let tab = self.tabs.active_mut();
            let next = match action {
                crate::script::ScriptShortcut::PrevResult => tab.script_results.prev_pane(),
                crate::script::ScriptShortcut::NextResult => tab.script_results.next_pane(),
                crate::script::ScriptShortcut::ToggleMessages => {
                    tab.script_results.toggle_messages()
                }
                crate::script::ScriptShortcut::ExecCurrentOrSelection => None,
            };
            if let Some(res) = next {
                tab.show_script_pane(res);
                tab.script_results.active_status_label()
            } else {
                None
            }
        };
        if let Some(status) = switched {
            self.export.close();
            self.viewer.close();
            self.status = status;
        }
    }

    pub(super) fn explain_editor(&mut self, analyze: bool) {
        let sql = {
            let ed = &self.tabs.active().editor;
            let cursor = ed.cursor();
            match crate::script::resolve_explain_target(
                ed.lines(),
                (cursor.0, cursor.1),
                ed.selection_range(),
            ) {
                Ok(s) => s,
                Err(msg) => {
                    self.status = msg.into();
                    return;
                }
            }
        };
        let Some((srv, db)) = self.current().cloned() else {
            self.status = "Aucune connexion : déplie d'abord une base dans l'arbre.".into();
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let label = if analyze { "EXPLAIN ANALYZE" } else { "EXPLAIN" };
        self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
            let plan = explain::fetch_explain(&conn, &sql, analyze).await?;
            Ok(Outcome::Explain(plan))
        });
    }

    pub(super) fn run_editor(&mut self, mode: crate::script::ExecutionMode, record_history: bool) {
        if self.pending_blocks() {
            return;
        }
        let target = {
            let ed = &self.tabs.active().editor;
            let cursor = ed.cursor();
            match crate::script::resolve_execution_target(
                ed.lines(),
                (cursor.0, cursor.1),
                ed.selection_range(),
                mode,
            ) {
                Ok(t) => t,
                Err(msg) => {
                    self.status = msg.into();
                    return;
                }
            }
        };
        let Some((srv, db)) = self.current().cloned() else {
            self.status = "Aucune connexion : déplie d'abord une base dans l'arbre.".into();
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if record_history {
            self.pending_history = Some(history::Pending::start(
                target.executed_sql.clone(),
                self.server_name(srv).to_string(),
                db.clone(),
            ));
        }
        let label = if target.from_selection {
            "Exécution (sélection)"
        } else if mode == crate::script::ExecutionMode::CurrentOrSelection {
            "Exécution (instruction)"
        } else {
            "Exécution"
        };
        self.view = View::Query;
        let sql = target.executed_sql.clone();
        self.spawn_editor_or_macro_query(srv, &db, label, sql, target.statements);
    }

    /// Lance le SQL de l'éditeur ou d'une macro : curseur serveur pour une seule requête
    /// compatible, sinon script (un résultat par instruction), sinon requête brute.
    fn spawn_editor_or_macro_query(
        &mut self,
        srv: usize,
        db: &str,
        label: &str,
        sql: String,
        stmts: Vec<crate::script::Statement>,
    ) {
        let tab_id = self.tabs.active_id();
        let state = self.tabs.active().tx;
        let util_conn = self.conns.get(&(srv, db.to_string())).cloned();
        let had_cursor = self.tabs.active().pager.has_open_cursor();
        let same_conn_key = (srv, db.to_string());
        if had_cursor
            && let Some((_, old_conn)) =
                self.transactions.get_any_conn(tab_id).filter(|(k, _)| *k != same_conn_key)
        {
            self.rt.spawn(async move {
                pager::close_cursor(&old_conn).await;
            });
        }
        let close_prev = had_cursor && self.transactions.get_conn(tab_id, &same_conn_key).is_some();

        // Une seule instruction compatible : curseur serveur (chargement progressif).
        let cursor_sql = match stmts.as_slice() {
            [] => pager::cursor_query_for(&sql, &state),
            [one] => pager::cursor_query_for(&one.sql, &state),
            _ => None,
        };
        if let Some(cursor_sql) = cursor_sql {
            let sql = match stmts.as_slice() {
                [one] => one.sql.clone(),
                _ => sql,
            };
            let max_rows = self.max_rows;
            self.spawn_tab_query(tab_id, srv, db, label, move |conn, _| async move {
                let outcome =
                    pager::open_and_fetch_first(&conn, &sql, &cursor_sql, close_prev, max_rows)
                        .await;
                Ok(Outcome::PagerFirst(outcome))
            });
        } else if !stmts.is_empty() {
            // Script ou instruction non compatible : un résultat par instruction.
            self.tabs.active_mut().pager.reset();
            self.spawn_tab_query(tab_id, srv, db, label, move |conn, _| async move {
                if close_prev {
                    pager::close_cursor(&conn).await;
                }
                let outcome =
                    crate::script::execute_script(&conn, util_conn.as_deref(), state, &stmts).await;
                Ok(Outcome::ScriptQuery(outcome))
            });
        } else {
            self.tabs.active_mut().pager.reset();
            self.spawn_tab_query(tab_id, srv, db, label, move |conn, _| async move {
                if close_prev {
                    pager::close_cursor(&conn).await;
                }
                let outcome =
                    transaction::execute_query(&conn, util_conn.as_deref(), &sql, state).await;
                Ok(Outcome::TxQuery(outcome))
            });
        }
    }

    // ---------- Chargement progressif par curseur serveur ----------

    pub(super) fn maybe_prefetch_next_page(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let tab = self.tabs.active();
        let Some(selected) = tab.result_state.selected() else {
            return;
        };
        let visible_len = tab.visible_row_count();
        if tab.pager.should_prefetch(selected, visible_len) {
            self.fetch_next_page();
        }
    }

    pub(super) fn fetch_next_page(&mut self) {
        if self.busy.is_some() || !self.tabs.active().pager.has_more() {
            return;
        }
        let tab_id = self.tabs.active_id();
        let Some(((srv, db), _)) = self.transactions.get_any_conn(tab_id) else {
            self.tabs
                .active_mut()
                .pager
                .apply_status(pager::PagerFetchStatus::Cancelled, self.max_rows);
            return;
        };
        let loaded = self.tabs.active().result.rows.len();
        let max_rows = self.max_rows;
        self.tabs.active_mut().pager.mark_loading();
        self.spawn_tab_query(
            tab_id,
            srv,
            &db,
            "Chargement du lot suivant",
            move |conn, _| async move {
                let out = pager::fetch_next(&conn, loaded, max_rows).await;
                Ok(Outcome::PagerMore(out))
            },
        );
    }

    pub(super) fn fetch_all_pages(
        &mut self,
        jump_to_end: bool,
        pending_action: Option<PendingGridAction>,
    ) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if !self.tabs.active().pager.has_more() {
            if jump_to_end {
                let n = self.tabs.active().visible_row_count();
                if n > 0 {
                    self.tabs.active_mut().result_state.select(Some(n - 1));
                }
            }
            if let Some(action) = pending_action {
                self.execute_grid_action(action);
            }
            return;
        }
        let tab_id = self.tabs.active_id();
        let Some(((srv, db), _)) = self.transactions.get_any_conn(tab_id) else {
            self.tabs
                .active_mut()
                .pager
                .apply_status(pager::PagerFetchStatus::Cancelled, self.max_rows);
            return;
        };
        let loaded = self.tabs.active().result.rows.len();
        let max_rows = self.max_rows;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.pager_cancel = Some(cancel_flag.clone());
        self.tabs.active_mut().pager.mark_loading();
        self.spawn_tab_query(tab_id, srv, &db, "Chargement complet", move |conn, _| async move {
            let out =
                pager::fetch_all(&conn, loaded, max_rows, cancel_flag, jump_to_end, pending_action)
                    .await;
            Ok(Outcome::PagerMore(out))
        });
    }

    pub(super) fn close_active_cursor_on_esc(&mut self) {
        if self.busy.is_some() || !self.tabs.active().pager.has_open_cursor() {
            return;
        }
        let tab_id = self.tabs.active_id();
        let Some(((srv, db), _)) = self.transactions.get_any_conn(tab_id) else {
            self.tabs
                .active_mut()
                .pager
                .apply_status(pager::PagerFetchStatus::Cancelled, self.max_rows);
            return;
        };
        self.spawn_tab_query(tab_id, srv, &db, "Fermeture du curseur", move |conn, _| async move {
            pager::close_cursor(&conn).await;
            Ok(Outcome::PagerClosed)
        });
    }

    pub(super) fn close_tab_cursor_if(&self, tab_id: TabId, had_cursor: bool) {
        if had_cursor && let Some((_, conn)) = self.transactions.get_any_conn(tab_id) {
            self.rt.spawn(async move {
                pager::close_cursor(&conn).await;
            });
        }
    }

    pub(super) fn trigger_grid_action(&mut self, action: PendingGridAction) {
        let tab = self.tabs.active();
        let has_data = match action {
            PendingGridAction::Filter => !tab.result.columns.is_empty(),
            PendingGridAction::Sort | PendingGridAction::Export => {
                !tab.result.columns.is_empty() && !tab.result.rows.is_empty()
            }
        };
        let clearing_sort = action == PendingGridAction::Sort
            && tab.grid_view.sort().is_some_and(|s| {
                s.col == tab.edit.selected_col && s.dir == crate::gridview::SortDirection::Desc
            });
        if has_data && !clearing_sort && tab.pager.has_more() {
            self.status = self.pager_prompt.open(action, tab.result.rows.len(), self.max_rows);
            return;
        }
        self.execute_grid_action(action);
    }

    pub(super) fn execute_grid_action(&mut self, action: PendingGridAction) {
        match action {
            PendingGridAction::Sort => {
                let tab = self.tabs.active_mut();
                let msg = tab.grid_view.toggle_sort(
                    tab.edit.selected_col,
                    &tab.result,
                    &mut tab.result_state,
                );
                self.status =
                    pager::annotate_partial_status(msg, tab.result.rows.len(), &tab.pager);
            }
            PendingGridAction::Filter => {
                let tab = self.tabs.active_mut();
                let msg = tab.grid_view.start_filter_prompt(&tab.result);
                self.status =
                    pager::annotate_partial_status(msg, tab.result.rows.len(), &tab.pager);
            }
            PendingGridAction::Export => {
                let tab = self.tabs.active();
                let visible = tab.grid_view.visible_result(&tab.result);
                let msg = self.export.start_prompt(&visible);
                let msg = tab.grid_view.export_prompt_status(&tab.result, msg);
                self.status =
                    pager::annotate_partial_status(msg, tab.result.rows.len(), &tab.pager);
            }
        }
    }

    pub(super) fn handle_pager_prompt_action(&mut self, action: PagerPromptAction) {
        match action {
            PagerPromptAction::Consumed => {}
            PagerPromptAction::Cancelled(msg) => self.status = msg,
            PagerPromptAction::LoadAllThen(grid_action) => {
                self.fetch_all_pages(false, Some(grid_action));
            }
            PagerPromptAction::ContinueLoaded(grid_action) => {
                self.execute_grid_action(grid_action);
            }
        }
    }

    // ---------- Formatage SQL (Alt+F) et macros (Alt+0 / Alt+M / Ctrl+Alt+1..9) ----------

    pub(super) fn format_active_editor(&mut self) {
        let tab = self.tabs.active_mut();
        let res = format::format_editor(&mut tab.editor, &FormatOptions::default());
        self.status = if res.empty {
            if res.selection_only {
                "Sélection vide : rien à formater.".into()
            } else {
                "Éditeur vide : rien à formater.".into()
            }
        } else if !res.changed {
            if res.selection_only {
                "Sélection déjà formatée.".into()
            } else {
                "SQL déjà formaté.".into()
            }
        } else if res.selection_only {
            "Sélection SQL formatée.".into()
        } else {
            "SQL formaté.".into()
        };
    }

    pub(super) fn handle_macro_action(&mut self, action: MacroAction) {
        match action {
            MacroAction::None => {}
            MacroAction::Status(msg) => self.status = msg,
            MacroAction::Execute { slot, name, sql } => self.run_macro(slot, &name, &sql),
        }
    }

    pub(super) fn run_macro(&mut self, slot: u8, name: &str, raw_sql: &str) {
        let selection = {
            let ed = &self.tabs.active().editor;
            ed.selection_range()
                .filter(|(s, e)| s != e)
                .map(|(s, e)| format::extract_selection(ed.lines(), s, e))
        };
        let sql = match macros::expand_macro(raw_sql, selection.as_deref()) {
            Ok(s) => s,
            Err(err) => {
                self.status = format!("Macro {slot} ({name}) : {err}");
                return;
            }
        };
        let Some((srv, db)) = self.current().cloned() else {
            self.status = "Aucune connexion : déplie d'abord une base dans l'arbre.".into();
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        self.pending_history = Some(history::Pending::start(
            sql.clone(),
            self.server_name(srv).to_string(),
            db.clone(),
        ));
        let label = format!("Macro {slot} : {name}");
        let stmts = crate::script::split_statements(&sql);
        self.view = View::Query;
        self.spawn_editor_or_macro_query(srv, &db, &label, sql, stmts);
    }

    pub(super) fn start_cell_edit(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(srv) = self.active_grid_server()
            && !self.guard_write(srv, crate::server_meta::WriteAction::EditCell)
        {
            return;
        }
        let in_dashboard = self.view == View::Dashboard;
        let tab = self.tabs.active_mut();
        let orig_row = tab.selected_original_row();
        if orig_row.is_some_and(|r| tab.pending.is_deleted(r)) {
            self.status =
                "Ligne marquée pour suppression : u pour annuler la suppression d'abord.".into();
            return;
        }
        match tab.edit.start_edit(orig_row, &tab.result, in_dashboard) {
            Ok(msg) => {
                let col = tab.result.columns.get(tab.edit.selected_col);
                if let (Some(row), Some(col)) = (orig_row, col)
                    && let Some(v) = tab.pending.cell(row, col).cloned()
                {
                    tab.edit.set_editing_value(v);
                }
                self.status = msg;
            }
            Err(msg) => self.status = msg,
        }
    }

    pub(super) fn start_row_delete(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(srv) = self.active_grid_server()
            && !self.guard_write(srv, crate::server_meta::WriteAction::DeleteRow)
        {
            return;
        }
        let in_dashboard = self.view == View::Dashboard;
        let tab = self.tabs.active_mut();
        let orig_row = tab.selected_original_row();
        match tab.edit.start_delete(orig_row, &tab.result, in_dashboard) {
            Ok(msg) | Err(msg) => self.status = msg,
        }
    }

    /// Refuse de remplacer la grille de l'onglet actif tant que des modifications sont en attente.
    pub(super) fn pending_blocks(&mut self) -> bool {
        let n = self.tabs.active().pending.count();
        if n > 0 {
            self.status = format!(
                "{n} modification(s) en attente dans la grille : Ctrl+S pour enregistrer ou U pour abandonner."
            );
            self.focus = Focus::Results;
            return true;
        }
        false
    }

    /// `L` : active / désactive le mode lot.
    pub(super) fn toggle_batch_mode(&mut self) {
        let tab = self.tabs.active();
        if !tab.pending.enabled {
            if self.view != View::Query || !tab.edit.is_editable() {
                self.status = "Mode lot : ouvre d'abord l'aperçu d'une table avec clé primaire (Entrée dans l'arbre).".into();
                return;
            }
            if let Some(srv) = self.active_grid_server()
                && !self.guard_write(srv, crate::server_meta::WriteAction::EditCell)
            {
                return;
            }
        }
        self.status = self.tabs.active_mut().pending.toggle();
    }

    /// `Ctrl+S` dans la grille : enregistre le lot en une transaction.
    pub(super) fn save_pending_batch(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(batch) = self.tabs.active().pending.batch() else {
            self.status = "Aucune modification en attente.".into();
            return;
        };
        if !self.guard_write(batch.target.server, crate::server_meta::WriteAction::EditCell) {
            return;
        }
        let srv = batch.target.server;
        let db = batch.target.db.clone();
        let label = format!(
            "Enregistrement du lot ({} modification(s))",
            self.tabs.active().pending.count()
        );
        self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
            let saved = crate::pending::save_batch(&conn, &batch).await?;
            Ok(Outcome::BatchSaved(saved))
        });
    }

    pub(super) fn start_row_insert(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(srv) = self.active_grid_server()
            && !self.guard_write(srv, crate::server_meta::WriteAction::InsertRow)
        {
            return;
        }
        let target = match self.tabs.active().edit.prepare_insert(self.view == View::Dashboard) {
            Ok(t) => t,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let srv = target.server;
        let db = target.db.clone();
        let db_arg = db.clone();
        let schema = target.schema.clone();
        let table = target.table.clone();
        let label = format!("Colonnes de {table}");
        self.spawn_for_tab(srv, &db_arg, label, move |conn, _| async move {
            let columns = crate::insert::fetch_table_columns(&conn, &schema, &table).await?;
            Ok(Outcome::InsertFormReady { server: srv, db, schema, table, columns })
        });
    }

    pub(super) fn on_edit_modal_key(&mut self, key: KeyEvent) {
        match self.tabs.active_mut().edit.handle_modal_key(key) {
            ModalAction::Consumed => {}
            ModalAction::Cancel(msg) => self.status = msg,
            ModalAction::SubmitUpdate(req) if self.tabs.active().pending.enabled => {
                let tab = self.tabs.active_mut();
                let col = tab.result.columns.iter().position(|c| *c == req.col_name);
                let original = col
                    .and_then(|c| tab.result.rows.get(req.row_idx).and_then(|r| r.get(c)))
                    .cloned()
                    .flatten();
                self.status = tab.pending.queue_update(req, original);
            }
            ModalAction::SubmitDelete(req) if self.tabs.active().pending.enabled => {
                let tab = self.tabs.active_mut();
                let cols = tab.result.columns.clone();
                self.status = tab.pending.queue_delete(req, cols);
            }
            ModalAction::SubmitUpdate(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Mise à jour de {}.{}", req.table, req.col_name);
                self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                    let row = edit::update_cell(&conn, &req).await?;
                    Ok(Outcome::CellUpdated { row_idx: req.row_idx, row })
                });
            }
            ModalAction::SubmitDelete(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Suppression dans {}", req.table);
                self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                    let affected = edit::delete_row(&conn, &req).await?;
                    Ok(Outcome::RowDeleted { row_idx: req.row_idx, affected })
                });
            }
            ModalAction::SubmitInsert(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Insertion dans {}", req.table);
                self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                    let row = crate::insert::insert_row(&conn, &req).await?;
                    Ok(Outcome::RowInserted { row })
                });
            }
        }
    }
}
