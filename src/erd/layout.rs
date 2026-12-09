//! Mise en page automatique (couches type Sugiyama).

use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// Mise en page automatique (algorithme en couches de type Sugiyama)
// ─────────────────────────────────────────────────────────────────────────────

/// Coordonnées d'un point sur le canevas 2D (en cellules de caractères).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: usize,
    pub y: usize,
}

/// Direction de la flèche terminale d'un lien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowDir {
    Right,
    Left,
    Up,
}

impl ArrowDir {
    pub(super) fn glyph(self) -> char {
        match self {
            ArrowDir::Right => '▸',
            ArrowDir::Left => '◂',
            ArrowDir::Up => '▴',
        }
    }
}

/// Boîte positionnée pour une table sur le canevas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableBox {
    pub table_idx: usize,
    pub layer: usize,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    /// Largeurs internes pré-calculées pour aligner les colonnes (mode détaillé).
    pub badge_w: usize,
    pub name_w: usize,
    pub type_w: usize,
    pub nn_w: usize,
}

impl TableBox {
    /// Abscisse de la première colonne libre immédiatement à droite de la boîte.
    pub fn right(&self) -> usize {
        self.x + self.width
    }

    /// Ordonnée de la première ligne libre immédiatement sous la boîte.
    pub fn bottom(&self) -> usize {
        self.y + self.height
    }

    /// Teste si deux boîtes se chevauchent (même sur une bordure).
    #[cfg(test)]
    pub fn overlaps(&self, other: &TableBox) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Teste si un point `(px, py)` se trouve à l'intérieur ou sur le bord de la boîte.
    pub fn contains(&self, px: usize, py: usize) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

/// Lien orthogonal routé pour une clé étrangère.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedEdge {
    pub fk_idx: usize,
    /// Polyligne orthogonale (chaque segment consécutif est horizontal ou vertical).
    pub points: Vec<Point>,
    /// Direction de la flèche dessinée au dernier point (entrée sur la table enfant).
    pub arrow_dir: ArrowDir,
    /// Position du libellé de cardinalité côté parent.
    pub parent_label_pos: Point,
    /// Position du libellé de cardinalité côté enfant.
    pub child_label_pos: Point,
}

/// Résultat complet de la mise en page du diagramme.
#[derive(Debug, Clone)]
pub struct ErdLayout {
    pub compact: bool,
    pub boxes: Vec<TableBox>,
    pub edges: Vec<RoutedEdge>,
    /// Ordre visuel des indices de tables (gauche → droite, haut → bas) pour `Tab`.
    pub tab_order: Vec<usize>,
    pub width: usize,
    pub height: usize,
}

impl ErdLayout {
    /// Retourne la boîte associée à l'indice de table `table_idx`.
    pub fn box_for(&self, table_idx: usize) -> Option<&TableBox> {
        self.boxes.iter().find(|b| b.table_idx == table_idx)
    }
}

/// Mesure les dimensions d'une boîte de table (mode compact ou détaillé).
pub(super) fn measure_table_box(
    table: &ErdTable,
    multi_schema: bool,
    compact: bool,
) -> (usize, usize, usize, usize, usize, usize) {
    let title = table.display_title(multi_schema);
    let title_w = title.chars().count();

    if compact {
        let inner = (title_w + 2).clamp(MIN_BOX_WIDTH - 2, MAX_BOX_WIDTH - 2);
        return (inner + 2, 3, 0, 0, 0, 0);
    }

    let mut badge_w = 0usize;
    let mut name_w = 0usize;
    let mut type_w = 0usize;
    let mut nn_w = 0usize;

    for col in &table.columns {
        let bw = column_badge(col).len();
        badge_w = badge_w.max(bw);
        name_w = name_w.max(col.name.chars().count());
        type_w = type_w.max(abbreviate_type(&col.data_type).chars().count());
        if col.not_null {
            nn_w = 2;
        }
    }

    // Borne les largeurs de colonnes pour éviter une boîte gigantesque.
    let max_inner = MAX_BOX_WIDTH - 2;
    let fixed_overhead = 2 // marges gauche/droite (1 espace de chaque côté)
        + if badge_w > 0 { badge_w + 1 } else { 0 }
        + 1 // espace entre nom et type
        + if nn_w > 0 { nn_w + 1 } else { 0 };
    let avail = max_inner.saturating_sub(fixed_overhead);
    if name_w + type_w > avail && avail >= 8 {
        let target_type = type_w.min(avail * 2 / 5).max(4);
        let target_name = avail.saturating_sub(target_type).max(4);
        name_w = name_w.min(target_name);
        type_w = type_w.min(target_type);
    }

    let row_w = if table.columns.is_empty() {
        "(aucune colonne)".chars().count() + 2
    } else {
        fixed_overhead + name_w + type_w
    };

    let inner = (title_w + 2)
        .max(row_w)
        .clamp(MIN_BOX_WIDTH - 2, max_inner);
    let height = 4 + table.columns.len().max(1);
    (inner + 2, height, badge_w, name_w, type_w, nn_w)
}

