//! Outils et modales : droits, import, maintenance, sauvegarde, formulaires, serveurs, Schema Diff, ERD.

use super::*;

impl App {
    /// Droits (ACL) sur une table, vue, séquence, fonction, schéma ou base.
    pub(super) fn object_grants(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let Some(kind) = roles::GrantObjectKind::from_node_kind(n.kind) else {
            self.status =
                "Droits disponibles sur une table, vue, séquence, fonction, schéma ou base.".into();
            return;
        };
        let (Some(oid), Some(db)) = (n.oid, n.db.clone()) else {
            self.status = "Impossible de déterminer l'objet sélectionné.".into();
            return;
        };
        let name = n.label.clone();
        self.view = View::Query;
        self.spawn_for_tab(
            n.server,
            &db,
            format!("Droits de {name}"),
            move |conn, tpl| async move {
                let (res, status) =
                    roles::fetch_object_grants(&conn, &tpl, kind, oid, &name).await?;
                Ok(Outcome::Rows { res, status })
            },
        );
    }

    /// Assistant GRANT / REVOKE (`G`) sur une table, vue, séquence, fonction, schéma ou base.
    pub(super) fn open_grant_wizard(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        let srv_idx = n.server;
        if !self.guard_write(srv_idx, crate::server_meta::WriteAction::ManageGrants) {
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        let req = match grant::resolve_grant_node(n) {
            Ok(r) => r,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let srv = req.server;
        let db = req.db.clone();
        let label = format!("Chargement des droits de {}", req.label);
        self.spawn(srv, &db, label, move |conn, tpl| async move {
            let init = grant::fetch_grant_init(&conn, &tpl, req).await?;
            Ok(Outcome::GrantReady(Box::new(init)))
        });
    }

    pub(super) fn on_grant_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            self.grant.on_error("Exécution annulée.");
            return;
        }
        match self.grant.on_key(key) {
            GrantAction::Consumed => {}
            GrantAction::Closed(msg) => self.status = msg,
            GrantAction::Execute(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let sql = req.sql;
                let kind = req.kind;
                let oid = req.oid;
                let obj_label = req.object_label;
                let done_summary = req.done_summary;
                self.spawn_for_tab(srv, &db, req.task_label, move |conn, tpl| async move {
                    grant::execute_grant_sql(&conn, &sql).await?;
                    let (res, grants_status) =
                        roles::fetch_object_grants(&conn, &tpl, kind, oid, &obj_label).await?;
                    Ok(Outcome::GrantExecuted {
                        res,
                        status: format!("{done_summary} · {grants_status}"),
                    })
                });
            }
        }
    }

    /// Ouvre la modale d'import CSV / TSV / texte (`I`) sur la table sélectionnée de l'arbre.
    pub(super) fn open_import(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        if n.kind != NodeKind::Table {
            self.status =
                "Sélectionne une table dans l'arbre pour importer des données (I).".into();
            return;
        }
        let (Some(db), Some(schema)) = (n.db.clone(), n.schema.clone()) else {
            return;
        };
        let srv = n.server;
        let table = n.label.clone();
        if !self.guard_write(srv, crate::server_meta::WriteAction::Import) {
            return;
        }
        let label = format!("Chargement des colonnes de {schema}.{table}");
        let db_for_job = db.clone();
        self.spawn(srv, &db, label, move |conn, _tpl| async move {
            let cols = crate::insert::fetch_table_columns(&conn, &schema, &table)
                .await?
                .into_iter()
                .map(ImportColumn::from_column_info)
                .collect();
            let base_dir =
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            Ok(Outcome::ImportReady(Box::new(ImportInit {
                server: srv,
                db: db_for_job,
                schema,
                table,
                columns: cols,
                base_dir,
            })))
        });
    }

