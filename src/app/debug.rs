//! Ouverture du débogueur PL/pgSQL depuis l'arbre.

use super::{App, NodeKind};

impl App {
    /// `B` sur une fonction ou procédure : ouvre le débogueur PL/pgSQL.
    pub(super) fn open_debugger(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else { return };
        let (NodeKind::Function, Some(oid), Some(db)) = (node.kind, node.oid, node.db.clone()) else {
            self.status = "Débogueur : sélectionner une fonction ou une procédure PL/pgSQL.".into();
            return;
        };
        let server = match self.server_with_session_password(node.server) {
            Ok(s) => s,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let title = format!("{}.{}", node.schema.clone().unwrap_or_default(), node.label);
        self.debugger = Some(crate::debug_panel::DebugPanel::open(self.rt.handle(), server, db, oid, title));
    }
}