pub(super) fn column_badge(col: &ErdColumn) -> &'static str {
    match (col.is_pk, col.is_fk) {
        (true, true) => "PK,FK",
        (true, false) => "PK",
        (false, true) => "FK",
        (false, false) => "",
    }
}

/// Calcule la mise en page automatique en couches (Sugiyama) et route les liens orthogonaux.
pub fn compute_layout(diagram: &ErdDiagram, compact: bool) -> ErdLayout {
    let n = diagram.tables.len();
    if n == 0 {
        return ErdLayout {
            compact,
            boxes: Vec::new(),
            edges: Vec::new(),
            tab_order: Vec::new(),
            width: 0,
            height: 0,
        };
    }

    let multi_schema = diagram.multi_schema();
    let dims: Vec<(usize, usize, usize, usize, usize, usize)> = diagram
        .tables
        .iter()
        .map(|t| measure_table_box(t, multi_schema, compact))
        .collect();

    // Sépare les tables reliées (au moins une FK, y compris auto-référence) des tables isolées.
    let mut has_fk = vec![false; n];
    for fk in &diagram.foreign_keys {
        has_fk[fk.from_table] = true;
        has_fk[fk.to_table] = true;
    }

    let connected: Vec<usize> = (0..n).filter(|&i| has_fk[i]).collect();
    let isolated: Vec<usize> = (0..n).filter(|&i| !has_fk[i]).collect();

    // Construit le graphe dirigé parent -> child (sans auto-boucles) pour l'assignation en couches.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_deg_raw = vec![0usize; n];
    let mut seen_pairs: HashSet<(usize, usize)> = HashSet::new();
    for fk in &diagram.foreign_keys {
        if fk.from_table == fk.to_table {
            continue;
        }
        let pair = (fk.to_table, fk.from_table);
        if seen_pairs.insert(pair) {
            adj[pair.0].push(pair.1);
            in_deg_raw[pair.1] += 1;
        }
    }

    // 1. Rupture des cycles par DFS (les arêtes retour sont ignorées pour le calcul de couche).
    let mut state = vec![0u8; n]; // 0 = non visité, 1 = en cours, 2 = terminé
    let mut back_edges: HashSet<(usize, usize)> = HashSet::new();

    // Commence par les racines (in_deg == 0) pour placer les tables référencées en couche 0.
    let mut dfs_order: Vec<usize> = connected.clone();
    dfs_order.sort_by_key(|&u| (in_deg_raw[u] > 0, u));

    for start in dfs_order {
        if state[start] == 0 {
            dfs_mark_back_edges(start, &adj, &mut state, &mut back_edges);
        }
    }

    // 2. Assignation des couches (plus long chemin depuis les racines dans le DAG).
    let mut dag_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dag_in = vec![0usize; n];
    for (u, neighbors) in adj.iter().enumerate() {
        for &v in neighbors {
            if !back_edges.contains(&(u, v)) {
                dag_adj[u].push(v);
                dag_in[v] += 1;
            }
        }
    }

    let mut layer = vec![0usize; n];
    let mut queue: VecDeque<usize> = connected
        .iter()
        .copied()
        .filter(|&u| dag_in[u] == 0)
        .collect();
    while let Some(u) = queue.pop_front() {
        for &v in &dag_adj[u] {
            if layer[v] < layer[u] + 1 {
                layer[v] = layer[u] + 1;
            }
            dag_in[v] = dag_in[v].saturating_sub(1);
            if dag_in[v] == 0 {
                queue.push_back(v);
            }
        }
    }

    let num_layers = connected
        .iter()
        .map(|&u| layer[u] + 1)
        .max()
        .unwrap_or(0);

    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); num_layers];
    for &u in &connected {
        layers[layer[u]].push(u);
    }

    // 3. Minimisation des croisements (heuristique du barycentre, 4 passes aller-retour).
    if num_layers >= 2 {
        let mut neighbors_prev: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut neighbors_next: Vec<Vec<usize>> = vec![Vec::new(); n];
        for fk in &diagram.foreign_keys {
            if fk.from_table == fk.to_table {
                continue;
            }
            let (a, b) = (fk.to_table, fk.from_table);
            if layer[a] + 1 == layer[b] {
                neighbors_next[a].push(b);
                neighbors_prev[b].push(a);
            } else if layer[b] + 1 == layer[a] {
                neighbors_next[b].push(a);
                neighbors_prev[a].push(b);
            }
        }

        for _ in 0..4 {
            // Passe avant (gauche → droite)
            for l in 1..num_layers {
                let pos_prev = layer_positions(&layers[l - 1]);
                sort_layer_by_barycenter(&mut layers[l], &neighbors_prev, &pos_prev);
            }
            // Passe arrière (droite → gauche)
            for l in (0..num_layers - 1).rev() {
                let pos_next = layer_positions(&layers[l + 1]);
                sort_layer_by_barycenter(&mut layers[l], &neighbors_next, &pos_next);
            }
        }
    }

    // 4. Calcul des espacements horizontaux entre couches (adaptés au nombre de canaux).
    let mut layer_widths: Vec<usize> = layers
        .iter()
        .map(|nodes| nodes.iter().map(|&u| dims[u].0).max().unwrap_or(0))
        .collect();

    // Compte les arêtes qui traversent le canal immédiatement à droite de chaque couche.
    let mut channel_edges = vec![0usize; num_layers];
    for fk in &diagram.foreign_keys {
        let lp = layer[fk.to_table];
        let lc = layer[fk.from_table];
        if lp < num_layers {
            channel_edges[lp] += 1;
        }
        if lc > 0 && lc != lp + 1 && lc - 1 < num_layers {
            channel_edges[lc - 1] += 1;
        }
    }

    let mut layer_x = vec![0usize; num_layers];
    let mut cur_x = MARGIN_X;
    for l in 0..num_layers {
        layer_x[l] = cur_x;
        let gap = (10 + 3 * channel_edges[l]).clamp(12, 28);
        cur_x += layer_widths[l] + gap;
    }

    // 5. Placement des boîtes des tables reliées (strictement sans chevauchement).
    let mut boxes: Vec<TableBox> = Vec::with_capacity(n);
    let mut connected_bottom = MARGIN_Y;
    for (l, nodes) in layers.iter().enumerate() {
        let mut cur_y = MARGIN_Y;
        for &u in nodes {
            let (w, h, bw, nw, tw, nnw) = dims[u];
            boxes.push(TableBox {
                table_idx: u,
                layer: l,
                x: layer_x[l],
                y: cur_y,
                width: w,
                height: h,
                badge_w: bw,
                name_w: nw,
                type_w: tw,
                nn_w: nnw,
            });
            cur_y += h + V_GAP;
            connected_bottom = connected_bottom.max(cur_y.saturating_sub(V_GAP));
        }
    }

    // 6. Routage des liens orthogonaux entre les tables reliées.
    let mut edges = Vec::with_capacity(diagram.foreign_keys.len());
    let mut bottom_corridor_y = connected_bottom + 2;

    if !diagram.foreign_keys.is_empty() {
        let mut box_by_table: HashMap<usize, usize> = HashMap::new();
        for (i, b) in boxes.iter().enumerate() {
            box_by_table.insert(b.table_idx, i);
        }

        // Suivi des ports Y déjà utilisés par boîte (gauche et droite) pour éviter les collisions.
        let mut used_right_ports: HashMap<usize, HashSet<usize>> = HashMap::new();
        let mut used_left_ports: HashMap<usize, HashSet<usize>> = HashMap::new();
        // Suivi des pistes verticales par canal inter-couches.
        let mut channel_track_count: HashMap<usize, usize> = HashMap::new();
        // Suivi des pistes horizontales déjà prises dans les couloirs inter-boîtes.
        let mut used_corridor_y: HashSet<usize> = HashSet::new();
        // Compteur d'auto-boucles par table.
        let mut self_loop_count: HashMap<usize, usize> = HashMap::new();

        for (fk_idx, fk) in diagram.foreign_keys.iter().enumerate() {
            let p_box = &boxes[box_by_table[&fk.to_table]];
            let c_box = &boxes[box_by_table[&fk.from_table]];

            if fk.is_self_reference() {
                let sidx = *self_loop_count.entry(fk.to_table).or_insert(0);
                *self_loop_count.get_mut(&fk.to_table).unwrap() += 1;

                let routed = route_self_loop(
                    fk_idx,
                    fk,
                    &diagram.tables[fk.to_table],
                    p_box,
                    compact,
                    sidx,
                    &mut used_right_ports,
                );
                for pt in &routed.points {
                    bottom_corridor_y = bottom_corridor_y.max(pt.y + 2);
                }
                edges.push(routed);
                continue;
            }

            let lp = p_box.layer;
            let lc = c_box.layer;

            let y_p = pick_port_y(
                p_box,
                &diagram.tables[fk.to_table],
                fk.to_cols.first().map(String::as_str),
                compact,
                used_right_ports.entry(fk.to_table).or_default(),
            );

            if lp + 1 == lc {
                // Cas A : couches adjacentes (gauche → droite).
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_left_ports.entry(fk.from_table).or_default(),
                );
                let chan_start = layer_x[lp] + layer_widths[lp] + 3;
                let chan_end = layer_x[lc].saturating_sub(4).max(chan_start);
                let track = next_channel_track(&mut channel_track_count, lp);
                let chan_x = pick_channel_x(chan_start, chan_end, track);

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.x.saturating_sub(1),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point { x: chan_x, y: y_p },
                    Point { x: chan_x, y: y_c },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.x.saturating_sub(3),
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Right,
                    parent_label_pos,
                    child_label_pos,
                });
            } else if lp + 1 < lc {
                // Cas B : arête sautant une ou plusieurs couches intermédiaires.
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_left_ports.entry(fk.from_table).or_default(),
                );
                let chan1_start = layer_x[lp] + layer_widths[lp] + 3;
                let chan1_end = layer_x[lp + 1].saturating_sub(4).max(chan1_start);
                let track1 = next_channel_track(&mut channel_track_count, lp);
                let chan_x1 = pick_channel_x(chan1_start, chan1_end, track1);

                let chan2_start = layer_x[lc - 1] + layer_widths[lc - 1] + 3;
                let chan2_end = layer_x[lc].saturating_sub(4).max(chan2_start);
                let track2 = next_channel_track(&mut channel_track_count, lc - 1);
                let chan_x2 = pick_channel_x(chan2_start, chan2_end, track2);

                let corridor_y = find_clear_corridor_y(
                    &boxes,
                    chan_x1,
                    chan_x2,
                    (y_p + y_c) / 2,
                    &mut used_corridor_y,
                    &mut bottom_corridor_y,
                );

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.x.saturating_sub(1),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point {
                        x: chan_x1,
                        y: y_p,
                    },
                    Point {
                        x: chan_x1,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: y_c,
                    },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.x.saturating_sub(3),
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Right,
                    parent_label_pos,
                    child_label_pos,
                });
            } else if lp == lc {
                // Cas C : deux tables dans la même couche (sortie et entrée par la droite).
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_right_ports.entry(fk.from_table).or_default(),
                );
                let chan_start = layer_x[lp] + layer_widths[lp] + 3;
                let chan_end = if lp + 1 < num_layers {
                    layer_x[lp + 1].saturating_sub(4).max(chan_start)
                } else {
                    chan_start + 10
                };
                let track = next_channel_track(&mut channel_track_count, lp);
                let chan_x = pick_channel_x(chan_start, chan_end, track);

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.right(),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point { x: chan_x, y: y_p },
                    Point { x: chan_x, y: y_c },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.right() + 1,
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Left,
                    parent_label_pos,
                    child_label_pos,
                });
            } else {
                // Cas D : arête retour (cycle) — contourne proprement par un couloir inférieur.
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_left_ports.entry(fk.from_table).or_default(),
                );
                let chan_x1 = layer_x[lp] + layer_widths[lp] + 3
                    + 2 * next_channel_track(&mut channel_track_count, lp);
                let chan_x2 = if lc == 0 {
                    1 + (fk_idx % 2)
                } else {
                    let s = layer_x[lc - 1] + layer_widths[lc - 1] + 3;
                    let e = layer_x[lc].saturating_sub(4).max(s);
                    pick_channel_x(s, e, next_channel_track(&mut channel_track_count, lc - 1))
                };

                let corridor_y = bottom_corridor_y;
                used_corridor_y.insert(corridor_y);
                bottom_corridor_y += 2;

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.x.saturating_sub(1),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point {
                        x: chan_x1,
                        y: y_p,
                    },
                    Point {
                        x: chan_x1,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: y_c,
                    },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.x.saturating_sub(3),
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Right,
                    parent_label_pos,
                    child_label_pos,
                });
            }
        }
    }

    // 7. Placement des tables isolées (sans aucune FK) en grille régulière sous le graphe relié.
    if !isolated.is_empty() {
        let cols_per_row = match isolated.len() {
            1 => 1,
            2..=4 => 2,
            5..=9 => 3,
            _ => 4,
        };
        let iso_gap_x = 6usize;
        let iso_start_y = if connected.is_empty() {
            MARGIN_Y
        } else {
            bottom_corridor_y + 2
        };

        let mut col_widths = vec![0usize; cols_per_row];
        for (idx, &u) in isolated.iter().enumerate() {
            let col = idx % cols_per_row;
            col_widths[col] = col_widths[col].max(dims[u].0);
        }
        let mut col_x = vec![MARGIN_X; cols_per_row];
        for c in 1..cols_per_row {
            col_x[c] = col_x[c - 1] + col_widths[c - 1] + iso_gap_x;
        }

        let mut cur_y = iso_start_y;
        for chunk in isolated.chunks(cols_per_row) {
            let mut row_h = 0usize;
            for (c, &u) in chunk.iter().enumerate() {
                let (w, h, bw, nw, tw, nnw) = dims[u];
                boxes.push(TableBox {
                    table_idx: u,
                    layer: num_layers + c,
                    x: col_x[c],
                    y: cur_y,
                    width: w,
                    height: h,
                    badge_w: bw,
                    name_w: nw,
                    type_w: tw,
                    nn_w: nnw,
                });
                row_h = row_h.max(h);
            }
            cur_y += row_h + V_GAP;
        }
    }

    // 8. Calcul de l'ordre visuel pour `Tab` (gauche → droite, haut → bas) et de la taille totale.
    let mut tab_order: Vec<usize> = boxes.iter().map(|b| b.table_idx).collect();
    let box_pos: HashMap<usize, (usize, usize)> =
        boxes.iter().map(|b| (b.table_idx, (b.x, b.y))).collect();
    tab_order.sort_by_key(|tidx| box_pos[tidx]);

    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for b in &boxes {
        max_x = max_x.max(b.right());
        max_y = max_y.max(b.bottom());
    }
    for e in &edges {
        for p in &e.points {
            max_x = max_x.max(p.x + 1);
            max_y = max_y.max(p.y + 1);
        }
        max_x = max_x
            .max(e.parent_label_pos.x + 5)
            .max(e.child_label_pos.x + 5);
        max_y = max_y
            .max(e.parent_label_pos.y + 1)
            .max(e.child_label_pos.y + 1);
    }

    // Évite l'avertissement sur layer_widths inutilisé lorsque num_layers == 0.
    let _ = &mut layer_widths;

    ErdLayout {
        compact,
        boxes,
        edges,
        tab_order,
        width: max_x + 3,
        height: max_y + 2,
    }
}

