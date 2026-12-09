//! Arbre du navigateur : expansion, repli, rafraîchissement, recherche d'objets.

use super::*;

impl App {
    // ---------- Arbre ----------

    pub(super) fn expand(&mut self) {
        self.expand_at(self.selected);
    }

    pub(super) fn expand_at(&mut self, idx: usize) {
        let Some(node) = self.nodes.get(idx).cloned() else {
            return;
        };
        if node.expanded || node.kind.is_leaf() {
            return;
        }
        let parent = node.key();

        if node.kind == NodeKind::ServerGroup {
            let members = node::group_members(&self.servers, &node.label, node.depth + 1);
            self.insert_nodes(parent, |_| members);
            return;
        }

        // Dossiers fixes : rien à demander au serveur.
        let folders = node.kind.folders();
        if !folders.is_empty() {
            let is_part = self.tree_meta.is_partitioned(&node);
            self.insert_nodes(parent, |p| {
                let mut children: Vec<Node> = folders
                    .iter()
                    .map(|c| p.child(NodeKind::Folder(*c), c.title().into(), None))
                    .collect();
                if is_part {
                    children.push(p.child(
                        NodeKind::Folder(Coll::Partitions),
                        Coll::Partitions.title().into(),
                        None,
                    ));
                }
                children
            });
            return;
        }

        if node.kind == NodeKind::Folder(Coll::Roles) {
            let db = self.servers[node.server].dbname.clone();
            self.spawn(node.server, &db, "Chargement des rôles", move |conn, tpl| async move {
                let items = roles::fetch_roles(&conn, &tpl, false).await?;
                Ok(Outcome::Roles { parent, items })
            });
            return;
        }

        if node.kind == NodeKind::Folder(Coll::Tables) {
            let db = node.db.clone().unwrap_or_default();
            let schema = node.schema.clone().unwrap_or_default();
            self.spawn(node.server, &db, "Chargement de Tables", move |conn, tpl| async move {
                let items = objects::fetch_tables(&conn, &tpl, &schema).await?;
                Ok(Outcome::Tables { parent, items })
            });
            return;
        }

        if node.kind == NodeKind::Folder(Coll::Partitions) {
            let db = node.db.clone().unwrap_or_default();
            let schema = node.schema.clone().unwrap_or_default();
            let table = node.table.clone().unwrap_or_default();
            let label = format!("Chargement de {table} › Partitions");
            self.spawn(node.server, &db, label, move |conn, tpl| async move {
                let items = objects::fetch_partitions(&conn, &tpl, &schema, &table).await?;
                Ok(Outcome::Partitions { parent, items })
            });
            return;
        }

        let (db, file, kind) = match node.kind {
            NodeKind::Server => {
                (self.servers[node.server].dbname.clone(), "databases.sql", NodeKind::Database)
            }
            NodeKind::Database => (node.label.clone(), "schemas.sql", NodeKind::Schema),
            NodeKind::Folder(Coll::Tablespaces) => {
                (self.servers[node.server].dbname.clone(), "tablespaces.sql", NodeKind::Tablespace)
            }
            NodeKind::Folder(c) => {
                let (file, kind) = c.source();
                (node.db.clone().unwrap_or_default(), file, kind)
            }
            _ => return,
        };
        let schema = node.schema.clone();
        let table = node.table.clone();
        let label = match (&node.table, node.kind) {
            (Some(t), NodeKind::Folder(_)) => format!("Chargement de {t} › {}", node.label),
            _ => format!("Chargement de {}", node.label),
        };
        self.spawn(node.server, &db, label, move |conn, tpl| async move {
            let ctx = minijinja::context! { schema, table };
            let sql = tpl.render("nodes", file, conn.version_num, ctx)?;
            let items = conn.list(&sql).await?;
            Ok(Outcome::Children { parent, kind, items })
        });
    }