    pub(super) fn on_import_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.import.is_submitting() {
            self.import.request_cancel();
            self.cancel();
            return;
        }
        match self.import.on_key(key) {
            ImportAction::None => {}
            ImportAction::Closed(msg) => self.status = msg,
            ImportAction::Execute { spec, progress } => {
                let target = format!("{}.{}", spec.schema, spec.table);
                let label = progress.label();
                self.spawn(spec.server, &spec.db, label, move |conn, _tpl| async move {
                    let res = import::execute_copy_import(
                        &conn,
                        &spec.copy_sql,
                        &spec.path,
                        &target,
                        &progress,
                    )
                    .await?;
                    Ok(Outcome::ImportFinished(res))
                });
            }
        }
    }

    /// Ouvre l'outil « Maintenance » (`M`) sur une base, un schéma, une table,
    /// une vue matérialisée ou un index de l'arbre.
    pub(super) fn open_maintenance(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        let target = match n.kind {
            NodeKind::Database => {
                Some(MaintenanceTarget::Database { server: n.server, db: n.label.clone() })
            }
            NodeKind::Schema => n.db.clone().map(|db| MaintenanceTarget::Schema {
                server: n.server,
                db,
                schema: n.label.clone(),
            }),
            NodeKind::Table => match (n.db.clone(), n.schema.clone()) {
                (Some(db), Some(schema)) => Some(MaintenanceTarget::Table {
                    server: n.server,
                    db,
                    schema,
                    table: n.label.clone(),
                }),
                _ => None,
            },
            NodeKind::MatView => match (n.db.clone(), n.schema.clone()) {
                (Some(db), Some(schema)) => Some(MaintenanceTarget::MatView {
                    server: n.server,
                    db,
                    schema,
                    mview: n.label.clone(),
                }),
                _ => None,
            },
            NodeKind::Index => match (n.db.clone(), n.schema.clone(), n.table.clone()) {
                (Some(db), Some(schema), Some(table)) => Some(MaintenanceTarget::Index {
                    server: n.server,
                    db,
                    schema,
                    table,
                    index: n.label.clone(),
                }),
                _ => None,
            },
            _ => None,
        };
        let Some(target) = target else {
            self.status =
                "Sélectionne une base, un schéma, une table, une vue matérialisée ou un index (M)."
                    .into();
            return;
        };
        let srv = target.server();
        if !self.guard_write(srv, crate::server_meta::WriteAction::Maintenance) {
            return;
        }
        let db = target.db().to_string();
        if let Some(conn) = self.conns.get(&(srv, db.clone())) {
            let version_num = conn.version_num;
            self.status = self.maintenance.open(MaintenanceInit { target, version_num });
            return;
        }
        let label = format!("Connexion à {db}");
        self.spawn(srv, &db, label, move |conn, _tpl| async move {
            Ok(Outcome::MaintenanceReady(Box::new(MaintenanceInit {
                target,
                version_num: conn.version_num,
            })))
        });
    }

    pub(super) fn on_maintenance_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            self.maintenance.on_error("Exécution annulée.");
            return;
        }
        match self.maintenance.on_key(key) {
            MaintenanceAction::Consumed => {}
            MaintenanceAction::Closed(msg) => self.status = msg,
            MaintenanceAction::Execute(req) => {
                let srv = req.target.server();
                let db = req.target.db().to_string();
                let target = req.target;
                let op = req.op;
                let sql = req.sql;
                // Toujours exécuté via `spawn_for_tab` (`ConnScope::Shared`, auto-commit),
                // jamais sur la connexion d'un onglet en transaction manuelle.
                self.spawn_for_tab(srv, &db, req.task_label, move |conn, _tpl| async move {
                    let (res, status) =
                        maintenance::execute_maintenance(&conn, op, &target, &sql).await?;
                    Ok(Outcome::MaintenanceExecuted { res, status })
                });
            }
        }
    }

    pub(super) fn open_backup(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let target = match node.kind {
            NodeKind::Server => BackupTarget::Server {
                name: node.label.clone(),
                db: self.servers[node.server].dbname.clone(),
            },
            NodeKind::Database => BackupTarget::Database { db: node.label.clone() },
            NodeKind::Schema => match &node.db {
                Some(db) => BackupTarget::Schema { db: db.clone(), schema: node.label.clone() },
                None => return,
            },
            NodeKind::Table => match (&node.db, &node.schema) {
                (Some(db), Some(schema)) => BackupTarget::Table {
                    db: db.clone(),
                    schema: schema.clone(),
                    table: node.label.clone(),
                },
                _ => return,
            },
            _ => {
                self.status = "Sélectionne un serveur, une base, un schéma ou une table pour sauvegarder (b).".into();
                return;
            }
        };
        let server = match self.server_with_session_password(node.server) {
            Ok(s) => s,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let ver = self.server_version(node.server);
        self.status = self.backup.open_backup(server, ver, target, &self.rt);
    }

    /// `P` : console psql sur la base du nœud sélectionné (base du serveur par défaut).
    pub(super) fn open_psql(&mut self) {
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let srv = node.server;
        let db = node.db.clone().unwrap_or_else(|| self.servers[srv].dbname.clone());
        let server = match self.server_with_session_password(srv) {
            Ok(s) => s,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let name = self.servers[srv].name.clone();
        self.external = Some(crate::psql::build_psql_command(&server, &db, &name));
        self.status = format!("Console psql sur {name}/{db}…");
    }

    pub(super) fn open_restore(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let srv = node.server;
        let db_name = node.label.clone();
        if node.kind != NodeKind::Database {
            self.status = "Sélectionne une base dans l'arbre pour restaurer (R).".into();
            return;
        }
        if !self.guard_write(srv, crate::server_meta::WriteAction::Restore) {
            return;
        }
        let server = match self.server_with_session_password(srv) {
            Ok(s) => s,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let ver = self.server_version(srv);
        self.status = self.backup.open_restore(server, ver, db_name, &self.rt);
    }

    pub(super) fn open_rename_form(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(n) = self.nodes.get(self.selected)
            && !self.guard_write(n.server, crate::server_meta::WriteAction::RenameObject)
        {
            return;
        }
        let ver =
            self.nodes.get(self.selected).and_then(|n| self.server_version(n.server)).unwrap_or(0);
        match forms::resolve_rename(&self.nodes, self.selected, ver) {
            Ok(init) => self.status = self.forms.open(init),
            Err(msg) => self.status = msg,
        }
    }

    pub(super) fn open_drop_form(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(n) = self.nodes.get(self.selected)
            && !self.guard_write(n.server, crate::server_meta::WriteAction::DropObject)
        {
            return;
        }
        let ver =
            self.nodes.get(self.selected).and_then(|n| self.server_version(n.server)).unwrap_or(0);
        // Objets globaux (tablespaces) : pas de base dans l'arbre → base de maintenance.
        let resolution = match self.nodes.get(self.selected) {
            Some(n) if n.db.is_none() && n.kind == NodeKind::Tablespace => {
                let mut nodes = self.nodes.clone();
                let maint = self.servers[n.server].dbname.clone();
                nodes[self.selected].db = Some(maint);
                forms::resolve_drop(&nodes, self.selected, ver)
            }
            _ => forms::resolve_drop(&self.nodes, self.selected, ver),
        };
        match resolution {
            DropResolution::Open(init) => self.status = self.forms.open(*init),
            DropResolution::Rejected(msg) => self.status = msg,
            DropResolution::FetchFunction {
                server,
                db,
                schema,
                oid,
                fallback_label,
                parent_key,
            } => {
                let db_arg = db.clone();
                self.spawn(
                    server,
                    &db_arg,
                    format!("Signature de {fallback_label}"),
                    move |conn, tpl| async move {
                        let (name, args, is_procedure) =
                            forms::fetch_function_signature(&conn, &tpl, oid).await?;
                        Ok(Outcome::FormReady(FormInit {
                            server,
                            db,
                            version_num: conn.version_num,
                            refresh_parent: parent_key,
                            expand_schema_first: None,
                            kind: forms::FormInitKind::Drop(forms::DropTarget::Function {
                                schema,
                                name,
                                args,
                                is_procedure,
                            }),
                        }))
                    },
                );
            }
        }
    }

    pub(super) fn on_form_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            return;
        }
        match self.forms.on_key(key) {
            FormAction::Consumed => {}
            FormAction::Closed(msg) => self.status = msg,
            FormAction::Execute(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let sql = req.sql;
                let refresh = req.refresh;
                self.spawn(srv, &db, req.task_label, move |conn, _| async move {
                    forms::execute_form_sql(&conn, &sql).await?;
                    Ok(Outcome::FormExecuted(refresh))
                });
            }
        }
    }

    pub(super) fn start_form_refresh(&mut self, plan: RefreshPlan) {
        if let Some(schema_key) = &plan.expand_schema_first
            && let Some(schema_idx) = self.nodes.iter().position(|n| n.key() == *schema_key)
            && !self.nodes[schema_idx].expanded
        {
            self.expand_at(schema_idx);
        }
        if let Some(parent_idx) = self.nodes.iter().position(|n| n.key() == plan.parent_key) {
            self.collapse_at(parent_idx);
            self.expand_at(parent_idx);
            self.status = plan.success_status;
        } else {
            let _ = self.forms.take_pending_refresh_for(&plan.parent_key);
            self.status = plan.success_status;
        }
    }

    pub(super) fn finish_form_refresh(&mut self, parent: &NodeKey, plan: RefreshPlan) {
        if let Some(parent_idx) = self.nodes.iter().position(|n| n.key() == *parent) {
            self.selected = plan.find_selected_index(&self.nodes, parent_idx);
            self.focus = Focus::Tree;
        }
        self.status = plan.success_status;
    }

    // ---------- Gestion des serveurs (A / E / Suppr) ----------

    pub(super) fn open_add_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        self.servers_panel.open_add(&self.servers);
    }

    pub(super) fn open_edit_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match self.nodes.get(self.selected) {
            Some(n) if n.kind == NodeKind::Server => {
                let srv = n.server;
                let pw = self.auth.session_password(srv).map(str::to_string);
                let ssh_pw = self.auth.session_ssh_password(srv).map(str::to_string);
                let ssh_pp = self.auth.session_ssh_passphrase(srv).map(str::to_string);
                self.servers_panel.open_edit(srv, &self.servers, pw);
                self.servers_panel.set_ssh_session_secrets(ssh_pw, ssh_pp);
            }
            None => {
                self.status = "Aucun serveur à modifier : appuie sur A pour en ajouter un.".into();
            }
            Some(_) => {
                self.status = "Sélectionne un serveur dans l'arbre pour le modifier (E).".into();
            }
        }
    }

    pub(super) fn open_delete_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(n) = self.nodes.get(self.selected)
            && n.kind == NodeKind::Server
        {
            self.servers_panel.open_delete(n.server, &self.servers);
        }
    }

    pub(super) fn on_server_panel_key(&mut self, key: KeyEvent) {
        match self.servers_panel.on_key(key, &self.rt) {
            ServerAction::None => {}
            ServerAction::Status(msg) => self.status = msg,
            ServerAction::Added(server) => {
                let new_idx = self.servers.len();
                let name = server.name.clone();
                self.servers.push(server);
                self.rebuild_roots(Some);
                self.expand_collapsed_groups();
                if let Some(pos) = self
                    .nodes
                    .iter()
                    .position(|n| n.kind == NodeKind::Server && n.server == new_idx)
                {
                    self.selected = pos;
                }
                self.focus = Focus::Tree;
                self.status = format!("Serveur « {name} » ajouté dans config.toml.");
            }
            ServerAction::Updated { index, server } => {
                let Some(old) = self.servers.get(index).cloned() else {
                    return;
                };
                let conn_changed = servers::connection_changed(&old, &server);
                let ep_changed = servers::endpoint_changed(&old, &server);
                let name = server.name.clone();
                let group_changed = old.group != server.group;
                self.servers[index] = server;
                if group_changed {
                    self.rebuild_roots(Some);
                    self.expand_collapsed_groups();
                }
                if ep_changed {
                    self.auth.clear_server(index);
                }
                if conn_changed {
                    self.conns.retain(|(s, _), _| *s != index);
                    let affected = self.transactions.invalidate_server(index);
                    self.tabs.reset_tx_for_tabs(&affected);
                    self.complete.invalidate_server(index);
                    self.tunnels.close_server(&self.rt, index);
                    if let Some(pos) = self
                        .nodes
                        .iter()
                        .position(|n| n.kind == NodeKind::Server && n.server == index)
                    {
                        self.collapse_at(pos);
                    }
                    if self.view == View::Dashboard
                        && self.current().is_some_and(|(s, _)| *s == index)
                    {
                        self.dashboard.reset();
                    }
                }
                if let Some(pos) =
                    self.nodes.iter().position(|n| n.kind == NodeKind::Server && n.server == index)
                {
                    self.nodes[pos].label = name.clone();
                    self.selected = pos;
                }
                self.focus = Focus::Tree;
                self.status = format!("Serveur « {name} » mis à jour dans config.toml.");
            }
            ServerAction::Removed { index, name } => {
                if index >= self.servers.len() {
                    return;
                }
                self.servers.remove(index);
                self.rebuild_roots(|s| match s.cmp(&index) {
                    std::cmp::Ordering::Less => Some(s),
                    std::cmp::Ordering::Equal => None,
                    std::cmp::Ordering::Greater => Some(s - 1),
                });
                if self.nodes.is_empty() {
                    self.selected = 0;
                } else {
                    // Sélectionne le serveur suivant (désormais à l'indice `index`) ou le dernier serveur.
                    self.selected = self
                        .nodes
                        .iter()
                        .position(|n| n.kind == NodeKind::Server && n.server == index)
                        .or_else(|| self.nodes.iter().rposition(|n| n.kind == NodeKind::Server))
                        .unwrap_or(0);
                }
                self.conns = self
                    .conns
                    .drain()
                    .filter_map(|((s, db), conn)| {
                        if s == index {
                            None
                        } else if s > index {
                            Some(((s - 1, db), conn))
                        } else {
                            Some(((s, db), conn))
                        }
                    })
                    .collect();
                self.tabs.remap_server_removed(index);
                let removed_tx = self.transactions.remap_server_removed(index);
                self.tabs.reset_tx_for_tabs(&removed_tx);
                self.auth.on_server_removed(index);
                self.tunnels.on_server_removed(&self.rt, index);
                self.complete.on_server_removed(index);
                self.search.on_server_removed(index);
                if self.view == View::Dashboard && self.current().is_none() {
                    self.view = View::Query;
                    self.dashboard.reset();
                    self.sessions.close();
                }
                self.focus = Focus::Tree;
                self.status = format!("Serveur « {name} » retiré de config.toml.");
            }
        }
    }

    // ---------- Schema Diff (Ctrl+D) ----------

    /// Ouvre la modale Schema Diff sur le schéma sélectionné dans l'arbre (`Ctrl+D`).
    pub(super) fn open_schema_diff(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        if node.kind != NodeKind::Schema {
            self.status = schema_diff::not_a_schema_error().to_string();
            return;
        }
        let Some(db) = node.db.clone() else {
            self.status = schema_diff::not_a_schema_error().to_string();
            return;
        };
        let source = SchemaEndpoint {
            server_idx: node.server,
            server_name: self.server_name(node.server).to_string(),
            db: db.clone(),
            schema: node.label.clone(),
        };
        let servers: Vec<String> = self.servers.iter().map(|s| s.name.clone()).collect();
        // Pré-remplit avec les bases et schémas déjà connus dans l'arbre pour un affichage instantané.
        let initial_dbs: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| n.server == node.server && n.kind == NodeKind::Database)
            .map(|n| n.label.clone())
            .collect();
        let initial_schemas: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| {
                n.server == node.server
                    && n.kind == NodeKind::Schema
                    && n.db.as_deref() == Some(db.as_str())
            })
            .map(|n| n.label.clone())
            .collect();
        let action = self.schema_diff.open(source, servers, initial_dbs, initial_schemas);
        self.handle_schema_diff_action(action);
    }

    pub(super) fn handle_schema_diff_action(&mut self, action: SchemaDiffAction) {
        match action {
            SchemaDiffAction::Consumed | SchemaDiffAction::Closed => {}
            SchemaDiffAction::LoadDatabases { server_idx } => {
                let Some(server) = self.servers.get(server_idx) else {
                    return;
                };
                let db = server.dbname.clone();
                let label = format!("Bases de {}", server.name);
                self.spawn(server_idx, &db, label, move |conn, tpl| async move {
                    let databases = schema_diff::fetch_databases(&conn, &tpl).await?;
                    Ok(Outcome::SchemaDiffDatabases { server_idx, databases })
                });
            }
            SchemaDiffAction::LoadSchemas { server_idx, db } => {
                let label = format!("Schémas de {db}");
                let db_name = db.clone();
                self.spawn(server_idx, &db, label, move |conn, tpl| async move {
                    let schemas = schema_diff::fetch_schemas(&conn, &tpl).await?;
                    Ok(Outcome::SchemaDiffSchemas { server_idx, db: db_name, schemas })
                });
            }
            SchemaDiffAction::RunDiff { source, target } => {
                let src_srv = source.server_idx;
                let src_db = source.db.clone();
                let tgt_key: ConnKey = (target.server_idx, target.db.clone());
                let same_conn =
                    (src_srv, src_db.as_str()) == (target.server_idx, target.db.as_str());
                let existing_tgt =
                    (!same_conn).then(|| self.conns.get(&tgt_key).cloned()).flatten();
                let tgt_server = self.servers[target.server_idx].clone();
                let tgt_pw = self.auth.session_password(target.server_idx).map(str::to_string);
                let tgt_ssh_pw =
                    self.auth.session_ssh_password(target.server_idx).map(str::to_string);
                let tgt_ssh_pp =
                    self.auth.session_ssh_passphrase(target.server_idx).map(str::to_string);
                let tunnels = self.tunnels.clone();
                let label = format!("Schema Diff {} → {}", source.schema, target.schema);
                self.view = View::Query;
                self.spawn_for_tab(src_srv, &src_db, label, move |src_conn, tpl| async move {
                    let (tgt_conn, extra_conn) = if same_conn {
                        (src_conn.clone(), None)
                    } else if let Some(c) = existing_tgt {
                        (c, None)
                    } else {
                        let endpoint = if tgt_server.has_tunnel() {
                            let port = tunnels
                                .ensure_tunnel(
                                    target.server_idx,
                                    &tgt_server,
                                    tgt_ssh_pw.as_deref(),
                                    tgt_ssh_pp.as_deref(),
                                )
                                .await
                                .map_err(|e| anyhow!("{e}"))?;
                            Some(("127.0.0.1", port))
                        } else {
                            None
                        };
                        let c = Arc::new(
                            Db::connect_with_endpoint(
                                &tgt_server,
                                &target.db,
                                tgt_pw.as_deref(),
                                endpoint,
                            )
                            .await?,
                        );
                        (c.clone(), Some((tgt_key, c)))
                    };
                    let snap_src =
                        schema_diff::fetch_schema_snapshot(&src_conn, &tpl, &source.schema).await?;
                    let snap_tgt =
                        schema_diff::fetch_schema_snapshot(&tgt_conn, &tpl, &target.schema).await?;
                    let report = schema_diff::compare_schemas(&snap_src, &snap_tgt, source, target);
                    Ok(Outcome::SchemaDiffResult { report: Box::new(report), extra_conn })
                });
            }
        }
    }

    /// Ouvre dans l'éditeur le diff unifié texte de l'objet sélectionné dans la grille Schema Diff.
    pub(super) fn open_schema_diff_item(&mut self) {
        let tab = self.tabs.active_mut();
        let Some(orig_row) = tab.selected_original_row() else {
            return;
        };
        let Some(report) = &tab.schema_diff else {
            return;
        };
        let Some(diff_text) = report.format_item_diff(orig_row) else {
            return;
        };
        let label = report
            .items
            .get(orig_row)
            .map(|it| format!("{} « {} » ({})", it.kind.label(), it.name, it.status.label()))
            .unwrap_or_default();
        tab.set_editor_text(&diff_text);
        self.status =
            format!("Diff DDL affiché dans l'éditeur : {label} · s : script de migration");
    }

    /// Ouvre un nouvel onglet de requête contenant le script SQL de migration (cible → source),
    /// sans jamais l'exécuter automatiquement (`s` dans la grille Schema Diff).
    pub(super) fn open_schema_diff_migration(&mut self) {
        let Some(report) = self.tabs.active().schema_diff.clone() else {
            return;
        };
        let target_key: ConnKey = (report.target.server_idx, report.target.db.clone());
        let id = self.tabs.open(Some(target_key));
        if let Some(tab) = self.tabs.get_mut_by_id(id) {
            tab.custom_title =
                Some(format!("Migration {}→{}", report.target.schema, report.source.schema));
            tab.set_editor_text(&report.migration_sql);
        }
        self.view = View::Query;
        self.focus = Focus::Editor;
        self.status = if report.has_differences() {
            format!(
                "Script de migration ({} → {}) ouvert dans un nouvel onglet (non exécuté · F5 pour lancer).",
                report.target.schema, report.source.schema
            )
        } else {
            "Les deux schémas sont identiques : aucune migration nécessaire.".into()
        };
    }

    // ---------- Diagramme ERD ----------

    /// Ouvre le diagramme ERD en tâche de fond pour le schéma ou la table sélectionné(e) (`r`).
    pub(super) fn open_erd(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let (srv, Some(db), scope, label) = (
            node.server,
            node.db.clone(),
            match node.kind {
                NodeKind::Schema => node.schema.clone().map(|schema| ErdScope::Schema { schema }),
                NodeKind::Table => match (node.schema.clone(), node.table.clone(), node.oid) {
                    (Some(schema), Some(table), Some(oid)) => {
                        Some(ErdScope::Table { schema, table, oid })
                    }
                    _ => None,
                },
                _ => None,
            },
            match node.kind {
                NodeKind::Schema => {
                    format!("Diagramme ERD · schéma {}", node.schema.as_deref().unwrap_or(""))
                }
                NodeKind::Table => format!(
                    "Diagramme ERD · {}.{}",
                    node.schema.as_deref().unwrap_or(""),
                    node.table.as_deref().unwrap_or("")
                ),
                _ => String::new(),
            },
        ) else {
            self.status =
                "Sélectionne un schéma ou une table dans l'arbre pour ouvrir le diagramme ERD (r)."
                    .into();
            return;
        };
        let Some(scope) = scope else {
            self.status =
                "Sélectionne un schéma ou une table dans l'arbre pour ouvrir le diagramme ERD (r)."
                    .into();
            return;
        };
        let server_name = self.server_name(srv).to_string();
        let db_name = db.clone();
        self.spawn(srv, &db, label, move |conn, tpl| async move {
            let diagram = erd::fetch_erd(&conn, &tpl, server_name, db_name, scope).await?;
            Ok(Outcome::Erd(diagram))
        });
    }

    /// Gère les touches lorsque le panneau plein écran « Diagramme ERD » est ouvert.
    pub(super) fn on_erd_key(&mut self, key: KeyEvent) {
        match self.erd.on_key(key) {
            ErdAction::None => {}
            ErdAction::Closed => {
                self.status = "Diagramme ERD fermé.".into();
            }
            ErdAction::SelectTable { db, schema, table, oid, .. } => {
                let server = self.erd.server_idx;
                let db_opt = Some(db);
                let schema_opt = Some(schema.clone());
                let table_opt = Some(table.clone());
                let steps = vec![
                    search::PathStep {
                        kind: NodeKind::Server,
                        server,
                        db: None,
                        schema: None,
                        table: None,
                        label: None,
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Database,
                        server,
                        db: db_opt.clone(),
                        schema: None,
                        table: None,
                        label: db_opt.clone(),
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Schema,
                        server,
                        db: db_opt.clone(),
                        schema: schema_opt.clone(),
                        table: None,
                        label: schema_opt.clone(),
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Folder(Coll::Tables),
                        server,
                        db: db_opt.clone(),
                        schema: schema_opt.clone(),
                        table: None,
                        label: None,
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Table,
                        server,
                        db: db_opt,
                        schema: schema_opt,
                        table: table_opt.clone(),
                        label: table_opt,
                        oid: Some(oid),
                    },
                ];
                let status =
                    format!("Table {schema}.{table} sélectionnée depuis le diagramme ERD.");
                self.focus = Focus::Tree;
                self.search.start_reveal_steps(steps, status);
                self.advance_search_reveal();
            }
            ErdAction::ExportMermaid { title, content } => {
                let conn_key =
                    self.erd.diagram.as_ref().map(|d| (self.erd.server_idx, d.db.clone()));
                let id = self.tabs.open(conn_key);
                if let Some(tab) = self.tabs.get_mut_by_id(id) {
                    tab.custom_title = Some(title.clone());
                    tab.set_editor_text(&content);
                }
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = format!("{title} ouvert dans un nouvel onglet de l'éditeur.");
            }
            ErdAction::Status(msg) => self.status = msg,
            ErdAction::ExportDot { title, content } | ErdAction::ExportSql { title, content } => {
                let conn_key =
                    self.erd.diagram.as_ref().map(|d| (self.erd.server_idx, d.db.clone()));
                let id = self.tabs.open(conn_key);
                if let Some(tab) = self.tabs.get_mut_by_id(id) {
                    tab.custom_title = Some(title.clone());
                    tab.set_editor_text(&content);
                }
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = format!("{title} ouvert dans un nouvel onglet de l'éditeur.");
            }
        }
    }
}