pub(super) fn dfs_mark_back_edges(
    u: usize,
    adj: &[Vec<usize>],
    state: &mut [u8],
    back_edges: &mut HashSet<(usize, usize)>,
) {
    state[u] = 1;
    for &v in &adj[u] {
        match state[v] {
            0 => dfs_mark_back_edges(v, adj, state, back_edges),
            1 => {
                back_edges.insert((u, v));
            }
            _ => {}
        }
    }
    state[u] = 2;
}

pub(super) fn layer_positions(nodes: &[usize]) -> HashMap<usize, usize> {
    nodes
        .iter()
        .enumerate()
        .map(|(pos, &u)| (u, pos))
        .collect()
}

pub(super) fn sort_layer_by_barycenter(
    nodes: &mut [usize],
    neighbors: &[Vec<usize>],
    other_pos: &HashMap<usize, usize>,
) {
    let mut scored: Vec<(usize, f64, usize)> = nodes
        .iter()
        .enumerate()
        .map(|(cur_idx, &u)| {
            let mut sum = 0usize;
            let mut count = 0usize;
            for &v in &neighbors[u] {
                if let Some(&p) = other_pos.get(&v) {
                    sum += p;
                    count += 1;
                }
            }
            let bary = if count > 0 {
                sum as f64 / count as f64
            } else {
                cur_idx as f64
            };
            (u, bary, cur_idx)
        })
        .collect();

    scored.sort_by(|a, b| {
        a.1.partial_cmp(&b.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.2.cmp(&b.2))
    });

    for (slot, (u, _, _)) in nodes.iter_mut().zip(scored) {
        *slot = u;
    }
}

