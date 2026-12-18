//! Souris (lots 21-22) : carte des zones cliquables, remplie à chaque dessin.
//!
//! - Le dessin note où se trouvent l'arbre, les onglets, l'éditeur et la grille (`HitMap`).
//! - Les fenêtres notent leur cadre, leurs champs et leur liste (`Overlay`, registre du
//!   dessin en cours : `popup`, `fields`, `field`, `list`).
//!
//! Un clic est ensuite traduit en l'action clavier équivalente (voir `app/mouse.rs`).

use std::cell::RefCell;
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::Clear;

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
    /// Onglets du tableau de bord dans le titre des résultats : (x début, x fin, indice).
    pub dash_tabs: Vec<(u16, u16, usize)>,
    /// Séparateurs glissables : bord droit de l'arbre (colonne) et bord bas de l'éditeur (ligne).
    pub vsplit: Rect,
    pub hsplit: Rect,
    /// Zones où se calculent les pourcentages : écran principal et colonne de droite.
    pub main: Rect,
    pub right: Rect,
    /// Séparateur en cours de déplacement.
    pub drag: Option<Split>,
    /// Fenêtres dessinées au dernier affichage.
    pub overlay: Overlay,
    last_click: Option<(Instant, u16, u16)>,
}

/// Taille des panneaux, en pourcentage (modifiée en glissant les séparateurs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelLayout {
    /// Largeur de l'arbre.
    pub tree_pct: u16,
    /// Hauteur de l'éditeur (vue requête).
    pub editor_pct: u16,
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self { tree_pct: 25, editor_pct: 35 }
    }
}

impl PanelLayout {
    /// Bornes : chaque panneau garde une taille utilisable.
    pub const TREE: (u16, u16) = (10, 70);
    pub const EDITOR: (u16, u16) = (10, 85);

    /// Hauteur de l'éditeur ; plus petite en tableau de bord (proportion d'origine 20/35).
    pub fn editor_pct(&self, dashboard: bool) -> u16 {
        if dashboard { (self.editor_pct * 20 / 35).max(Self::EDITOR.0) } else { self.editor_pct }
    }

    /// Place le séparateur `split` à la position (x, y) de la souris.
    pub fn drag(&mut self, split: Split, main: Rect, right: Rect, x: u16, y: u16) {
        match split {
            Split::Tree if main.width > 0 => {
                // Le bord droit de l'arbre suit la souris : largeur = x - main.x + 1.
                let w = (x.saturating_sub(main.x) as u32 + 1) * 100 / main.width as u32;
                self.tree_pct = (w as u16).clamp(Self::TREE.0, Self::TREE.1);
            }
            Split::Editor if right.height > 0 => {
                let h = (y.saturating_sub(right.y) as u32 + 1) * 100 / right.height as u32;
                self.editor_pct = (h as u16).clamp(Self::EDITOR.0, Self::EDITOR.1);
            }
            _ => {}
        }
    }
}

/// Séparateur glissable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// Largeur de l'arbre.
    Tree,
    /// Hauteur de l'éditeur.
    Editor,
}

/// Champ cliquable d'une fenêtre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldZone {
    pub area: Rect,
    /// Rang du champ dans l'ordre de `Tab`.
    pub pos: usize,
    /// Touche envoyée après avoir donné le focus (case à cocher, choix…), et combien de fois.
    pub act: Option<KeyCode>,
    pub times: usize,
}

/// Liste défilante d'une fenêtre (une ligne par élément).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListZone {
    pub area: Rect,
    pub offset: usize,
    pub selected: usize,
    pub len: usize,
}

/// Ce que les fenêtres ont noté pendant le dessin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overlay {
    /// Cadres effacés (fenêtres, menus) : un clic hors de tous est « hors fenêtre ».
    pub popups: Vec<Rect>,
    /// Champs de la fenêtre du dessus, rang du champ actif et nombre de champs.
    pub fields: Vec<FieldZone>,
    pub focus: usize,
    pub count: usize,
    pub list: Option<ListZone>,
    /// Zones qui envoient une suite de touches précise (fenêtres sans ordre de `Tab`).
    pub keys: Vec<KeyZone>,
    /// Champs parcourus avec ↑/↓ (sans boucle) au lieu de `Tab`.
    pub arrows: bool,
    /// Touche qui passe au champ suivant (en boucle) si ce n'est pas `Tab`.
    pub cycle_key: Option<KeyCode>,
    /// Zones où la molette envoie ses touches précédées d'un préfixe (panneau à activer).
    pub wheel: Vec<KeyZone>,
}

