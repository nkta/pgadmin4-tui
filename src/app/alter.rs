//! Branchement des formulaires « Modifier les propriétés » (`F4`) :
//! tables et colonnes ([`crate::alter_table`]), fonctions/vues/vues matérialisées/séquences/index
//! ([`crate::alter_objects`]), rôles/bases/schémas ([`crate::alter_role`]).
//!
//! Chargement en tâche de fond, puis exécution ; le rafraîchissement de l'arbre réutilise
//! le mécanisme des formulaires de création ([`Outcome::FormExecuted`]).

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::*;
use crate::alter_objects::{self, AlterTargetKind};
use crate::alter_role::{self, AlterRoleAction};
use crate::alter_table::{self, AlterAction, AlterInit, AlterInitTarget, AlterRefresh};
use crate::forms::{SelectAfter, parent_node_index};
use crate::server_meta::WriteAction;

const BUSY_MSG: &str = "Une requête est déjà en cours (Échap pour l'annuler).";

/// Convertit le plan de rafraîchissement de `alter_table` en plan commun des formulaires.
/// Sans parent connu, une clé introuvable fait seulement afficher le message de succès.
pub(super) fn plan_from_alter_refresh(r: AlterRefresh) -> RefreshPlan {
    RefreshPlan {
        parent_key: r.refresh_parent.unwrap_or((
            NodeKind::Server,
            usize::MAX,
            None,
            None,
            None,
            String::new(),
        )),
        expand_schema_first: None,
        select_after: r.select_after.unwrap_or(SelectAfter::Parent),
        success_status: r.status_message,
    }
}

/// Nom d'une colonne d'après son libellé dans l'arbre (`"nom : type"`).
pub(super) fn column_name_from_label(label: &str) -> &str {
    label.split_once(" : ").map_or(label, |(n, _)| n).trim()
}

impl App {
    /// Vrai si l'un des panneaux de modification est ouvert.
    pub(super) fn alter_is_open(&self) -> bool {
        self.alter_table.is_open()
            || self.alter_objects.is_open()
            || self.alter_role.is_open()
            || self.create_obj.is_open()
    }

    /// Transmet une erreur de tâche aux panneaux de modification.
    pub(super) fn alter_on_error(&mut self, msg: &str) {
        self.alter_table.on_error(msg);
        self.alter_objects.on_error(msg);
        self.alter_role.on_error(msg);
        self.create_obj.on_error(msg);
    }

    /// Ferme les panneaux de modification après une exécution réussie.
    pub(super) fn alter_on_executed(&mut self) {
        self.alter_table.close();
        self.alter_objects.close();
        self.alter_role.close();
        self.create_obj.close();
    }

    fn alter_preflight(&mut self, server: usize) -> bool {
        if self.busy.is_some() {
            self.status = BUSY_MSG.into();
            return false;
        }
        self.guard_write(server, WriteAction::AlterObject)
    }

    fn parent_key_of(&self, idx: usize) -> Option<NodeKey> {
        parent_node_index(&self.nodes, idx).map(|p| self.nodes[p].key())
    }