pub(super) fn pick_port_y(
    b: &TableBox,
    table: &ErdTable,
    col_name: Option<&str>,
    compact: bool,
    used: &mut HashSet<usize>,
) -> usize {
    if compact || b.height <= 3 {
        return b.y + 1;
    }
    let min_y = b.y + 1;
    let max_y = b.y + b.height - 2;
    let preferred = col_name
        .and_then(|cname| table.columns.iter().position(|c| c.name == cname))
        .map(|idx| (b.y + 3 + idx).clamp(min_y, max_y))
        .unwrap_or((min_y + max_y) / 2);

    if used.insert(preferred) {
        return preferred;
    }
    // Cherche la ligne libre la plus proche à l'intérieur de la boîte.
    for delta in 1..=b.height {
        if preferred + delta <= max_y && used.insert(preferred + delta) {
            return preferred + delta;
        }
        if preferred >= min_y + delta && used.insert(preferred - delta) {
            return preferred - delta;
        }
    }
    preferred
}

pub(super) fn route_self_loop(
    fk_idx: usize,
    fk: &ErdForeignKey,
    table: &ErdTable,
    b: &TableBox,
    compact: bool,
    self_idx: usize,
    used_right_ports: &mut HashMap<usize, HashSet<usize>>,
) -> RoutedEdge {
    let loop_x = b.right() + 5 + 3 * self_idx;

    if !compact && b.height >= 5 {
        let ports = used_right_ports.entry(fk.to_table).or_default();
        let y_start = pick_port_y(b, table, fk.to_cols.first().map(String::as_str), false, ports);
        let mut y_end = pick_port_y(
            b,
            table,
            fk.from_cols.first().map(String::as_str),
            false,
            ports,
        );
        if y_end == y_start {
            let max_y = b.y + b.height - 2;
            y_end = if y_start < max_y {
                y_start + 1
            } else {
                y_start.saturating_sub(1)
            };
        }
        let points = simplify_polyline(vec![
            Point {
                x: b.right(),
                y: y_start,
            },
            Point {
                x: loop_x,
                y: y_start,
            },
            Point {
                x: loop_x,
                y: y_end,
            },
            Point {
                x: b.right(),
                y: y_end,
            },
        ]);
        let parent_label_pos = Point {
            x: b.right() + 1,
            y: y_start.saturating_sub(1),
        };
        let child_label_pos = Point {
            x: b.right() + 1,
            y: if y_end > y_start {
                y_end + 1
            } else {
                y_end.saturating_sub(1)
            },
        };
        return RoutedEdge {
            fk_idx,
            points,
            arrow_dir: ArrowDir::Left,
            parent_label_pos,
            child_label_pos,
        };
    }

    // Mode compact (boîte de hauteur 3) : sort à droite et revient par le dessous.
    let y_start = b.y + 1;
    let y_below = b.bottom() + 1 + self_idx;
    let mid_x = b.x + b.width / 2;
    let points = simplify_polyline(vec![
        Point {
            x: b.right(),
            y: y_start,
        },
        Point {
            x: loop_x,
            y: y_start,
        },
        Point {
            x: loop_x,
            y: y_below,
        },
        Point {
            x: mid_x,
            y: y_below,
        },
        Point {
            x: mid_x,
            y: b.bottom(),
        },
    ]);
    let parent_label_pos = Point {
        x: b.right() + 1,
        y: y_start.saturating_sub(1),
    };
    let child_label_pos = Point {
        x: mid_x + 2,
        y: y_below,
    };
    RoutedEdge {
        fk_idx,
        points,
        arrow_dir: ArrowDir::Up,
        parent_label_pos,
        child_label_pos,
    }
}