/// Zone cliquable qui rejoue une suite de touches calculée au dessin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyZone {
    pub area: Rect,
    pub keys: Vec<KeyCode>,
    /// Touches de plus au double-clic (après `keys`).
    pub double: Vec<KeyCode>,
}

impl Overlay {
    /// Le point est dans au moins une fenêtre.
    pub fn inside(&self, x: u16, y: u16) -> bool {
        self.popups.iter().any(|r| contains(*r, x, y))
    }

    /// Champ sous le point (le dernier noté gagne : la valeur passe avant la ligne entière).
    pub fn field_at(&self, x: u16, y: u16) -> Option<FieldZone> {
        self.fields.iter().rev().find(|z| contains(z.area, x, y)).copied()
    }

    /// Zone à touches sous le point (la dernière notée gagne).
    /// Zone de molette sous le point.
    pub fn wheel_at(&self, x: u16, y: u16) -> Option<&KeyZone> {
        self.wheel.iter().rev().find(|z| contains(z.area, x, y))
    }

    pub fn keys_at(&self, x: u16, y: u16) -> Option<&KeyZone> {
        self.keys.iter().rev().find(|z| contains(z.area, x, y))
    }

    /// Élément de liste sous le point.
    pub fn list_row_at(&self, x: u16, y: u16) -> Option<usize> {
        let l = self.list?;
        if !contains(l.area, x, y) {
            return None;
        }
        let i = l.offset + (y - l.area.y) as usize;
        (i < l.len).then_some(i)
    }

    /// Nombre de `Tab` pour passer du champ actif au rang `pos` (ordre circulaire).
    /// Touches qui amènent le focus sur le champ `pos`.
    pub fn focus_keys(&self, pos: usize) -> Vec<KeyCode> {
        if self.arrows {
            steps(self.focus, pos, KeyCode::Up, KeyCode::Down)
        } else {
            vec![self.cycle_key.unwrap_or(KeyCode::Tab); self.tabs_to(pos)]
        }
    }

    pub fn tabs_to(&self, pos: usize) -> usize {
        if self.count == 0 { 0 } else { (pos + self.count - self.focus % self.count) % self.count }
    }
}

thread_local! {
    static OVERLAY: RefCell<Overlay> = RefCell::new(Overlay::default());
}

/// Début d'un dessin : le registre des fenêtres repart de zéro.
pub fn begin_frame() {
    OVERLAY.with(|o| *o.borrow_mut() = Overlay::default());
}

/// Fin d'un dessin : renvoie ce que les fenêtres ont noté.
pub fn end_frame() -> Overlay {
    OVERLAY.with(|o| std::mem::take(&mut *o.borrow_mut()))
}

/// Efface le cadre d'une fenêtre et le note. Une nouvelle fenêtre par-dessus
/// remplace les champs et la liste de la précédente.
pub fn popup(f: &mut Frame, area: Rect) {
    f.render_widget(Clear, area);
    OVERLAY.with(|o| {
        let mut o = o.borrow_mut();
        o.popups.push(area);
        o.fields.clear();
        o.focus = 0;
        o.count = 0;
        o.list = None;
        o.keys.clear();
        o.arrows = false;
        o.cycle_key = None;
        o.wheel.clear();
    });
}

/// Les champs de la fenêtre courante se parcourent en boucle avec `key` (au lieu de `Tab`).
pub fn cycle_with(key: KeyCode) {
    OVERLAY.with(|o| o.borrow_mut().cycle_key = Some(key));
}

/// Les champs de la fenêtre courante se parcourent avec ↑/↓ (pas avec `Tab`).
pub fn arrow_nav() {
    OVERLAY.with(|o| o.borrow_mut().arrows = true);
}

/// Rang du champ actif et nombre total de champs de la fenêtre (ordre de `Tab`).
pub fn fields(focus: usize, count: usize) {
    OVERLAY.with(|o| {
        let mut o = o.borrow_mut();
        o.focus = focus;
        o.count = count;
    });
}

/// Note un champ : clic = focus, puis `act` s'il y en a une.
pub fn field(area: Rect, pos: usize, act: Option<KeyCode>) {
    field_n(area, pos, act, 1);
}

/// Comme `field`, la touche étant envoyée `times` fois (choisir une valeur précise).
pub fn field_n(area: Rect, pos: usize, act: Option<KeyCode>, times: usize) {
    OVERLAY.with(|o| o.borrow_mut().fields.push(FieldZone { area, pos, act, times }));
}

