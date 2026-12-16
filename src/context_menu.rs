//! Menu contextuel (clic droit, ou Maj+F10 / touche Menu au clavier).
//!
//! Chaque entrée rejoue une touche d'origine : le menu n'ajoute aucune action, il montre
//! celles qui existent déjà pour l'objet, avec leur raccourci.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::app::NodeKind;

/// Zone qui recevra la touche choisie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuTarget {
    Tree,
    Results,
    Erd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub label: &'static str,
    pub key: KeyEvent,
}

impl MenuItem {
    fn new(label: &'static str, code: KeyCode) -> Self {
        Self { label, key: KeyEvent::new(code, KeyModifiers::NONE) }
    }

    fn ctrl(label: &'static str, c: char) -> Self {
        Self { label, key: KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL) }
    }

    /// Raccourci affiché à droite (`F4`, `Ctrl+D`…).
    pub fn hint(&self) -> String {
        crate::keymap::KeySpec::from_event(&self.key).display()
    }
}

/// Ce que l'utilisateur a fait dans le menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuOutcome {
    /// Touche traitée par le menu (déplacement).
    Consumed,
    /// Menu fermé sans choix.
    Closed,
    /// Menu fermé : rejouer cette touche dans la zone cible.
    Run(MenuTarget, KeyEvent),
    /// Menu fermé : la touche n'est pas pour le menu, la traiter normalement.
    PassThrough(KeyEvent),
}

#[derive(Debug, Clone)]
pub struct ContextMenu {
    pub title: String,
    pub items: Vec<MenuItem>,
    pub selected: usize,
    pub target: MenuTarget,
    /// Coin où le menu a été demandé (position du clic).
    pub at: (u16, u16),
    /// Zone des entrées au dernier affichage (une ligne par entrée).
    pub rows: Rect,
}