    /// `F4` dans l'arbre : ouvre le formulaire de modification adapté au nœud sélectionné.
    pub(super) fn open_alter_form(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let server = node.server;
        let parent_key = self.parent_key_of(self.selected);
        let db = node.db.clone().unwrap_or_default();

        match node.kind {
            NodeKind::Table => {
                let (Some(schema), Some(parent_key)) = (node.schema.clone(), parent_key) else {
                    return;
                };
                if !self.alter_preflight(server) {
                    return;
                }
                let table = node.label.clone();
                let db2 = db.clone();
                self.spawn(
                    server,
                    &db,
                    format!("Propriétés de la table {table}…"),
                    move |conn, tpl| async move {
                        let props =
                            alter_table::fetch_table_props(&conn, &tpl, &schema, &table).await?;
                        Ok(Outcome::AlterTableReady(Box::new(AlterInit {
                            server,
                            db: db2,
                            version_num: conn.version_num,
                            refresh_parent: Some(parent_key),
                            target: AlterInitTarget::Table(Box::new(props)),
                        })))
                    },
                );
            }
            NodeKind::Column => {
                let (Some(schema), Some(table)) = (node.schema.clone(), node.table.clone()) else {
                    return;
                };
                if !crate::forms::belongs_to_table(&self.nodes, self.selected) {
                    self.status = "F4 : seules les colonnes de table sont modifiables.".into();
                    return;
                }
                if !self.alter_preflight(server) {
                    return;
                }
                let column = column_name_from_label(&node.label).to_string();
                let db2 = db.clone();
                self.spawn(
                    server,
                    &db,
                    format!("Propriétés de la colonne {column}…"),
                    move |conn, tpl| async move {
                        let props =
                            alter_table::fetch_column_props(&conn, &tpl, &schema, &table, &column)
                                .await?;
                        Ok(Outcome::AlterTableReady(Box::new(AlterInit {
                            server,
                            db: db2,
                            version_num: conn.version_num,
                            refresh_parent: parent_key,
                            target: AlterInitTarget::Column { schema, table, column: props },
                        })))
                    },
                );
            }
            NodeKind::Function
            | NodeKind::View
            | NodeKind::MatView
            | NodeKind::Sequence
            | NodeKind::Index => {
                let Some(kind) = AlterTargetKind::from_node_kind(node.kind) else { return };
                let (Some(oid), Some(parent_key)) = (node.oid, parent_key) else {
                    self.status = "F4 : objet sans identifiant (OID).".into();
                    return;
                };
                if !self.alter_preflight(server) {
                    return;
                }
                let db2 = db.clone();
                self.spawn(server, &db, kind.loading_label(), move |conn, tpl| async move {
                    let loaded = alter_objects::fetch_alter_object(
                        &conn, &tpl, server, db2, parent_key, kind, oid,
                    )
                    .await?;
                    Ok(Outcome::AlterObjectReady(Box::new(loaded)))
                });
            }
            NodeKind::LoginRole | NodeKind::GroupRole => {
                let Some(parent_key) = parent_key else { return };
                if !self.alter_preflight(server) {
                    return;
                }
                let maint = self.servers[server].dbname.clone();
                let oid = node.oid;
                self.alter_role.open_loading(
                    format!("Rôle « {} »", node.label),
                    server,
                    maint.clone(),
                    parent_key,
                );
                self.spawn(
                    server,
                    &maint,
                    format!("Propriétés du rôle {}…", node.label),
                    move |conn, tpl| async move {
                        let b = alter_role::fetch_role_bundle(&conn, &tpl, oid).await?;
                        Ok(Outcome::AlterRoleBundle(Box::new(b)))
                    },
                );
            }
            NodeKind::Database => {
                let Some(parent_key) = parent_key else { return };
                if !self.alter_preflight(server) {
                    return;
                }
                let maint = self.servers[server].dbname.clone();
                let name = node.label.clone();
                let oid = node.oid;
                self.alter_role.open_loading(
                    format!("Base « {name} »"),
                    server,
                    maint.clone(),
                    parent_key,
                );
                self.spawn(
                    server,
                    &maint,
                    format!("Propriétés de la base {name}…"),
                    move |conn, tpl| async move {
                        let b = alter_role::fetch_database_bundle(&conn, &tpl, oid, &name).await?;
                        Ok(Outcome::AlterDatabaseBundle(Box::new(b)))
                    },
                );
            }
            NodeKind::Schema => {
                let Some(parent_key) = parent_key else { return };
                if !self.alter_preflight(server) {
                    return;
                }
                let name = node.label.clone();
                let oid = node.oid;
                self.alter_role.open_loading(
                    format!("Schéma « {name} »"),
                    server,
                    db.clone(),
                    parent_key,
                );
                self.spawn(
                    server,
                    &db,
                    format!("Propriétés du schéma {name}…"),
                    move |conn, tpl| async move {
                        let b = alter_role::fetch_schema_bundle(&conn, &tpl, oid, &name).await?;
                        Ok(Outcome::AlterSchemaBundle(Box::new(b)))
                    },
                );
            }
            kind => {
                let Some(akind) = crate::alter_misc::AlterKind::from_node(kind) else {
                    self.status = "F4 : modification non disponible pour ce nœud (sélectionnez un objet, pas un dossier).".into();
                    return;
                };
                let (Some(oid), Some(parent_key)) = (node.oid, parent_key) else {
                    self.status =
                        "F4 : identifiant de l'objet introuvable (rafraîchissez avec F5).".into();
                    return;
                };
                if !self.alter_preflight(server) {
                    return;
                }
                // Objets globaux (tablespaces) : base de maintenance.
                let db = node.db.clone().unwrap_or_else(|| self.servers[server].dbname.clone());
                let mut ctx = crate::create_objects::CreateCtx {
                    server,
                    db: db.clone(),
                    schema: node.schema.clone(),
                    table: node.table.clone(),
                    parent_key,
                    version: 0,
                };
                let (what, _) = akind.label();
                self.spawn(
                    server,
                    &db,
                    format!("Propriétés : {what} « {} »…", node.label),
                    move |conn, _| async move {
                        ctx.version = conn.version_num;
                        let l = crate::alter_misc::load(&conn, akind, oid, ctx).await?;
                        Ok(Outcome::AlterMiscReady(Box::new(l)))
                    },
                );
            }
        }
    }

