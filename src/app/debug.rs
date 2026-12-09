//! Ouverture du débogueur PL/pgSQL depuis l'arbre.

use super::{App, NodeKind};

impl App {
    /// `B` sur une fonction ou procédure : ouvre le débogueur PL/pgSQL.
    pub(super) fn open_debugger(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else { return };
        let (NodeKind::Function, Some(oid), Some(db)) = (node.kind, node.oid, node.db.clone())
        else {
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
        self.debugger =
            Some(crate::debug_panel::DebugPanel::open(self.rt.handle(), server, db, oid, title));
    }

    /// `J` : écran pgAgent du serveur sélectionné (base de maintenance).
    pub(super) fn open_pgagent(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else { return };
        if node.kind == NodeKind::ServerGroup {
            self.status = "pgAgent : sélectionner un serveur.".into();
            return;
        }
        let server = match self.server_with_session_password(node.server) {
            Ok(s) => s,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let default_db = node.db.clone().unwrap_or_else(|| server.dbname.clone());
        self.pgagent =
            Some(crate::pgagent_panel::PgAgentPanel::open(self.rt.handle(), server, default_db));
    }
}
