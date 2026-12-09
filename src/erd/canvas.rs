//! Rendu 2D sur canevas Unicode.

use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// Rendu 2D sur canevas Unicode (testable indépendamment de ratatui)
// ─────────────────────────────────────────────────────────────────────────────

pub(super) const BIT_UP: u8 = 0b0001;
pub(super) const BIT_DOWN: u8 = 0b0010;
pub(super) const BIT_LEFT: u8 = 0b0100;
pub(super) const BIT_RIGHT: u8 = 0b1000;

/// Style sémantique d'une cellule du canevas ERD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellStyle {
    Empty,
    BoxBorder,
    BoxBorderSelected,
    BoxTitle,
    BoxTitleSelected,
    ColPk,
    ColFk,
    ColPkFk,
    ColName,
    ColType,
    ColNotNull,
    ColEmpty,
    Edge,
    EdgeSelected,
    EdgeLabel,
    EdgeLabelSelected,
    /// Élément ajouté dans le diagramme (pas encore en base).
    New,
    /// Bordure d'une table marquée (`Espace`).
    Marked,
}

impl CellStyle {
    pub(super) fn to_ratatui(self) -> Style {
        match self {
            CellStyle::Empty => Style::default(),
            CellStyle::BoxBorder => Style::default().fg(Color::Cyan),
            CellStyle::BoxBorderSelected => Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::BoxTitle => Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
            CellStyle::BoxTitleSelected => Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColPk => Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColFk => Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColPkFk => Style::default()
                .fg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColName => Style::default().fg(Color::White),
            CellStyle::ColType => Style::default().fg(Color::DarkGray),
            CellStyle::ColNotNull => Style::default().fg(Color::LightRed),
            CellStyle::ColEmpty => Style::default().fg(Color::DarkGray),
            CellStyle::Edge => Style::default().fg(Color::Gray),
            CellStyle::EdgeSelected => Style::default()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
            CellStyle::EdgeLabel => Style::default().fg(Color::Green),
            CellStyle::EdgeLabelSelected => Style::default()
                .fg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::New => Style::default()
                .fg(Color::LightGreen)
                .add_modifier(Modifier::BOLD),
            CellStyle::Marked => Style::default()
                .fg(Color::LightMagenta)
                .add_modifier(Modifier::BOLD),
        }
    }
}

/// Cellule élémentaire du canevas 2D.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: CellStyle,
    pub(super) edge_mask: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: CellStyle::Empty,
            edge_mask: 0,
        }
    }
}

/// Canevas 2D en caractères Unicode du diagramme ERD.
#[derive(Debug, Clone)]
pub struct ErdCanvas {
    pub width: usize,
    pub height: usize,
    pub(super) cells: Vec<Cell>,
}

