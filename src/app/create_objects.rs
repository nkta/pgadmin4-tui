//! Branchement des formulaires de création d'objets ([`crate::create_objects`]) :
//! `n` sur un dossier Vues, Vues matérialisées, Fonctions, Séquences, Index, Contraintes,
//! Triggers, Types, Domaines ou Extensions.

use super::*;
use crate::create_objects::{self, CreateCtx, CreateKind};
use crate::forms::parent_node_index;
use crate::server_meta::WriteAction;

/// Type d'objet créé depuis un dossier de l'arbre.
fn kind_for_folder(coll: Coll) -> Option<CreateKind> {
    Some(match coll {
        Coll::Views => CreateKind::View,
        Coll::MatViews => CreateKind::MatView,
        Coll::Functions => CreateKind::Function,
        Coll::Sequences => CreateKind::Sequence,
        Coll::Indexes => CreateKind::Index,
        Coll::Constraints => CreateKind::Constraint,
        Coll::Triggers => CreateKind::Trigger,
        Coll::Types => CreateKind::Type,
        Coll::Domains => CreateKind::Domain,
        Coll::Extensions => CreateKind::Extension,
        Coll::Rules => CreateKind::Rule,
        Coll::Policies => CreateKind::Policy,
        _ => return None,
    })
}

impl App {
    /// `n` sur un dossier d'objets : ouvre le formulaire de création. Faux si le nœud n'est pas concerné.
    pub(super) fn open_create_object_form(&mut self) -> bool {
        let Some(node) = self.nodes.get(self.selected).cloned() else { return false };
        let NodeKind::Folder(coll) = node.kind else { return false };
        let Some(kind) = kind_for_folder(coll) else { return false };
        if kind.needs_table() && node.table.is_none() {
            return false;
        }
        if kind.needs_schema() && node.schema.is_none() {
            return false;
        }
        if kind == CreateKind::Constraint {
            let parent = parent_node_index(&self.nodes, self.selected).map(|p| self.nodes[p].kind);
            if parent != Some(NodeKind::Table) {
                self.status = "n : les contraintes se créent sur une table.".into();
                return true;
            }
        }
        let server = node.server;
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return true;
        }
        if !self.guard_write(server, WriteAction::CreateObject) {
            return true;
        }
        let db = node.db.clone().unwrap_or_else(|| self.servers[server].dbname.clone());
        let mut ctx = CreateCtx {
            server,
            db: db.clone(),
            schema: node.schema.clone(),
            table: node.table.clone(),
            parent_key: node.key(),
            version: 0,
        };
        self.spawn(server, &db, format!("{}…", kind.title()), move |conn, _| async move {
            ctx.version = conn.version_num;
            let lk = create_objects::load_lookups(&conn, kind, &ctx).await?;
            Ok(Outcome::CreateObjectReady(Box::new((kind, ctx, lk))))
        });
        true
    }

    /// Exécute la demande renvoyée par le formulaire de création.
    pub(super) fn run_create_object(&mut self, req: create_objects::CreateExec) {
        let plan = req.refresh;
        let stmts = req.stmts;
        let transactional = req.transactional;
        self.spawn(req.server, &req.db, req.label, move |conn, _| async move {
            create_objects::execute(&conn, &stmts, transactional).await?;
            Ok(Outcome::FormExecuted(plan))
        });
    }
}