    pub(super) fn insert_children(
        &mut self,
        parent: NodeKey,
        kind: NodeKind,
        items: Vec<(String, Option<u32>)>,
    ) {
        let parent_kind = parent.0;
        let pg10_plus = parent
            .2
            .as_deref()
            .and_then(|db| self.conns.get(&(parent.1, db.to_string())))
            .map(|c| c.version_num >= 100_000)
            .unwrap_or(true);
        self.insert_nodes(parent, |p| {
            let mut nodes: Vec<Node> =
                items.into_iter().map(|(l, o)| p.child(kind, l, o)).collect();
            if parent_kind == NodeKind::Server {
                nodes.push(p.child(
                    NodeKind::Folder(Coll::Roles),
                    Coll::Roles.title().into(),
                    None,
                ));
                nodes.push(p.child(
                    NodeKind::Folder(Coll::Tablespaces),
                    Coll::Tablespaces.title().into(),
                    None,
                ));
            } else if parent_kind == NodeKind::Database {
                for c in [Coll::Extensions, Coll::EventTriggers, Coll::ForeignDataWrappers] {
                    nodes.push(p.child(NodeKind::Folder(c), c.title().into(), None));
                }
                if pg10_plus {
                    for c in [Coll::Publications, Coll::Subscriptions] {
                        nodes.push(p.child(NodeKind::Folder(c), c.title().into(), None));
                    }
                }
            }
            nodes
        });
    }

    /// Insère sous `parent` les enfants construits par `make`, et le marque déplié.
    pub(super) fn insert_nodes(&mut self, parent: NodeKey, make: impl FnOnce(&Node) -> Vec<Node>) {
        let Some(idx) = self.nodes.iter().position(|n| n.key() == parent) else {
            return; // le nœud a disparu entre-temps (parent replié)
        };
        if self.nodes[idx].expanded {
            return;
        }
        let p = self.nodes[idx].clone();
        let children = make(&p);
        let count = children.len();
        self.nodes[idx].expanded = true;
        self.nodes.splice(idx + 1..idx + 1, children);
        if self.selected > idx {
            self.selected += count;
        }
        self.status = format!("{} : {count} élément(s)", p.label);
    }

    pub(super) fn collapse_or_parent(&mut self) {
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        if node.expanded {
            let depth = node.depth;
            let start = self.selected + 1;
            let end = self.nodes[start..]
                .iter()
                .position(|n| n.depth <= depth)
                .map_or(self.nodes.len(), |p| start + p);
            self.nodes.drain(start..end);
            self.nodes[self.selected].expanded = false;
        } else if let Some(p) =
            self.nodes[..self.selected].iter().rposition(|n| n.depth < node.depth)
        {
            self.selected = p;
        }
    }

    /// Relation sélectionnée (table, vue, vue matérialisée, séquence, table étrangère) : (serveur, base, schéma, nom).
    pub(super) fn selected_table(&self) -> Option<(usize, String, String, String)> {
        let n = self.nodes.get(self.selected)?;
        if !n.kind.is_relation() {
            return None;
        }
        let name = n.table.clone().unwrap_or_else(|| n.label.clone());
        Some((n.server, n.db.clone()?, n.schema.clone()?, name))
    }

    pub(super) fn ensure_active_catalog(&mut self) {
        if let Some(key) = self.current().cloned()
            && let Some(db) = self.conns.get(&key).cloned()
        {
            self.complete.load_catalog(key, db, &self.rt, &self.templates, false);
        }
    }

    pub(super) fn refresh_tree_and_catalog(&mut self) {
        let mut refreshed_catalog = false;
        if let Some(node) = self.nodes.get(self.selected) {
            let srv = node.server;
            if let Some(db) = &node.db {
                let key = (srv, db.clone());
                if let Some(conn) = self.conns.get(&key).cloned() {
                    self.complete.load_catalog(key, conn, &self.rt, &self.templates, true);
                    refreshed_catalog = true;
                }
            } else {
                let keys: Vec<(ConnKey, Arc<Db>)> = self
                    .conns
                    .iter()
                    .filter(|((s, _), _)| *s == srv)
                    .map(|(k, c)| (k.clone(), c.clone()))
                    .collect();
                for (key, conn) in keys {
                    self.complete.load_catalog(key, conn, &self.rt, &self.templates, true);
                    refreshed_catalog = true;
                }
            }
        }
        if !refreshed_catalog
            && let Some(key) = self.current().cloned()
            && let Some(conn) = self.conns.get(&key).cloned()
        {
            self.complete.load_catalog(key, conn, &self.rt, &self.templates, true);
            refreshed_catalog = true;
        }

        let refreshed_node = if self.busy.is_none()
            && self.nodes.get(self.selected).is_some_and(|n| n.expanded && !n.kind.is_leaf())
        {
            let idx = self.selected;
            self.collapse_at(idx);
            self.expand_at(idx);
            true
        } else {
            false
        };

        if refreshed_node && refreshed_catalog {
            self.status = "Actualisation de l'arbre et du catalogue d'autocomplétion…".into();
        } else if refreshed_catalog {
            self.status = "Catalogue d'autocomplétion rafraîchi.".into();
        } else if !refreshed_node {
            self.status = "Aucune base connectée à rafraîchir.".into();
        }
    }