    /// `n` sur le dossier « Rôles » : formulaire « Nouveau rôle ».
    pub(super) fn open_new_role_form(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else { return };
        let server = node.server;
        if self.busy.is_some() {
            self.status = BUSY_MSG.into();
            return;
        }
        if !self.guard_write(server, WriteAction::CreateObject) {
            return;
        }
        let maint = self.servers[server].dbname.clone();
        self.alter_role.open_loading("Nouveau rôle".into(), server, maint.clone(), node.key());
        self.spawn(server, &maint, "Préparation du nouveau rôle…", move |conn, tpl| async move {
            let b = alter_role::fetch_role_bundle(&conn, &tpl, None).await?;
            Ok(Outcome::AlterRoleBundle(Box::new(b)))
        });
    }

    /// `Suppr` sur un rôle : suppression avec choix de réaffectation des objets.
    pub(super) fn open_drop_role_form(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else { return };
        let Some(parent_key) = self.parent_key_of(self.selected) else { return };
        let server = node.server;
        if self.busy.is_some() {
            self.status = BUSY_MSG.into();
            return;
        }
        if !self.guard_write(server, WriteAction::DropObject) {
            return;
        }
        let maint = self.servers[server].dbname.clone();
        let ver = self.server_version(server).unwrap_or(0);
        self.alter_role.open_drop_role(
            server,
            maint,
            parent_key,
            node.label.clone(),
            ver,
            &self.templates,
        );
    }

    /// Touche reçue quand un panneau de modification est ouvert.
    pub(super) fn on_alter_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            return;
        }
        if self.create_obj.is_open() {
            let alter = self.create_obj.is_alter();
            match self.create_obj.on_key(key) {
                crate::create_objects::CreateAction::None => {}
                crate::create_objects::CreateAction::Close => {
                    self.status =
                        if alter { "Modification annulée." } else { "Création annulée." }.into()
                }
                crate::create_objects::CreateAction::Execute(req) => self.run_create_object(*req),
            }
        } else if self.alter_table.is_open() {
            match self.alter_table.on_key(key, &self.templates) {
                AlterAction::None => {}
                AlterAction::Close => self.status = "Modification annulée.".into(),
                AlterAction::Execute { server, db, sql, label, refresh } => {
                    let plan = plan_from_alter_refresh(*refresh);
                    self.spawn(server, &db, label, move |conn, _| async move {
                        alter_table::execute_in_transaction(&conn, &sql).await?;
                        Ok(Outcome::FormExecuted(plan))
                    });
                }
            }
        } else if self.alter_objects.is_open() {
            match self.alter_objects.on_key(key) {
                alter_objects::AlterAction::Consumed => {}
                alter_objects::AlterAction::Closed(msg) => self.status = msg,
                alter_objects::AlterAction::Execute(req) => {
                    let req = *req;
                    let plan = req.refresh;
                    let sql = req.sql;
                    self.spawn(req.server, &req.db, req.task_label, move |conn, _| async move {
                        alter_objects::execute_alter_sql(&conn, &sql).await?;
                        Ok(Outcome::FormExecuted(plan))
                    });
                }
            }
        } else if self.alter_role.is_open() {
            match self.alter_role.on_key(key, &self.templates) {
                AlterRoleAction::Consumed => {}
                AlterRoleAction::Closed(msg) => self.status = msg,
                AlterRoleAction::Execute(req) => self.run_alter_role(*req),
            }
        }
    }

    fn run_alter_role(&mut self, req: alter_role::AlterRoleExecRequest) {
        // Fermer les connexions ouvertes sur une base renommée (PostgreSQL refuse sinon).
        if let Some(name) = &req.disconnect_db {
            self.conns.remove(&(req.server, name.clone()));
        }
        if let Some((old, _)) = &req.renamed_db {
            self.conns.remove(&(req.server, old.clone()));
        }
        let plan = req.refresh;
        let sql = req.sql;
        let transactional = req.transactional;
        self.spawn(req.server, &req.db, req.task_label, move |conn, _| async move {
            if transactional {
                alter_role::execute_statements_tx(&conn, &sql).await?;
            } else {
                alter_role::execute_statements_autocommit(&conn, &sql).await?;
            }
            Ok(Outcome::FormExecuted(plan))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nom_de_colonne_depuis_libelle() {
        assert_eq!(column_name_from_label("prénom : text"), "prénom");
        assert_eq!(column_name_from_label("id"), "id");
        assert_eq!(column_name_from_label("a : numeric(10,2)"), "a");
    }

    #[test]
    fn plan_sans_parent() {
        let plan = plan_from_alter_refresh(AlterRefresh {
            server: 0,
            db: "demo".into(),
            refresh_parent: None,
            secondary_schema_tables: None,
            select_after: None,
            status_message: "ok".into(),
        });
        assert_eq!(plan.select_after, SelectAfter::Parent);
        assert_eq!(plan.success_status, "ok");
        assert_eq!(plan.parent_key.1, usize::MAX);
    }
}
