//! Souris (lot 21) : carte des zones cliquables, remplie à chaque dessin.
//!
//! Le dessin note où se trouvent l'arbre, les onglets, l'éditeur et la grille.
//! Un clic est ensuite traduit en l'action clavier équivalente (voir `app/mouse.rs`).

use std::time::{Duration, Instant};

use ratatui::layout::{Constraint, Flex, Layout, Rect};

/// Délai maximal entre deux clics pour former un double-clic.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Lignes déplacées par cran de molette.
pub const WHEEL_STEP: usize = 3;

/// Position des zones à l'écran lors du dernier dessin.
#[derive(Debug, Default)]
pub struct HitMap {
    /// Arbre : zone intérieure (une ligne par nœud) et premier nœud affiché.
    pub tree: Rect,
    pub tree_offset: usize,
    /// Barre d'onglets : (x début, x fin exclu, index de l'onglet).
    pub tabbar: Rect,
    pub tabs: Vec<(u16, u16, usize)>,
    /// Éditeur : cadre complet, zone du texte et défilement (ligne, colonne).
    pub editor: Rect,
    pub editor_text: Rect,
    pub editor_scroll: (u16, u16),
    /// Résultats : cadre complet, lignes de la grille (sans l'en-tête),
    /// première ligne affichée et colonnes (x début, x fin exclu, colonne du résultat).
    pub results: Rect,
    pub grid: Rect,
    pub grid_offset: usize,
    pub grid_cols: Vec<(u16, u16, usize)>,
    last_click: Option<(Instant, u16, u16)>,
}

impl HitMap {
    /// Vrai si ce clic suit de près un clic au même endroit (double-clic).
    pub fn is_double_click(&mut self, x: u16, y: u16) -> bool {
        self.is_double_click_at(Instant::now(), x, y)
    }

    fn is_double_click_at(&mut self, now: Instant, x: u16, y: u16) -> bool {
        let double = matches!(self.last_click,
            Some((t, lx, ly)) if lx == x && ly == y && now.duration_since(t) <= DOUBLE_CLICK);
        // Un troisième clic recommence un cycle : pas de « double » en chaîne.
        self.last_click = if double { None } else { Some((now, x, y)) };
        double
    }

    /// Onglet sous la colonne `x` de la barre d'onglets.
    pub fn tab_at(&self, x: u16) -> Option<usize> {
        self.tabs.iter().find(|(a, b, _)| (*a..*b).contains(&x)).map(|t| t.2)
    }

    /// Colonne du résultat sous la colonne d'écran `x`.
    pub fn grid_col_at(&self, x: u16) -> Option<usize> {
        self.grid_cols.iter().find(|(a, b, _)| (*a..*b).contains(&x)).map(|c| c.2)
    }
}

/// Vrai si le point (x, y) est dans `r`.
pub fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

/// Position des colonnes d'une `Table` (même calcul que ratatui : `Flex::Start`,
/// sans colonne de sélection).
pub fn table_columns(area: Rect, widths: &[Constraint], spacing: u16) -> Vec<(u16, u16)> {
    Layout::horizontal(widths.iter().copied())
        .flex(Flex::Start)
        .spacing(spacing)
        .split(Rect::new(area.x, area.y, area.width, 1))
        .iter()
        .map(|r| (r.x, r.x + r.width))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_clic_meme_case_et_delai_court() {
        let mut h = HitMap::default();
        let t0 = Instant::now();
        assert!(!h.is_double_click_at(t0, 5, 5));
        assert!(h.is_double_click_at(t0 + Duration::from_millis(200), 5, 5));
        // Troisième clic : nouveau cycle.
        assert!(!h.is_double_click_at(t0 + Duration::from_millis(300), 5, 5));
        // Autre case : pas de double-clic.
        assert!(!h.is_double_click_at(t0 + Duration::from_millis(350), 6, 5));
        // Trop lent.
        assert!(!h.is_double_click_at(t0 + Duration::from_millis(1000), 6, 5));
    }

    #[test]
    fn colonnes_de_table() {
        let area = Rect::new(10, 3, 40, 5);
        let cols = table_columns(area, &[Constraint::Length(4), Constraint::Length(6)], 2);
        assert_eq!(cols, vec![(10, 14), (16, 22)]);
        let cols = table_columns(area, &[Constraint::Length(4), Constraint::Fill(1)], 2);
        assert_eq!(cols, vec![(10, 14), (16, 50)]);
    }

    #[test]
    fn recherche_onglet_et_colonne() {
        let h = HitMap {
            tabs: vec![(0, 8, 0), (9, 15, 1)],
            grid_cols: vec![(10, 14, 3), (16, 22, 4)],
            ..Default::default()
        };
        assert_eq!(h.tab_at(8), None);
        assert_eq!(h.tab_at(9), Some(1));
        assert_eq!(h.grid_col_at(15), None);
        assert_eq!(h.grid_col_at(21), Some(4));
        assert!(contains(Rect::new(1, 1, 2, 2), 2, 2));
        assert!(!contains(Rect::new(1, 1, 2, 2), 3, 2));
    }
}