pub(super) fn next_channel_track(counts: &mut HashMap<usize, usize>, channel_idx: usize) -> usize {
    let entry = counts.entry(channel_idx).or_insert(0);
    let val = *entry;
    *entry += 1;
    val
}

pub(super) fn pick_channel_x(start: usize, end: usize, track: usize) -> usize {
    let span = end.saturating_sub(start);
    if span == 0 {
        return start;
    }
    let step = 2usize;
    let offset = (track * step) % (span + 1);
    start + offset
}

/// Trouve une ligne horizontale `y` entre `x1` et `x2` ne traversant aucune boîte.
pub(super) fn find_clear_corridor_y(
    boxes: &[TableBox],
    x1: usize,
    x2: usize,
    preferred_y: usize,
    used_corridors: &mut HashSet<usize>,
    bottom_corridor_y: &mut usize,
) -> usize {
    let (min_x, max_x) = if x1 <= x2 { (x1, x2) } else { (x2, x1) };
    let max_box_y = boxes.iter().map(TableBox::bottom).max().unwrap_or(MARGIN_Y);

    let is_clear = |y: usize| -> bool {
        if used_corridors.contains(&y) {
            return false;
        }
        !boxes.iter().any(|b| {
            let horiz_overlap = b.x <= max_x && min_x < b.right();
            let vert_overlap = y >= b.y && y < b.bottom();
            horiz_overlap && vert_overlap
        })
    };

    // Cherche d'abord un couloir libre proche de preferred_y entre 1 et max_box_y.
    let mut best: Option<(usize, usize)> = None;
    for y in 1..=max_box_y {
        if is_clear(y) {
            let dist = y.abs_diff(preferred_y);
            if best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, y));
            }
        }
    }
    if let Some((_, y)) = best {
        used_corridors.insert(y);
        return y;
    }

    let y = *bottom_corridor_y;
    used_corridors.insert(y);
    *bottom_corridor_y += 2;
    y
}

/// Supprime les points consécutifs identiques ou colinéaires superflus.
pub(super) fn simplify_polyline(pts: Vec<Point>) -> Vec<Point> {
    let mut dedup: Vec<Point> = Vec::with_capacity(pts.len());
    for p in pts {
        if dedup.last() != Some(&p) {
            dedup.push(p);
        }
    }
    let mut out: Vec<Point> = Vec::with_capacity(dedup.len());
    for p in dedup {
        while out.len() >= 2 {
            let a = out[out.len() - 2];
            let b = out[out.len() - 1];
            let same_x = a.x == b.x && b.x == p.x;
            let same_y = a.y == b.y && b.y == p.y;
            if same_x || same_y {
                out.pop();
            } else {
                break;
            }
        }
        out.push(p);
    }
    out
}
