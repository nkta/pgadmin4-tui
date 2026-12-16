//! Menu contextuel : clic droit (arbre, tableau de bord, ERD) ou Maj+F10 / touche Menu.
//!
//! Chaque entrée rejoue la touche d'origine de l'action : le menu ne fait rien d'autre que
//! ce que fait déjà le clavier.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::context_menu::{self, ContextMenu, MenuOutcome, MenuTarget};
use crate::mouse::contains;

/// Maj+F10 ou la touche Menu ouvrent le menu au clavier.
pub(super) fn is_menu_key(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Menu)
        || (key.code == KeyCode::F(10) && key.modifiers.contains(KeyModifiers::SHIFT))
}

impl App {
    /// Touches quand le menu est ouvert.
    pub(super) fn on_menu_key(&mut self, key: KeyEvent) {
        let Some(menu) = self.menu.as_mut() else { return };
        match menu.on_key(key) {
            MenuOutcome::Consumed => {}
            MenuOutcome::Closed => self.menu = None,
            MenuOutcome::Run(target, k) => self.run_menu(target, k),
            // Autre touche : le menu se ferme sans rien lancer.
            MenuOutcome::PassThrough(_) => self.menu = None,
        }
    }

    /// Ferme le menu puis lance l'action choisie, dans la zone qui l'a ouvert.
    fn run_menu(&mut self, target: MenuTarget, key: KeyEvent) {
        self.menu = None;
        match target {
            MenuTarget::Tree => self.focus = Focus::Tree,
            MenuTarget::Results => self.focus = Focus::Results,
            MenuTarget::Erd => {}
        }
        self.on_key(key);
    }

    /// Ouvre le menu au clavier, à la place de l'élément courant. Vrai si un menu s'ouvre.
    pub(super) fn open_menu_by_key(&mut self) -> bool {
        if self.erd.open {
            if self.overlay_open_besides_erd() {
                return false;
            }
            let at = self.erd_selected_corner();
            return self.open_erd_menu(at);
        }
        if self.overlay_open() {
            return false;
        }
        match self.focus {
            Focus::Tree => {
                let row = self.selected.saturating_sub(self.hit.tree_offset) as u16;
                let depth = self.nodes.get(self.selected).map_or(0, |n| n.depth) as u16;
                let at = (self.hit.tree.x + 2 * depth + 2, self.hit.tree.y + row);
                self.open_tree_menu(at)
            }
            Focus::Results if self.view == View::Dashboard => {
                let tab = self.tabs.active();
                let row = tab.result_state.selected().unwrap_or(0);
                let row = row.saturating_sub(self.hit.grid_offset) as u16;
                let at = (self.hit.grid.x + 2, self.hit.grid.y + row);
                self.open_dashboard_menu(at)
            }
            _ => false,
        }
    }

    /// Clic droit : sélectionne l'élément sous la souris puis ouvre son menu.
    pub(super) fn on_right_click(&mut self, x: u16, y: u16) {
        if self.menu.is_some() {
            self.menu = None;
            return;
        }
        if self.erd.open {
            if self.overlay_open_besides_erd() {
                return;
            }
            if let Some(pos) = self.erd.table_at(x, y) {
                self.erd.select_pos(pos);
                self.open_erd_menu((x, y));
            }
            return;
        }
        if self.overlay_open() {
            return;
        }
        self.complete.close();
        if contains(self.hit.tree, x, y) {
            let idx = self.hit.tree_offset + (y - self.hit.tree.y) as usize;
            if idx < self.nodes.len() {
                self.focus = Focus::Tree;
                self.selected = idx;
                self.open_tree_menu((x, y));
            }
        } else if self.view == View::Dashboard && contains(self.hit.grid, x, y) {
            let row = self.hit.grid_offset + (y - self.hit.grid.y) as usize;
            let tab = self.tabs.active_mut();
            if row < tab.grid_view.visible_len(&tab.result) {
                tab.result_state.select(Some(row));
                self.focus = Focus::Results;
                self.open_dashboard_menu((x, y));
            }
        }
    }

    /// Clic gauche quand le menu est ouvert : choisit une entrée, ou ferme le menu.
    pub(super) fn click_menu(&mut self, x: u16, y: u16) {
        let Some(menu) = self.menu.as_ref() else { return };
        match menu.item_at(x, y) {
            Some(i) => {
                let (target, key) = (menu.target, menu.items[i].key);
                self.run_menu(target, key);
            }
            None if menu.contains(x, y) => {}
            None => self.menu = None,
        }
    }

    fn open_tree_menu(&mut self, at: (u16, u16)) -> bool {
        let Some(node) = self.nodes.get(self.selected) else { return false };
        let items = context_menu::tree_items(node.kind);
        if items.is_empty() {
            return false;
        }
        self.menu = Some(ContextMenu::new(node.label.clone(), items, MenuTarget::Tree, at));
        true
    }

    fn open_dashboard_menu(&mut self, at: (u16, u16)) -> bool {
        if self.dashboard.tab != crate::dashboard::Tab::Activity {
            return false;
        }
        let title = "Session".to_string();
        let items = context_menu::dashboard_items();
        self.menu = Some(ContextMenu::new(title, items, MenuTarget::Results, at));
        true
    }

    fn open_erd_menu(&mut self, at: (u16, u16)) -> bool {
        let title = self
            .erd
            .selected_table_idx()
            .and_then(|i| self.erd.diagram.as_ref()?.tables.get(i))
            .map_or_else(|| "Diagramme".to_string(), |t| format!("{}.{}", t.schema, t.name));
        let items = context_menu::erd_items();
        self.menu = Some(ContextMenu::new(title, items, MenuTarget::Erd, at));
        true
    }

    /// Coin de la table sélectionnée de l'ERD, à l'écran (ou coin du canevas).
    fn erd_selected_corner(&self) -> (u16, u16) {
        let a = self.erd.canvas_area;
        let pos = self.erd.selected_table_idx().and_then(|i| {
            let b = self.erd.layout.as_ref()?.box_for(i)?;
            let x = b.x.checked_sub(self.erd.scroll_x)?;
            let y = b.y.checked_sub(self.erd.scroll_y)?;
            ((x as u16) < a.width && (y as u16) < a.height)
                .then(|| (a.x + x as u16 + 2, a.y + y as u16))
        });
        pos.unwrap_or((a.x + 2, a.y))
    }
}