/// Note le champ suivant dans l'ordre de `Tab` (formulaires dessinés dans cet ordre).
/// Le rang est le nombre de champs déjà notés ; `focused` marque le champ actif.
pub fn auto_field(area: Rect, focused: bool, act: Option<KeyCode>) {
    OVERLAY.with(|o| {
        let mut o = o.borrow_mut();
        let pos = o.count;
        o.count += 1;
        if focused {
            o.focus = pos;
        }
        o.fields.push(FieldZone { area, pos, act, times: 1 });
    });
}

/// Zone de plus pour le dernier champ noté par `auto_field` (case, option d'un choix…).
pub fn auto_extra(area: Rect, act: Option<KeyCode>, times: usize) {
    OVERLAY.with(|o| {
        let mut o = o.borrow_mut();
        let pos = o.count.saturating_sub(1);
        o.fields.push(FieldZone { area, pos, act, times });
    });
}

/// Options d'un choix dessiné sur une ligne : `line` est la ligne affichée dans `area`,
/// `options` les indices de ses spans qui sont des options, `current` l'option choisie.
/// Un clic sur l'option j envoie `next` autant de fois qu'il faut pour l'atteindre.
pub fn auto_choices(area: Rect, line: &Line, options: &[usize], current: usize, next: KeyCode) {
    let n = options.len();
    if n == 0 {
        return;
    }
    let mut x = area.x;
    let mut starts = Vec::with_capacity(line.spans.len());
    for span in &line.spans {
        let w = span.width() as u16;
        starts.push((x, w));
        x = x.saturating_add(w);
    }
    for (j, &si) in options.iter().enumerate() {
        let Some(&(sx, w)) = starts.get(si) else { continue };
        let r = Rect::new(sx, area.y, w, 1).intersection(area);
        auto_extra(r, Some(next), (j + n - current % n) % n);
    }
}

/// Note une zone qui rejoue `keys` quand on clique dedans.
pub fn keys(area: Rect, keys: Vec<KeyCode>) {
    keys_double(area, keys, Vec::new());
}

/// Comme `keys`, avec des touches de plus au double-clic (ex. `Entrée` pour ouvrir).
pub fn keys_double(area: Rect, keys: Vec<KeyCode>, double: Vec<KeyCode>) {
    OVERLAY.with(|o| o.borrow_mut().keys.push(KeyZone { area, keys, double }));
}

/// Molette dans `area` : `prefix` (activer le panneau), puis ↑/↓.
pub fn wheel(area: Rect, prefix: Vec<KeyCode>) {
    OVERLAY.with(|o| o.borrow_mut().wheel.push(KeyZone { area, keys: prefix, double: Vec::new() }));
}

/// Barre d'aide cliquable : `text` est affiché à partir de `area.x` ; chaque `(libellé, touche)`
/// rend son libellé cliquable (première occurrence dans le texte).
pub fn help_bar(area: Rect, text: &str, items: &[(&str, KeyCode)]) {
    for &(label, key) in items {
        let Some(i) = text.find(label) else { continue };
        let x = area.x.saturating_add(ratatui::text::Span::raw(&text[..i]).width() as u16);
        let w = ratatui::text::Span::raw(label).width() as u16;
        keys(Rect::new(x, area.y, w, 1).intersection(area), vec![key]);
    }
}

/// Touches pour aller de `from` à `to` avec `up` / `down`.
pub fn steps(from: usize, to: usize, up: KeyCode, down: KeyCode) -> Vec<KeyCode> {
    vec![if to < from { up } else { down }; from.abs_diff(to)]
}

/// Compte `n` champs non affichés (lignes défilées) dans l'ordre de `Tab`.
pub fn auto_skip(n: usize) {
    OVERLAY.with(|o| o.borrow_mut().count += n);
}

