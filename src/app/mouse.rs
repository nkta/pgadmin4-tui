//! Souris (lots 21-22) : clics et molette traduits en actions existantes.
//!
//! - clic : focus du panneau visé ; sélection d'un nœud, d'un onglet, d'une cellule ;
//!   curseur placé dans l'éditeur ;
//! - clic sur la flèche ▸/▾ d'un nœud : déplier ou replier ;
//! - double-clic : arbre comme `Entrée` (déplier ou aperçu) ; grille comme `v` (voir la valeur),
//!   ou `Entrée` dans une liste de dépendances ou un schema diff ;
//! - molette : défile l'arbre, l'éditeur, la grille, ou la fenêtre d'aide/liste ouverte.
//!
//! - glisser le bord droit de l'arbre ou le bord bas de l'éditeur : redimensionne.
//!
//! Fenêtres (lot 22) :
//! - clic sur un champ noté au dessin : `Tab` jusqu'à lui, puis sa touche (case, choix) ;
//! - clic sur un élément de liste : `↑`/`↓` jusqu'à lui ; double-clic : `Entrée` ;
//! - clic hors d'une fenêtre légère (aide, listes, visionneuse) : `Échap`.
//!   Les formulaires restent ouverts, pour ne pas perdre une saisie.

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui_textarea::CursorMove;

use super::*;
use crate::mouse::{Split, WHEEL_STEP, contains};