impl App {
    /// F11 : écran de préférences.
    pub(super) fn open_prefs(&mut self) {
        let config = std::fs::read_to_string(crate::config::path()).unwrap_or_default();
        let (statement_timeout_s, lock_timeout_s) = crate::prefs::parse_timeouts(&config);
        self.prefs.open(&crate::prefs::Prefs {
            theme: self.theme.name,
            max_rows: self.max_rows,
            statement_timeout_s,
            lock_timeout_s,
            mouse: self.mouse,
        });
    }

    pub(super) fn on_prefs_key(&mut self, key: ratatui::crossterm::event::KeyEvent) {
        use crate::prefs::PrefsAction;
        match self.prefs.on_key(key) {
            PrefsAction::None => {}
            PrefsAction::PreviewTheme(t) => self.theme.set_name(t),
            PrefsAction::Cancelled(t) => {
                self.theme.set_name(t);
                self.status = "Préférences inchangées.".into();
            }
            PrefsAction::Save(p) => {
                self.theme.set_name(p.theme);
                self.max_rows = p.max_rows;
                self.mouse = p.mouse;
                crate::prefs::set_session_timeouts(p.statement_timeout_s, p.lock_timeout_s);
                self.status = match crate::prefs::save(
                    &p,
                    &crate::config::path(),
                    &crate::theme::default_path(),
                ) {
                    Ok(()) => "Préférences enregistrées (délais : nouvelles connexions).".into(),
                    Err(e) => format!("Préférences appliquées, mais non enregistrées : {e:#}"),
                };
            }
        }
    }
}