impl ContextMenu {
    pub fn new(title: String, items: Vec<MenuItem>, target: MenuTarget, at: (u16, u16)) -> Self {
        Self { title, items, selected: 0, target, at, rows: Rect::default() }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> MenuOutcome {
        let n = self.items.len();
        match key.code {
            KeyCode::Esc => MenuOutcome::Closed,
            KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => {
                self.selected = (self.selected + n - 1) % n.max(1);
                MenuOutcome::Consumed
            }
            KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => {
                self.selected = (self.selected + 1) % n.max(1);
                MenuOutcome::Consumed
            }
            KeyCode::Home => {
                self.selected = 0;
                MenuOutcome::Consumed
            }
            KeyCode::End => {
                self.selected = n.saturating_sub(1);
                MenuOutcome::Consumed
            }
            KeyCode::Enter => match self.items.get(self.selected) {
                Some(it) => MenuOutcome::Run(self.target, it.key),
                None => MenuOutcome::Closed,
            },
            _ => MenuOutcome::PassThrough(key),
        }
    }

    /// Entrée sous le point (x, y), si le clic tombe sur une ligne du menu.
    pub fn item_at(&self, x: u16, y: u16) -> Option<usize> {
        let r = self.rows;
        let inside = x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        inside.then(|| (y - r.y) as usize).filter(|&i| i < self.items.len())
    }

    /// Vrai si (x, y) tombe dans le cadre du menu (bordure comprise).
    pub fn contains(&self, x: u16, y: u16) -> bool {
        let r = self.rows;
        x + 1 >= r.x && x <= r.x + r.width && y + 1 >= r.y && y <= r.y + r.height
    }

    pub fn draw(&mut self, f: &mut Frame, screen: Rect) {
        let hints: Vec<String> = self.items.iter().map(MenuItem::hint).collect();
        let lw = self.items.iter().map(|i| i.label.chars().count()).max().unwrap_or(0);
        let hw = hints.iter().map(|h| h.chars().count()).max().unwrap_or(0);
        let title_w = self.title.chars().count() + 2;
        let w = ((lw + hw + 5).max(title_w) as u16 + 2).min(screen.width);
        let h = (self.items.len() as u16 + 2).min(screen.height);
        // Sous le clic et à sa droite, ramené dans l'écran.
        let x = self.at.0.min(screen.x + screen.width.saturating_sub(w));
        let y = (self.at.1 + 1).min(screen.y + screen.height.saturating_sub(h));
        let area = Rect::new(x, y, w, h);
        crate::mouse::popup(f, area);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::Cyan))
            .title(Span::styled(
                format!(" {} ", self.title),
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(area);
        f.render_widget(block, area);
        self.rows = inner;
        let lines: Vec<Line> = self
            .items
            .iter()
            .zip(&hints)
            .enumerate()
            .take(inner.height as usize)
            .map(|(i, (it, hint))| {
                let gap = (inner.width as usize)
                    .saturating_sub(it.label.chars().count() + hint.chars().count() + 2);
                let style = if i == self.selected {
                    Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                Line::from(vec![
                    Span::styled(format!(" {}{}", it.label, " ".repeat(gap)), style),
                    Span::styled(
                        format!("{hint} "),
                        if i == self.selected {
                            style
                        } else {
                            Style::default().fg(Color::DarkGray)
                        },
                    ),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), inner);
        crate::mouse::list(inner, 0, self.selected, self.items.len());
    }
}

use MenuItem as I;

/// Actions de l'arbre pour un type de nœud (les touches de l'aide F1, groupe « Arbre »).
pub fn tree_items(kind: NodeKind) -> Vec<MenuItem> {
    use KeyCode::{Char, Delete, Enter, F};
    use NodeKind as K;
    let mut v = Vec::new();
    let open = I::new("Ouvrir / déplier", Enter);
    let preview = I::new("Aperçu des données", Enter);
    let props = I::new("Propriétés", F(4));
    let ddl = I::new("Script SQL (DDL)", Char('s'));
    let info = I::new("Informations", Char('p'));
    let stats = I::new("Statistiques", Char('S'));
    let deps = I::new("Dépendances", Char('D'));
    let acl = I::new("Droits (lecture)", Char('g'));
    let grant = I::new("GRANT / REVOKE…", Char('G'));
    let create = I::new("Créer…", Char('n'));
    let rename = I::new("Renommer…", F(2));
    let backup = I::new("Sauvegarde…", Char('b'));
    let maint = I::new("Maintenance…", Char('M'));
    let drop = I::new("Supprimer…", Delete);
    let refresh = I::new("Rafraîchir", F(5));
    match kind {
        K::ServerGroup => v.extend([open, I::new("Ajouter un serveur…", Char('A'))]),
        K::Server => v.extend([
            open,
            I::new("Modifier le serveur…", Char('E')),
            I::new("Déconnecter", Char('X')),
            info,
            stats,
            I::new("pgAgent (tâches)", Char('J')),
            backup,
            I::new("Ajouter un serveur…", Char('A')),
            I::new("Retirer de la config…", Delete),
            refresh,
        ]),
        K::Database => v.extend([
            open,
            create,
            props,
            ddl,
            info,
            stats,
            acl,
            grant,
            backup,
            I::new("Restauration…", Char('R')),
            maint,
            I::new("Console psql", Char('P')),
            I::new("Rechercher des objets…", Char('/')),
            drop,
            refresh,
        ]),
        K::Schema => v.extend([
            open,
            create,
            props,
            rename,
            ddl,
            info,
            stats,
            deps,
            I::new("Diagramme ERD", Char('r')),
            I::ctrl("Schema Diff…", 'd'),
            acl,
            grant,
            backup,
            maint,
            drop,
            refresh,
        ]),
        K::Folder(_) => v.extend([open, create, stats, refresh]),
        K::Table => v.extend([
            preview,
            I::new("Ajouter une colonne…", Char('n')),
            props,
            rename,
            ddl,
            info,
            I::new("Colonnes en détail", Char('c')),
            stats,
            deps,
            I::new("Diagramme ERD", Char('r')),
            acl,
            grant,
            backup,
            I::new("Importer un CSV…", Char('I')),
            maint,
            drop,
            refresh,
        ]),
        K::ForeignTable => v.extend([preview, props, ddl, info, deps, drop]),
        K::View => v.extend([
            preview,
            props,
            ddl,
            info,
            I::new("Colonnes en détail", Char('c')),
            deps,
            acl,
            grant,
            drop,
        ]),
        K::MatView => v.extend([preview, props, ddl, info, stats, deps, maint, drop]),
        K::Sequence => v.extend([preview, props, ddl, info, deps, acl, grant, drop]),
        K::Function => {
            v.extend([props, ddl, info, deps, acl, grant, I::new("Déboguer…", Char('B')), drop])
        }
        K::Column => v.extend([props, rename, info, deps, drop]),
        K::Index => v.extend([props, ddl, info, stats, maint, drop]),
        K::LoginRole | K::GroupRole => v.extend([props, ddl, info, drop]),
        _ => v.extend([props, ddl, info, deps, drop]),
    }
    v
}

/// Actions de la grille du tableau de bord (onglet Activité).
pub fn dashboard_items() -> Vec<MenuItem> {
    vec![
        I::new("Détail de la session", KeyCode::Enter),
        I::new("Annuler la requête…", KeyCode::Char('K')),
        I::new("Terminer la session…", KeyCode::Char('X')),
    ]
}

/// Actions du diagramme ERD (table surlignée).
pub fn erd_items() -> Vec<MenuItem> {
    use KeyCode::Char;
    vec![
        I::new("Aller à la table dans l'arbre", KeyCode::Enter),
        I::new("Ajouter une colonne…", Char('c')),
        I::new("Ajouter une relation…", Char('f')),
        I::new("Supprimer…", Char('x')),
        I::new("Marquer / démarquer", Char(' ')),
        I::new("Nouvelle table…", Char('a')),
        I::new("Annuler la dernière modif.", Char('u')),
        I::new("SQL des modifications", Char('g')),
        I::new("SQL complet", Char('s')),
        I::new("Export Mermaid", Char('m')),
        I::new("Export DOT", Char('t')),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_et_choix() {
        let mut m = ContextMenu::new("t".into(), dashboard_items(), MenuTarget::Results, (0, 0));
        assert_eq!(m.on_key(KeyEvent::from(KeyCode::Up)), MenuOutcome::Consumed);
        assert_eq!(m.selected, 2);
        assert_eq!(
            m.on_key(KeyEvent::from(KeyCode::Enter)),
            MenuOutcome::Run(MenuTarget::Results, KeyEvent::from(KeyCode::Char('X')))
        );
        let k = KeyEvent::from(KeyCode::Char('z'));
        assert_eq!(m.on_key(k), MenuOutcome::PassThrough(k));
        assert_eq!(m.on_key(KeyEvent::from(KeyCode::Esc)), MenuOutcome::Closed);
    }

    #[test]
    fn raccourcis_affiches() {
        let items = tree_items(NodeKind::Schema);
        let hints: Vec<String> = items.iter().map(MenuItem::hint).collect();
        assert!(hints.contains(&"F4".to_string()));
        assert!(hints.contains(&"Ctrl+D".to_string()));
        assert!(hints.contains(&"Suppr".to_string()));
        // Chaque type de nœud a au moins une action.
        for kind in [
            NodeKind::Server,
            NodeKind::Table,
            NodeKind::Rule,
            NodeKind::Folder(crate::app::Coll::Tables),
        ] {
            assert!(!tree_items(kind).is_empty());
        }
    }
}