    /// Déconnecte proprement le serveur sélectionné dans l'arbre (connexions PG + tunnel SSH).
    pub(super) fn disconnect_selected_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let srv = node.server;
        let has_open_tx = self
            .tabs
            .tabs()
            .iter()
            .any(|t| t.tx.has_open_tx() && t.target.as_ref().is_some_and(|(s, _)| *s == srv));
        if has_open_tx {
            self.status =
                "Transaction ouverte sur ce serveur : valide (COMMIT) ou annule (ROLLBACK) d'abord."
                    .into();
            return;
        }
        let had_tunnel = self.tunnels.local_port(srv).is_some();
        self.conns.retain(|(s, _), _| *s != srv);
        let affected = self.transactions.invalidate_server(srv);
        self.tabs.reset_tx_for_tabs(&affected);
        self.complete.invalidate_server(srv);
        self.tunnels.close_server(&self.rt, srv);
        if let Some(pos) =
            self.nodes.iter().position(|n| n.kind == NodeKind::Server && n.server == srv)
        {
            self.collapse_at(pos);
            self.selected = pos;
        }
        if self.view == View::Dashboard && self.current().is_some_and(|(s, _)| *s == srv) {
            self.dashboard.reset();
            self.view = View::Query;
            self.sessions.close();
        }
        let name = self.server_name(srv).to_string();
        self.status = if had_tunnel {
            format!("Serveur « {name} » déconnecté (tunnel SSH fermé).")
        } else {
            format!("Serveur « {name} » déconnecté.")
        };
    }

    // ---------- Recherche dans l'arbre ----------

    pub(super) fn open_search(&mut self) {
        let Some(node) = self.nodes.get(self.selected) else {
            self.status = "Sélectionne d'abord une base dans l'arbre.".into();
            return;
        };
        let Some(db) = node.db.clone() else {
            self.status = "Sélectionne d'abord une base dans l'arbre.".into();
            return;
        };
        let server = node.server;
        let server_name = self.server_name(server).to_string();
        self.search.open(server, server_name, db);
    }

    pub(super) fn on_search_key(&mut self, key: KeyEvent) {
        match self.search.on_key(key) {
            SearchAction::None => {
                if self.busy.is_none() {
                    self.tick_search();
                }
            }
            SearchAction::Close => {
                if self.busy.is_some() {
                    self.cancel();
                }
            }
            SearchAction::Select { server, db, item, status } => {
                self.search.start_reveal(server, &db, &item, status);
                self.advance_search_reveal();
            }
        }
    }

    pub(super) fn tick_search(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let Some(q) = self.search.take_pending_query(Instant::now()) else {
            return;
        };
        let query_text = q.query.clone();
        let generation = q.generation;
        self.spawn(
            q.server,
            &q.db,
            format!("Recherche « {} »", q.query),
            move |conn, tpl| async move {
                let (results, truncated) = search::fetch_objects(&conn, &tpl, &query_text).await?;
                Ok(Outcome::SearchResults { generation, query: query_text, results, truncated })
            },
        );
    }

    pub(super) fn step_search_match(&mut self, delta: isize) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match self.search.step_match(delta) {
            Ok((server, db, item, status)) => {
                self.search.start_reveal(server, &db, &item, status);
                self.advance_search_reveal();
            }
            Err(msg) => self.status = msg,
        }
    }

    pub(super) fn advance_search_reveal(&mut self) {
        for _ in 0..16 {
            if self.busy.is_some() {
                return;
            }
            match self.search.next_reveal_action(&self.nodes) {
                None => return,
                Some(RevealAction::Select(idx)) => {
                    self.selected = idx;
                    self.focus = Focus::Tree;
                    if let Some(msg) = self.search.finish_reveal() {
                        self.status = msg;
                    }
                    return;
                }
                Some(RevealAction::Expand(idx)) => {
                    self.expand_at(idx);
                    if self.busy.is_some() {
                        return;
                    }
                    if !self.nodes.get(idx).is_some_and(|n| n.expanded) {
                        self.search.cancel_reveal();
                        self.status = "Impossible de déplier le nœud dans l'arbre.".into();
                        return;
                    }
                }
                Some(RevealAction::NotFound) if self.expand_collapsed_groups() => {}
                Some(RevealAction::NotFound) => {
                    self.search.cancel_reveal();
                    self.status = "Objet introuvable dans l'arbre.".into();
                    return;
                }
            }
        }
        self.search.cancel_reveal();
    }

    /// Déplie les groupes de serveurs repliés (pour révéler un objet). Vrai si l'un l'a été.
    pub(super) fn expand_collapsed_groups(&mut self) -> bool {
        let mut any = false;
        while let Some(idx) =
            self.nodes.iter().position(|n| n.kind == NodeKind::ServerGroup && !n.expanded)
        {
            self.expand_at(idx);
            any = true;
        }
        any
    }

    /// Reconstruit les racines de l'arbre après un changement de la liste des serveurs.
    /// `remap` donne le nouvel indice d'un ancien serveur (`None` : supprimé). Les sous-arbres
    /// dépliés des serveurs et l'état replié des groupes sont conservés.
    pub(super) fn rebuild_roots(&mut self, remap: impl Fn(usize) -> Option<usize>) {
        let selected_key = self.nodes.get(self.selected).map(|n| {
            let mut k = n.key();
            k.1 = remap(k.1).unwrap_or(usize::MAX);
            k
        });
        let collapsed: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::ServerGroup && !n.expanded)
            .map(|n| n.label.clone())
            .collect();
        // Sous-arbres des serveurs (nœud serveur + descendants), par nouvel indice.
        let mut subtrees: HashMap<usize, Vec<Node>> = HashMap::new();
        let old = std::mem::take(&mut self.nodes);
        let mut i = 0;
        while i < old.len() {
            let n = &old[i];
            if n.kind != NodeKind::Server {
                i += 1;
                continue;
            }
            let end = old[i + 1..]
                .iter()
                .position(|m| m.depth <= n.depth)
                .map_or(old.len(), |p| i + 1 + p);
            if let Some(new_idx) = remap(n.server) {
                let base = n.depth;
                let nodes = old[i..end]
                    .iter()
                    .map(|m| Node { server: new_idx, depth: m.depth - base, ..m.clone() })
                    .collect();
                subtrees.insert(new_idx, nodes);
            }
            i = end;
        }
        let mut nodes = Vec::new();
        for root in node::root_nodes(&self.servers, &collapsed) {
            if root.kind == NodeKind::Server
                && let Some(sub) = subtrees.remove(&root.server)
            {
                let depth = root.depth;
                nodes.extend(sub.into_iter().map(|m| Node {
                    depth: m.depth + depth,
                    label: if m.kind == NodeKind::Server {
                        root.label.clone()
                    } else {
                        m.label.clone()
                    },
                    ..m
                }));
            } else {
                nodes.push(root);
            }
        }
        self.nodes = nodes;
        self.selected = selected_key
            .and_then(|k| self.nodes.iter().position(|n| n.key() == k))
            .unwrap_or(0)
            .min(self.nodes.len().saturating_sub(1));
    }

    pub(super) fn collapse_at(&mut self, idx: usize) {
        let Some(node) = self.nodes.get(idx) else {
            return;
        };
        if !node.expanded {
            return;
        }
        let depth = node.depth;
        let start = idx + 1;
        let end = self.nodes[start..]
            .iter()
            .position(|n| n.depth <= depth)
            .map_or(self.nodes.len(), |p| start + p);
        let removed = end - start;
        self.nodes.drain(start..end);
        self.nodes[idx].expanded = false;
        if self.selected >= start && self.selected < end {
            self.selected = idx;
        } else if self.selected >= end {
            self.selected -= removed;
        }
    }
}