impl ErdCanvas {
    pub(super) fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            cells: vec![Cell::default(); width * height],
        }
    }

    /// Retourne la cellule en `(x, y)` si elle est dans les bornes.
    pub fn get(&self, x: usize, y: usize) -> Option<Cell> {
        if x < self.width && y < self.height {
            Some(self.cells[y * self.width + x])
        } else {
            None
        }
    }

    pub(super) fn set(&mut self, x: usize, y: usize, ch: char, style: CellStyle) {
        if x < self.width && y < self.height {
            let cell = &mut self.cells[y * self.width + x];
            cell.ch = ch;
            cell.style = style;
            cell.edge_mask = 0;
        }
    }

    /// Change le style d'une cellule sans toucher au caractère.
    pub fn restyle(&mut self, x: usize, y: usize, style: CellStyle) {
        if x < self.width && y < self.height {
            self.cells[y * self.width + x].style = style;
        }
    }

    pub(super) fn add_edge_bits(&mut self, x: usize, y: usize, bits: u8, style: CellStyle) {
        if x < self.width && y < self.height {
            let cell = &mut self.cells[y * self.width + x];
            cell.edge_mask |= bits;
            cell.ch = mask_to_box_char(cell.edge_mask);
            // Un lien surligné garde la priorité visuelle sur un lien normal.
            if cell.style != CellStyle::EdgeSelected || style == CellStyle::EdgeSelected {
                cell.style = style;
            }
        }
    }

    pub(super) fn draw_text_clipped(
        &mut self,
        x: usize,
        y: usize,
        text: &str,
        max_len: usize,
        style: CellStyle,
    ) {
        for (i, ch) in text.chars().take(max_len).enumerate() {
            self.set(x + i, y, ch, style);
        }
    }

    /// Convertit le canevas entier en texte brut (pratique pour les tests unitaires).
    #[cfg(test)]
    pub fn to_plain_string(&self) -> String {
        let mut out = String::new();
        for y in 0..self.height {
            let mut line = String::with_capacity(self.width);
            for x in 0..self.width {
                line.push(self.cells[y * self.width + x].ch);
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }
}

pub(super) fn mask_to_box_char(mask: u8) -> char {
    match mask {
        m if m == BIT_LEFT | BIT_RIGHT || m == BIT_LEFT || m == BIT_RIGHT => '─',
        m if m == BIT_UP | BIT_DOWN || m == BIT_UP || m == BIT_DOWN => '│',
        m if m == (BIT_DOWN | BIT_RIGHT) => '┌',
        m if m == (BIT_DOWN | BIT_LEFT) => '┐',
        m if m == (BIT_UP | BIT_RIGHT) => '└',
        m if m == (BIT_UP | BIT_LEFT) => '┘',
        m if m == (BIT_UP | BIT_DOWN | BIT_RIGHT) => '├',
        m if m == (BIT_UP | BIT_DOWN | BIT_LEFT) => '┤',
        m if m == (BIT_LEFT | BIT_RIGHT | BIT_DOWN) => '┬',
        m if m == (BIT_LEFT | BIT_RIGHT | BIT_UP) => '┴',
        m if m == (BIT_UP | BIT_DOWN | BIT_LEFT | BIT_RIGHT) => '┼',
        _ => '─',
    }
}

/// Dessine le diagramme ERD sur un canevas 2D à partir de sa mise en page.
pub fn render_canvas(
    diagram: &ErdDiagram,
    layout: &ErdLayout,
    selected_table: Option<usize>,
) -> ErdCanvas {
    let mut canvas = ErdCanvas::new(layout.width, layout.height);

    // 1. Dessine les liens non sélectionnés, puis les liens attachés à la table sélectionnée.
    for highlight_pass in [false, true] {
        for edge in &layout.edges {
            let fk = &diagram.foreign_keys[edge.fk_idx];
            let is_selected = selected_table
                .is_some_and(|sel| sel == fk.from_table || sel == fk.to_table);
            if is_selected != highlight_pass {
                continue;
            }
            let line_style = if is_selected {
                CellStyle::EdgeSelected
            } else {
                CellStyle::Edge
            };
            let label_style = if is_selected {
                CellStyle::EdgeLabelSelected
            } else {
                CellStyle::EdgeLabel
            };
            draw_routed_edge(&mut canvas, edge, fk, &layout.boxes, line_style, label_style);
        }
    }

    // 2. Dessine les boîtes de tables par-dessus (sans jamais pouvoir être écrasées).
    let multi_schema = diagram.multi_schema();
    for b in &layout.boxes {
        let table = &diagram.tables[b.table_idx];
        let selected = selected_table == Some(b.table_idx);
        draw_table_box(&mut canvas, b, table, multi_schema, layout.compact, selected);
    }

    canvas
}

pub(super) fn draw_routed_edge(
    canvas: &mut ErdCanvas,
    edge: &RoutedEdge,
    fk: &ErdForeignKey,
    boxes: &[TableBox],
    line_style: CellStyle,
    label_style: CellStyle,
) {
    if edge.points.len() < 2 {
        return;
    }

    for seg in edge.points.windows(2) {
        let a = seg[0];
        let b = seg[1];
        if a.y == b.y {
            let (x0, x1) = if a.x <= b.x { (a.x, b.x) } else { (b.x, a.x) };
            for x in x0..=x1 {
                let mut bits = 0u8;
                if x > x0 {
                    bits |= BIT_LEFT;
                }
                if x < x1 {
                    bits |= BIT_RIGHT;
                }
                if bits == 0 {
                    bits = BIT_LEFT | BIT_RIGHT;
                }
                canvas.add_edge_bits(x, a.y, bits, line_style);
            }
        } else if a.x == b.x {
            let (y0, y1) = if a.y <= b.y { (a.y, b.y) } else { (b.y, a.y) };
            for y in y0..=y1 {
                let mut bits = 0u8;
                if y > y0 {
                    bits |= BIT_UP;
                }
                if y < y1 {
                    bits |= BIT_DOWN;
                }
                if bits == 0 {
                    bits = BIT_UP | BIT_DOWN;
                }
                canvas.add_edge_bits(a.x, y, bits, line_style);
            }
        }
    }

    // Flèche au point d'arrivée (entrée dans la table enfant).
    if let Some(&last) = edge.points.last() {
        canvas.set(last.x, last.y, edge.arrow_dir.glyph(), line_style);
    }

    // Libellés de cardinalité (uniquement s'ils ne recouvrent pas une boîte).
    place_label_safely(
        canvas,
        edge.parent_label_pos,
        fk.parent_cardinality(),
        boxes,
        label_style,
    );
    place_label_safely(
        canvas,
        edge.child_label_pos,
        fk.child_cardinality(),
        boxes,
        label_style,
    );
}

pub(super) fn place_label_safely(
    canvas: &mut ErdCanvas,
    pos: Point,
    text: &str,
    boxes: &[TableBox],
    style: CellStyle,
) {
    let len = text.chars().count();
    if pos.x + len > canvas.width || pos.y >= canvas.height {
        return;
    }
    for i in 0..len {
        let px = pos.x + i;
        if boxes.iter().any(|b| b.contains(px, pos.y)) {
            return;
        }
    }
    for (i, ch) in text.chars().enumerate() {
        canvas.set(pos.x + i, pos.y, ch, style);
    }
}

pub(super) fn draw_table_box(
    canvas: &mut ErdCanvas,
    b: &TableBox,
    table: &ErdTable,
    multi_schema: bool,
    compact: bool,
    selected: bool,
) {
    let (tl, tr, bl, br, h, v, ml, mr) = if selected {
        ('╔', '╗', '╚', '╝', '═', '║', '╠', '╣')
    } else {
        ('┌', '┐', '└', '┘', '─', '│', '├', '┤')
    };
    let border_style = if selected {
        CellStyle::BoxBorderSelected
    } else {
        CellStyle::BoxBorder
    };
    let title_style = if selected {
        CellStyle::BoxTitleSelected
    } else {
        CellStyle::BoxTitle
    };

    let inner_w = b.width.saturating_sub(2);

    // Efface l'intérieur de la boîte.
    for dy in 0..b.height {
        for dx in 0..b.width {
            canvas.set(b.x + dx, b.y + dy, ' ', CellStyle::Empty);
        }
    }

    // Bordure supérieure et inférieure.
    canvas.set(b.x, b.y, tl, border_style);
    canvas.set(b.x + b.width - 1, b.y, tr, border_style);
    canvas.set(b.x, b.y + b.height - 1, bl, border_style);
    canvas.set(b.x + b.width - 1, b.y + b.height - 1, br, border_style);
    for dx in 1..b.width - 1 {
        canvas.set(b.x + dx, b.y, h, border_style);
        canvas.set(b.x + dx, b.y + b.height - 1, h, border_style);
    }

    // Bordures verticales.
    for dy in 1..b.height - 1 {
        canvas.set(b.x, b.y + dy, v, border_style);
        canvas.set(b.x + b.width - 1, b.y + dy, v, border_style);
    }

    // Titre (centré en mode compact, aligné à gauche avec 1 espace en mode détaillé).
    let title = truncate_ellipsis(&table.display_title(multi_schema), inner_w.saturating_sub(2));
    let title_chars = title.chars().count();
    let title_x = if compact {
        b.x + 1 + inner_w.saturating_sub(title_chars) / 2
    } else {
        b.x + 2
    };
    canvas.draw_text_clipped(title_x, b.y + 1, &title, inner_w, title_style);

    if compact {
        return;
    }

    // Séparateur entre l'en-tête et les colonnes.
    let sep_y = b.y + 2;
    canvas.set(b.x, sep_y, ml, border_style);
    canvas.set(b.x + b.width - 1, sep_y, mr, border_style);
    for dx in 1..b.width - 1 {
        canvas.set(b.x + dx, sep_y, h, border_style);
    }

    if table.columns.is_empty() {
        let msg = truncate_ellipsis("(aucune colonne)", inner_w.saturating_sub(2));
        canvas.draw_text_clipped(b.x + 2, b.y + 3, &msg, inner_w, CellStyle::ColEmpty);
        return;
    }

    let max_x = b.x + b.width - 2; // dernier emplacement de texte avant l'espace de droite
    for (idx, col) in table.columns.iter().enumerate() {
        let row_y = b.y + 3 + idx;
        if row_y >= b.y + b.height - 1 {
            break;
        }
        let mut cx = b.x + 2;

        // Marqueur PK / FK / PK,FK
        if b.badge_w > 0 {
            let badge = column_badge(col);
            let badge_style = match (col.is_pk, col.is_fk) {
                (true, true) => CellStyle::ColPkFk,
                (true, false) => CellStyle::ColPk,
                (false, true) => CellStyle::ColFk,
                (false, false) => CellStyle::Empty,
            };
            if !badge.is_empty() {
                canvas.draw_text_clipped(cx, row_y, badge, max_x.saturating_sub(cx), badge_style);
            }
            cx += b.badge_w + 1;
        }

        // Nom de la colonne
        let col_name = truncate_ellipsis(&col.name, b.name_w);
        if cx < max_x {
            canvas.draw_text_clipped(
                cx,
                row_y,
                &col_name,
                max_x.saturating_sub(cx),
                CellStyle::ColName,
            );
        }
        cx += b.name_w + 1;

        // Type abrégé
        let short_type = truncate_ellipsis(&abbreviate_type(&col.data_type), b.type_w);
        if cx < max_x {
            canvas.draw_text_clipped(
                cx,
                row_y,
                &short_type,
                max_x.saturating_sub(cx),
                CellStyle::ColType,
            );
        }
        cx += b.type_w + 1;

        // Marqueur NOT NULL (`NN`)
        if col.not_null && cx + 1 < b.x + b.width - 1 {
            canvas.draw_text_clipped(cx, row_y, "NN", 2, CellStyle::ColNotNull);
        }
    }
}

pub(super) fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}