/// Note une liste : `area` = lignes des éléments (sans en-tête).
pub fn list(area: Rect, offset: usize, selected: usize, len: usize) {
    OVERLAY.with(|o| o.borrow_mut().list = Some(ListZone { area, offset, selected, len }));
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
    fn glisser_les_separateurs() {
        let mut l = PanelLayout::default();
        let main = Rect::new(0, 0, 100, 40);
        let right = Rect::new(25, 1, 75, 39);
        l.drag(Split::Tree, main, right, 39, 0);
        assert_eq!(l.tree_pct, 40);
        l.drag(Split::Tree, main, right, 0, 0);
        assert_eq!(l.tree_pct, PanelLayout::TREE.0);
        l.drag(Split::Editor, main, right, 30, 19);
        assert_eq!(l.editor_pct, 48);
        l.drag(Split::Editor, main, right, 30, 39);
        assert_eq!(l.editor_pct, PanelLayout::EDITOR.1);
        assert_eq!(PanelLayout::default().editor_pct(true), 20);
    }

    #[test]
    fn registre_des_fenetres() {
        begin_frame();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 20)).unwrap();
        term.draw(|f| {
            popup(f, Rect::new(0, 0, 10, 10));
            field(Rect::new(1, 1, 8, 1), 0, None);
            popup(f, Rect::new(20, 5, 10, 10));
            fields(2, 4);
            field(Rect::new(21, 6, 8, 1), 0, None);
            field(Rect::new(25, 6, 4, 1), 0, Some(KeyCode::Char(' ')));
            list(Rect::new(21, 8, 8, 3), 5, 6, 7);
        })
        .unwrap();
        let o = end_frame();
        assert_eq!(end_frame(), Overlay::default());
        assert!(o.inside(2, 2) && o.inside(22, 6) && !o.inside(15, 2));
        // Les champs de la première fenêtre sont oubliés.
        assert_eq!(o.field_at(2, 1), None);
        assert_eq!(o.field_at(22, 6).unwrap().act, None);
        assert_eq!(o.field_at(26, 6).unwrap().act, Some(KeyCode::Char(' ')));
        assert_eq!(o.tabs_to(0), 2);
        assert_eq!(o.tabs_to(3), 1);
        assert_eq!(o.list_row_at(22, 9), Some(6));
        assert_eq!(o.list_row_at(22, 10), None);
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

    #[test]
    fn registre_auto_et_tabs() {
        begin_frame();
        auto_field(Rect::new(0, 0, 10, 1), false, None);
        auto_skip(3);
        auto_field(Rect::new(0, 1, 10, 1), true, None);
        auto_field(Rect::new(0, 2, 10, 1), false, Some(KeyCode::Char(' ')));
        let o = end_frame();
        assert_eq!((o.focus, o.count), (4, 6));
        let z = o.field_at(3, 2).unwrap();
        assert_eq!(z.pos, 5);
        assert_eq!(o.tabs_to(z.pos), 1);
        // Retour au premier champ : tour complet.
        assert_eq!(o.tabs_to(0), 2);
    }

    #[test]
    fn choix_sur_une_ligne_et_touches_de_focus() {
        use ratatui::text::Span;
        begin_frame();
        // Ligne « ▸ Format : [A] [B] [C] » : l'option B est choisie.
        let line = Line::from(vec![
            Span::raw("▸ "),
            Span::raw("Format : "),
            Span::raw(" A "),
            Span::raw(" "),
            Span::raw(" B "),
            Span::raw(" "),
            Span::raw(" C "),
        ]);
        let area = Rect::new(10, 4, 40, 1);
        auto_field(area, false, None);
        auto_choices(area, &line, &[2, 4, 6], 1, KeyCode::Right);
        auto_field(Rect::new(10, 5, 40, 1), true, None);
        keys(Rect::new(10, 6, 5, 1), vec![KeyCode::Char('/')]);
        arrow_nav();
        let o = end_frame();
        // « C » commence après « ▸ Format :  A   B  » (2 + 9 + 3 + 1 + 3 + 1 = 19).
        let z = o.field_at(10 + 19, 4).unwrap();
        assert_eq!((z.pos, z.act, z.times), (0, Some(KeyCode::Right), 1));
        // « A » : deux pas en boucle depuis « B ».
        assert_eq!(o.field_at(10 + 11, 4).unwrap().times, 2);
        // Navigation ↑/↓ : un pas vers le haut pour le champ 0.
        assert_eq!(o.focus_keys(0), vec![KeyCode::Up]);
        assert_eq!(o.keys_at(11, 6).unwrap().keys, vec![KeyCode::Char('/')]);
        assert_eq!(steps(3, 1, KeyCode::Up, KeyCode::Down), vec![KeyCode::Up; 2]);

        // Boucle avec ↓ au lieu de Tab.
        begin_frame();
        fields(2, 3);
        cycle_with(KeyCode::Down);
        let o = end_frame();
        assert_eq!(o.focus_keys(1), vec![KeyCode::Down; 2]);
    }

    #[test]
    fn popup_remplace_la_fenetre_precedente() {
        begin_frame();
        fields(1, 3);
        list(Rect::new(0, 0, 5, 5), 0, 0, 5);
        OVERLAY.with(|o| o.borrow_mut().popups.push(Rect::new(0, 0, 5, 5)));
        let backend = ratatui::backend::TestBackend::new(20, 10);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| popup(f, Rect::new(2, 2, 6, 4))).unwrap();
        let o = end_frame();
        assert_eq!(o.popups.len(), 2);
        assert!(o.list.is_none() && o.count == 0);
        assert!(o.inside(7, 5) && !o.inside(8, 5));
    }
}