impl App {
    pub fn on_mouse(&mut self, ev: MouseEvent) {
        if !self.mouse {
            return;
        }
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) if self.menu.is_some() => {
                self.click_menu(ev.column, ev.row)
            }
            MouseEventKind::Down(MouseButton::Left) => self.on_click(ev.column, ev.row),
            MouseEventKind::Down(MouseButton::Right) => self.on_right_click(ev.column, ev.row),
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(split) = self.hit.drag {
                    let (main, right) = (self.hit.main, self.hit.right);
                    self.layout.drag(split, main, right, ev.column, ev.row);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => self.hit.drag = None,
            MouseEventKind::ScrollUp => self.on_wheel(ev.column, ev.row, false),
            MouseEventKind::ScrollDown => self.on_wheel(ev.column, ev.row, true),
            _ => {}
        }
    }

    /// Une fenêtre (modale ou panneau plein écran) est ouverte par-dessus l'écran principal.
    pub(super) fn overlay_open(&self) -> bool {
        self.erd.open || self.menu.is_some() || self.overlay_open_besides_erd()
    }

    /// Une fenêtre autre que l'ERD (et que le menu contextuel) est ouverte.
    pub(super) fn overlay_open_besides_erd(&self) -> bool {
        let tab = self.tabs.active();
        self.help.open
            || self.prefs.is_open()
            || self.pgagent.is_some()
            || self.debugger.is_some()
            || self.paste.is_some()
            || self.macros.is_open()
            || self.files.is_open()
            || self.transactions.is_open()
            || self.ssh_host_key.is_open()
            || self.auth.is_open()
            || self.forms.is_open()
            || self.alter_is_open()
            || self.servers_panel.is_open()
            || self.grant.is_open()
            || self.import.is_open()
            || self.maintenance.is_open()
            || self.schema_diff.is_open()
            || self.backup.is_open()
            || self.tabs.is_confirming_close()
            || self.favorites.open
            || self.history.open
            || self.search.open
            || tab.edit.is_modal()
            || self.explain.open
            || self.erd.editor.form.is_some()
            || self.sessions.is_open()
            || self.export.is_modal()
            || tab.grid_view.is_modal()
            || self.pager_prompt.is_open()
            || self.viewer.is_open()
    }

    /// Fenêtres où la molette a un sens (listes et textes défilants) : ↑/↓.
    fn overlay_scrolls(&self) -> bool {
        self.help.open
            || self.viewer.is_open()
            || self.history.open
            || self.favorites.open
            || self.search.open
            || self.explain.open
            || self.sessions.is_open()
    }

    /// Fenêtres légères (lecture, listes) : un clic à l'extérieur les ferme (`Échap`).
    fn overlay_light(&self) -> bool {
        self.help.open
            || self.viewer.is_open()
            || self.history.open
            || self.favorites.open
            || self.search.open
            || self.explain.open
            || self.sessions.is_open()
            || self.macros.is_open()
    }

    fn on_click(&mut self, x: u16, y: u16) {
        let double = self.hit.is_double_click(x, y);
        if self.erd.open && !self.overlay_open_besides_erd() {
            // Clic sur une table : sélection ; double-clic : la montrer dans l'arbre.
            if let Some(pos) = self.erd.table_at(x, y) {
                self.erd.select_pos(pos);
                if double {
                    self.press(KeyCode::Enter);
                }
            }
            return;
        }
        if self.overlay_open() {
            self.click_overlay(x, y, double);
            return;
        }
        self.complete.close();
        if contains(self.hit.vsplit, x, y) {
            self.hit.drag = Some(Split::Tree);
        } else if contains(self.hit.hsplit, x, y) {
            self.hit.drag = Some(Split::Editor);
        } else if contains(self.hit.tree, x, y) {
            self.click_tree(x, y, double);
        } else if contains(self.hit.tabbar, x, y) {
            if let Some(i) = self.hit.tab_at(x)
                && self.tabs.select_one_based(i + 1)
            {
                self.after_tab_switch();
            }
        } else if contains(self.hit.editor, x, y) {
            self.focus = Focus::Editor;
            if contains(self.hit.editor_text, x, y) {
                let (top_row, top_col) = self.hit.editor_scroll;
                let row = top_row + (y - self.hit.editor_text.y);
                let col = top_col + (x - self.hit.editor_text.x);
                let editor = &mut self.tabs.active_mut().editor;
                editor.cancel_selection();
                editor.move_cursor(CursorMove::Jump(row, col));
            }
        } else if contains(self.hit.results, x, y) {
            self.focus = Focus::Results;
            let tab = (y == self.hit.results.y)
                .then(|| self.hit.dash_tabs.iter().find(|(a, b, _)| (*a..*b).contains(&x)))
                .flatten()
                .map(|t| t.2);
            match tab {
                Some(i) => self.press(KeyCode::Char(char::from(b'1' + i as u8))),
                None => self.click_grid(x, y, double),
            }
        }
    }

    /// Clic dans une fenêtre ouverte : champ, élément de liste, ou fermeture si à l'extérieur.
    fn click_overlay(&mut self, x: u16, y: u16, double: bool) {
        let o = self.hit.overlay.clone();
        if !o.inside(x, y) {
            if self.overlay_light() && !o.popups.is_empty() {
                self.press(KeyCode::Esc);
            }
            return;
        }
        if let Some(z) = o.keys_at(x, y) {
            for &k in &z.keys {
                self.press(k);
            }
            if double {
                for &k in &z.double {
                    self.press(k);
                }
            }
        } else if let Some(z) = o.field_at(x, y) {
            for k in o.focus_keys(z.pos) {
                self.press(k);
            }
            if let Some(k) = z.act {
                for _ in 0..z.times {
                    self.press(k);
                }
            }
        } else if let (Some(i), Some(l)) = (o.list_row_at(x, y), o.list) {
            let key = if i > l.selected { KeyCode::Down } else { KeyCode::Up };
            for _ in 0..i.abs_diff(l.selected) {
                self.press(key);
            }
            if double {
                self.press(KeyCode::Enter);
            }
        }
    }

    fn click_tree(&mut self, x: u16, y: u16, double: bool) {
        self.focus = Focus::Tree;
        let idx = self.hit.tree_offset + (y - self.hit.tree.y) as usize;
        let Some(node) = self.nodes.get(idx) else { return };
        // Flèche ▸/▾ : deux colonnes après l'indentation.
        let arrow_x = self.hit.tree.x + 2 * node.depth as u16;
        let on_arrow = !node.kind.is_leaf() && (arrow_x..arrow_x + 2).contains(&x);
        let expanded = node.expanded;
        self.selected = idx;
        if on_arrow {
            if expanded {
                self.collapse_or_parent();
            } else {
                self.expand();
            }
        } else if double {
            self.press(KeyCode::Enter);
        }
    }

    fn click_grid(&mut self, x: u16, y: u16, double: bool) {
        if !contains(self.hit.grid, x, y) {
            return;
        }
        let row = self.hit.grid_offset + (y - self.hit.grid.y) as usize;
        let col = self.hit.grid_col_at(x);
        let tab = self.tabs.active_mut();
        if row >= tab.grid_view.visible_len(&tab.result) {
            return;
        }
        tab.result_state.select(Some(row));
        if let Some(c) = col {
            tab.edit.selected_col = c;
        }
        if double && col.is_some() {
            // Liste de dépendances ou schema diff : `Entrée` navigue ; sinon `v` ouvre la valeur.
            let tab = self.tabs.active();
            let navigable = tab.depends.is_some() || tab.schema_diff.is_some();
            let session = self.view == View::Dashboard
                && self.dashboard.tab == crate::dashboard::Tab::Activity;
            if (navigable && self.view == View::Query) || session {
                self.press(KeyCode::Enter);
            } else {
                self.press(KeyCode::Char('v'));
            }
        }
    }

    fn on_wheel(&mut self, x: u16, y: u16, down: bool) {
        let key = if down { KeyCode::Down } else { KeyCode::Up };
        if self.menu.is_some() {
            return;
        }
        if self.erd.open && !self.overlay_open_besides_erd() {
            let step = WHEEL_STEP as isize;
            self.erd.scroll_by(if down { step } else { -step });
            return;
        }
        if self.overlay_open() {
            if let Some(z) = self.hit.overlay.wheel_at(x, y).cloned() {
                for k in z.keys {
                    self.press(k);
                }
                for _ in 0..WHEEL_STEP {
                    self.press(key);
                }
                return;
            }
            if self.overlay_scrolls() || self.hit.overlay.list.is_some() {
                for _ in 0..WHEEL_STEP {
                    self.on_key(KeyEvent::new(key, KeyModifiers::NONE));
                }
            }
            return;
        }
        self.complete.close();
        if contains(self.hit.tree, x, y) {
            let last = self.nodes.len().saturating_sub(1);
            self.selected = if down {
                (self.selected + WHEEL_STEP).min(last)
            } else {
                self.selected.saturating_sub(WHEEL_STEP)
            };
        } else if contains(self.hit.editor, x, y) {
            let step = WHEEL_STEP as i16;
            self.tabs.active_mut().editor.scroll((if down { step } else { -step }, 0));
        } else if contains(self.hit.results, x, y) {
            let tab = self.tabs.active_mut();
            let n = tab.grid_view.visible_len(&tab.result);
            if n == 0 {
                return;
            }
            let sel = tab.result_state.selected().unwrap_or(0);
            let sel =
                if down { (sel + WHEEL_STEP).min(n - 1) } else { sel.saturating_sub(WHEEL_STEP) };
            tab.result_state.select(Some(sel));
        }
    }

    /// Envoie une touche au panneau qui a le focus (même chemin que le clavier).
    fn press(&mut self, code: KeyCode) {
        self.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }
}
