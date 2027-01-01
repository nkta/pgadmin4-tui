//! Graphiques temporels du tableau de bord (inspirés du Dashboard de pgAdmin4).
//!
//! Cinq séries issues de `templates/dashboard/default/dashboard_stats.sql` :
//! - Sessions (`session_stats`) : total / actives / inactives (jauges instantanées) ;
//! - Transactions par seconde (`tps_stats`) : total / commits / rollbacks par seconde ;
//! - Tuples entrants (`ti_stats`) : inserts / updates / deletes par seconde ;
//! - Tuples sortants (`to_stats`) : fetched / returned par seconde ;
//! - Lectures de blocs (`bio_stats`) : blocs lus sur disque vs cache par seconde.
//!
//! Les séries cumulatives sont converties en taux par seconde par différence entre
//! deux rafraîchissements consécutifs, avec historique glissant en mémoire.

use std::collections::VecDeque;
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Axis, Block, BorderType, Chart, Dataset, GraphType, Paragraph};

use crate::app::{Node, NodeKind};
use crate::config::Server;
use crate::dashboard::Tab;
use crate::db::QueryResult;
use crate::tabs::ConnKey;

/// Nombre maximal de points conservés dans l'historique glissant en mémoire.
pub const HISTORY_LEN: usize = 60;

/// Noms des graphiques demandés au template `dashboard_stats.sql` de pgAdmin4.
pub const CHART_NAMES: [&str; 5] =
    ["session_stats", "tps_stats", "ti_stats", "to_stats", "bio_stats"];

/// Périmètre des statistiques affichées dans le tableau de bord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChartScope {
    /// Niveau serveur : toutes les bases.
    Server { name: String },
    /// Niveau base : filtré sur l'OID de la base (comme pgAdmin4).
    Database { name: String, oid: u32 },
}

impl ChartScope {
    /// OID de base à passer au paramètre `did` des templates SQL (`None` au niveau serveur).
    pub fn did(&self) -> Option<u32> {
        match self {
            ChartScope::Server { .. } => None,
            ChartScope::Database { oid, .. } => Some(*oid),
        }
    }

    /// Libellé court du périmètre pour les titres du tableau de bord.
    pub fn badge(&self) -> String {
        match self {
            ChartScope::Server { name } => format!("serveur {name}"),
            ChartScope::Database { name, .. } => format!("base {name}"),
        }
    }
}

/// Compteurs bruts renvoyés par `dashboard_stats.sql` à un instant donné.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RawMetrics {
    // session_stats (jauges instantanées)
    pub sessions_total: f64,
    pub sessions_active: f64,
    pub sessions_idle: f64,

    // tps_stats (compteurs cumulatifs)
    pub xact_total: f64,
    pub xact_commits: f64,
    pub xact_rollbacks: f64,

    // ti_stats (compteurs cumulatifs)
    pub tup_inserted: f64,
    pub tup_updated: f64,
    pub tup_deleted: f64,

    // to_stats (compteurs cumulatifs)
    pub tup_fetched: f64,
    pub tup_returned: f64,

    // bio_stats (compteurs cumulatifs)
    pub blks_read: f64,
    pub blks_hit: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SessionsPoint {
    pub total: f64,
    pub active: f64,
    pub idle: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TpsPoint {
    pub transactions: f64,
    pub commits: f64,
    pub rollbacks: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TuplesInPoint {
    pub inserts: f64,
    pub updates: f64,
    pub deletes: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TuplesOutPoint {
    pub fetched: f64,
    pub returned: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BlockIoPoint {
    pub reads: f64,
    pub hits: f64,
}

impl TuplesInPoint {
    pub fn total(self) -> f64 {
        self.inserts + self.updates + self.deletes
    }
}

impl TuplesOutPoint {
    pub fn total(self) -> f64 {
        self.fetched + self.returned
    }
}

impl BlockIoPoint {
    pub fn total(self) -> f64 {
        self.reads + self.hits
    }

    /// Pourcentage de lectures servies depuis le cache sur l'intervalle (ou `None` si aucun bloc).
    pub fn cache_hit_pct(self) -> Option<f64> {
        let total = self.total();
        (total > 0.0).then_some(100.0 * self.hits / total)
    }
}

/// État et historique glissant des 5 graphiques du tableau de bord.
pub struct DashboardCharts {
    /// Affiche ou masque la bande de graphiques (touche `g` dans le tableau de bord).
    pub visible: bool,
    /// Périmètre courant (serveur ou base).
    pub scope: Option<ChartScope>,
    capacity: usize,
    prev: Option<(RawMetrics, Instant)>,
    pub latest_raw: Option<RawMetrics>,
    pub sessions: VecDeque<SessionsPoint>,
    pub tps: VecDeque<TpsPoint>,
    pub tuples_in: VecDeque<TuplesInPoint>,
    pub tuples_out: VecDeque<TuplesOutPoint>,
    pub block_io: VecDeque<BlockIoPoint>,
}

impl Default for DashboardCharts {
    fn default() -> Self {
        Self::with_capacity(HISTORY_LEN)
    }
}

impl DashboardCharts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            visible: true,
            scope: None,
            capacity: cap,
            prev: None,
            latest_raw: None,
            sessions: VecDeque::with_capacity(cap),
            tps: VecDeque::with_capacity(cap),
            tuples_in: VecDeque::with_capacity(cap),
            tuples_out: VecDeque::with_capacity(cap),
            block_io: VecDeque::with_capacity(cap),
        }
    }

    /// Bascule l'affichage des graphiques (`g`) et renvoie le message de barre d'état.
    pub fn toggle_visible(&mut self) -> String {
        self.visible = !self.visible;
        if self.visible {
            "Graphiques du tableau de bord affichés.".into()
        } else {
            "Graphiques du tableau de bord masqués (g pour réafficher).".into()
        }
    }

    /// Change le périmètre et vide l'historique s'il diffère.
    pub fn set_scope(&mut self, scope: Option<ChartScope>) {
        if self.scope != scope {
            self.scope = scope;
            self.reset();
        }
    }

    /// Vide l'historique et la mesure de référence (changement de serveur ou de base).
    /// Conserve la préférence d'affichage (`visible`) et le périmètre courant.
    pub fn reset(&mut self) {
        self.prev = None;
        self.latest_raw = None;
        self.sessions.clear();
        self.tps.clear();
        self.tuples_in.clear();
        self.tuples_out.clear();
        self.block_io.clear();
    }

    /// Enregistre une nouvelle mesure brute horodatée et met à jour les séries glissantes.
    ///
    /// - Les sessions sont des jauges instantanées : ajoutées dès le premier point.
    /// - Les compteurs cumulatifs (TPS, tuples in/out, block I/O) sont convertis en taux/s
    ///   à partir du deuxième point (`dt > 0`). Si un compteur a diminué (remise à zéro via
    ///   `pg_stat_reset()` ou redémarrage), le taux est borné à `0.0`.
    pub fn record(&mut self, raw: RawMetrics, at: Instant) {
        push_bounded(
            &mut self.sessions,
            self.capacity,
            SessionsPoint {
                total: raw.sessions_total.max(0.0),
                active: raw.sessions_active.max(0.0),
                idle: raw.sessions_idle.max(0.0),
            },
        );

        if let Some((prev_raw, prev_at)) = self.prev {
            let dt = at.saturating_duration_since(prev_at).as_secs_f64();
            if dt > 0.0 {
                let rate = |p: f64, c: f64| compute_rate(Some(p), c, dt).unwrap_or(0.0);

                push_bounded(
                    &mut self.tps,
                    self.capacity,
                    TpsPoint {
                        transactions: rate(prev_raw.xact_total, raw.xact_total),
                        commits: rate(prev_raw.xact_commits, raw.xact_commits),
                        rollbacks: rate(prev_raw.xact_rollbacks, raw.xact_rollbacks),
                    },
                );
                push_bounded(
                    &mut self.tuples_in,
                    self.capacity,
                    TuplesInPoint {
                        inserts: rate(prev_raw.tup_inserted, raw.tup_inserted),
                        updates: rate(prev_raw.tup_updated, raw.tup_updated),
                        deletes: rate(prev_raw.tup_deleted, raw.tup_deleted),
                    },
                );
                push_bounded(
                    &mut self.tuples_out,
                    self.capacity,
                    TuplesOutPoint {
                        fetched: rate(prev_raw.tup_fetched, raw.tup_fetched),
                        returned: rate(prev_raw.tup_returned, raw.tup_returned),
                    },
                );
                push_bounded(
                    &mut self.block_io,
                    self.capacity,
                    BlockIoPoint {
                        reads: rate(prev_raw.blks_read, raw.blks_read),
                        hits: rate(prev_raw.blks_hit, raw.blks_hit),
                    },
                );
                self.prev = Some((raw, at));
            }
        } else {
            self.prev = Some((raw, at));
        }
        self.latest_raw = Some(raw);
    }

    pub fn last_sessions(&self) -> Option<SessionsPoint> {
        self.sessions.back().copied()
    }

    pub fn last_tps(&self) -> Option<TpsPoint> {
        self.tps.back().copied()
    }

    pub fn last_tuples_in(&self) -> Option<TuplesInPoint> {
        self.tuples_in.back().copied()
    }

    pub fn last_tuples_out(&self) -> Option<TuplesOutPoint> {
        self.tuples_out.back().copied()
    }

    pub fn last_block_io(&self) -> Option<BlockIoPoint> {
        self.block_io.back().copied()
    }

    /// Ligne de résumé synthétique affichée en haut du tableau de bord.
    pub fn summary(&self) -> String {
        let Some(raw) = &self.latest_raw else {
            return "Chargement…".into();
        };
        let hit_pct = if raw.blks_hit + raw.blks_read > 0.0 {
            100.0 * raw.blks_hit / (raw.blks_hit + raw.blks_read)
        } else {
            100.0
        };
        let tps = self
            .last_tps()
            .map_or_else(|| "…".into(), |p| format!("{}/s", format_rate(p.transactions)));
        let ti = self
            .last_tuples_in()
            .map_or_else(|| "…".into(), |p| format!("{}/s", format_rate(p.total())));
        let to = self
            .last_tuples_out()
            .map_or_else(|| "…".into(), |p| format!("{}/s", format_rate(p.total())));
        format!(
            "Sessions {} (act {}, inact {})   TPS {}   Tuples in {} · out {}   Cache {:.1} %",
            format_count(raw.sessions_total),
            format_count(raw.sessions_active),
            format_count(raw.sessions_idle),
            tps,
            ti,
            to,
            hit_pct
        )
    }
}

// ---------- Logique pure ----------

/// Calcule un taux par seconde entre deux mesures d'un compteur cumulatif.
///
/// - Renvoie `None` pour le premier point (`prev == None`) ou si `dt_secs <= 0.0`
///   ou une valeur n'est pas finie.
/// - Renvoie `Some(0.0)` si le compteur a diminué (`current < prev`, par exemple après
///   `pg_stat_reset()` ou redémarrage du serveur).
/// - Renvoie `Some((current - prev) / dt_secs)` dans le cas nominal.
pub fn compute_rate(prev: Option<f64>, current: f64, dt_secs: f64) -> Option<f64> {
    let prev = prev?;
    if !dt_secs.is_finite() || dt_secs <= 0.0 || !prev.is_finite() || !current.is_finite() {
        return None;
    }
    if current < prev {
        return Some(0.0);
    }
    Some((current - prev) / dt_secs)
}

fn push_bounded<T>(buf: &mut VecDeque<T>, capacity: usize, item: T) {
    if buf.len() >= capacity {
        buf.pop_front();
    }
    buf.push_back(item);
}

/// Parse les lignes `(chart_name, chart_data JSON)` renvoyées par `dashboard_stats.sql`.
pub fn parse_raw_metrics(res: &QueryResult) -> RawMetrics {
    let mut m = RawMetrics::default();
    for row in &res.rows {
        let (Some(Some(name)), Some(Some(data))) = (row.first(), row.get(1)) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        let get = |k: &str| match &json[k] {
            serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
            serde_json::Value::String(t) => t.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        };
        match name.as_str() {
            "session_stats" => {
                m.sessions_total = get("Total");
                m.sessions_active = get("Active");
                m.sessions_idle = get("Idle");
            }
            "tps_stats" => {
                m.xact_total = get("Transactions");
                m.xact_commits = get("Commits");
                m.xact_rollbacks = get("Rollbacks");
            }
            "ti_stats" => {
                m.tup_inserted = get("Inserts");
                m.tup_updated = get("Updates");
                m.tup_deleted = get("Deletes");
            }
            "to_stats" => {
                m.tup_fetched = get("Fetched");
                m.tup_returned = get("Returned");
            }
            "bio_stats" => {
                m.blks_read = get("Reads");
                m.blks_hit = get("Hits");
            }
            _ => {}
        }
    }
    m
}

/// Détermine la connexion `(serveur, base)` et le périmètre du tableau de bord
/// à partir du nœud sélectionné dans l'arbre (ou de la connexion courante en repli).
///
/// - Nœud base (ou objet à l'intérieur d'une base dont l'OID est connu) → filtré sur cette base.
/// - Nœud serveur (ou rôle serveur) → toutes les bases du serveur.
pub fn resolve_dashboard_target(
    nodes: &[Node],
    selected: usize,
    servers: &[Server],
    fallback_current: Option<&ConnKey>,
) -> Option<(ConnKey, ChartScope)> {
    if let Some(node) = nodes.get(selected)
        && let Some(server) = servers.get(node.server)
    {
        if node.kind == NodeKind::Database {
            let db = node.label.clone();
            let scope = match node.oid {
                Some(oid) => ChartScope::Database { name: db.clone(), oid },
                None => ChartScope::Server { name: server.name.clone() },
            };
            return Some(((node.server, db), scope));
        }
        if let Some(db) = &node.db {
            let oid = find_database_oid(nodes, node.server, db);
            let scope = match oid {
                Some(oid) => ChartScope::Database { name: db.clone(), oid },
                None => ChartScope::Server { name: server.name.clone() },
            };
            return Some(((node.server, db.clone()), scope));
        }
        return Some((
            (node.server, server.dbname.clone()),
            ChartScope::Server { name: server.name.clone() },
        ));
    }

    let (srv, db) = fallback_current?;
    let server = servers.get(*srv)?;
    let scope = match find_database_oid(nodes, *srv, db) {
        Some(oid) => ChartScope::Database { name: db.clone(), oid },
        None => ChartScope::Server { name: server.name.clone() },
    };
    Some(((*srv, db.clone()), scope))
}

fn find_database_oid(nodes: &[Node], server: usize, db: &str) -> Option<u32> {
    nodes
        .iter()
        .find(|n| n.kind == NodeKind::Database && n.server == server && n.label == db)
        .and_then(|n| n.oid)
}

/// Formate un compteur entier (ex. sessions) de façon compacte.
pub fn format_count(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "0".into();
    }
    if v < 1_000.0 {
        format!("{:.0}", v)
    } else if v < 1_000_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else {
        format!("{:.1}M", v / 1_000_000.0)
    }
}

/// Formate un taux par seconde de façon compacte (`0`, `2.5`, `42`, `1.2k`, `3.4M`).
pub fn format_rate(v: f64) -> String {
    if !v.is_finite() || v < 0.05 {
        return "0".into();
    }
    if v < 10.0 {
        format!("{v:.1}")
    } else if v < 1_000.0 {
        format!("{v:.0}")
    } else if v < 1_000_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else {
        format!("{:.1}M", v / 1_000_000.0)
    }
}

/// Construit la ligne d'aide contextuelle du tableau de bord (actions session + touche `g`),
/// adaptée à la largeur disponible pour éviter toute troncature sur un terminal 80 colonnes.
pub fn dashboard_hint_line(tab: Tab, charts_visible: bool, width: u16) -> String {
    let toggle_full =
        if charts_visible { "g : masquer graphiques" } else { "g : afficher graphiques" };
    match crate::sessions::dashboard_hint(tab) {
        Some(sess) => {
            let full = format!("{sess} · {toggle_full}");
            if full.chars().count() <= width as usize {
                full
            } else {
                let toggle_short = if charts_visible { "g : masquer" } else { "g : graph." };
                format!("{toggle_short} · Entrée : détail · K : annuler · X : terminer")
            }
        }
        None => toggle_full.into(),
    }
}

// ---------- Affichage ratatui ----------

/// Dessine l'en-tête du tableau de bord (ligne de résumé, ligne d'aide, et bande de graphiques
/// si `charts.visible` est vrai) puis renvoie la zone restante pour le tableau de données.
pub fn draw_dashboard_header(
    f: &mut Frame,
    charts: &DashboardCharts,
    tab: Tab,
    area: Rect,
) -> Rect {
    if area.height < 3 {
        return area;
    }

    let [summary_area, rest] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(area);

    let summary_lines = vec![
        Line::from(Span::styled(charts.summary(), Style::default().fg(Color::Green))),
        Line::from(Span::styled(
            dashboard_hint_line(tab, charts.visible, summary_area.width),
            Style::default().fg(Color::DarkGray),
        )),
    ];
    f.render_widget(Paragraph::new(summary_lines), summary_area);

    if !charts.visible {
        return rest;
    }

    // Hauteur adaptée à l'espace disponible afin de toujours garder de la place pour la grille.
    let charts_height = choose_charts_height(rest.height);
    if charts_height == 0 {
        return rest;
    }

    let [charts_area, table_area] =
        Layout::vertical([Constraint::Length(charts_height), Constraint::Min(1)]).areas(rest);
    draw_charts_strip(f, charts, charts_area);
    table_area
}

/// Choisit la hauteur de la bande de graphiques selon la hauteur restante sous le résumé.
///
/// - >= 22 lignes : 2 rangées de 6 lignes (12 lignes) → laisse au moins 10 lignes à la grille ;
/// - 16..=21 lignes : 2 rangées de 5 lignes (10 lignes) → laisse 6..11 lignes à la grille ;
/// - 12..=15 lignes : 2 rangées de 4 lignes (8 lignes) → laisse 4..7 lignes à la grille ;
/// - 8..=11 lignes : 1 rangée compacte de 4 lignes ;
/// - < 8 lignes : trop étroit pour dessiner des graphiques lisibles.
fn choose_charts_height(available_height: u16) -> u16 {
    if available_height >= 22 {
        12
    } else if available_height >= 16 {
        10
    } else if available_height >= 12 {
        8
    } else if available_height >= 8 {
        4
    } else {
        0
    }
}

fn draw_charts_strip(f: &mut Frame, charts: &DashboardCharts, area: Rect) {
    if area.height >= 8 {
        // Disposition inspirée de pgAdmin4 : 2 graphiques en haut, 3 en bas.
        let [row1, row2] =
            Layout::vertical([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).areas(area);
        let [c_sess, c_tps] =
            Layout::horizontal([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).areas(row1);
        let [c_ti, c_to, c_bio] = Layout::horizontal([
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
        ])
        .areas(row2);

        draw_sessions_chart(f, charts, c_sess);
        draw_tps_chart(f, charts, c_tps);
        draw_tuples_in_chart(f, charts, c_ti);
        draw_tuples_out_chart(f, charts, c_to);
        draw_block_io_chart(f, charts, c_bio);
    } else {
        // Terminal très court : 1 seule rangée compacte avec les 5 graphiques côte à côte.
        let [c_sess, c_tps, c_ti, c_to, c_bio] = Layout::horizontal([
            Constraint::Ratio(1, 5),
            Constraint::Ratio(1, 5),
            Constraint::Ratio(1, 5),
            Constraint::Ratio(1, 5),
            Constraint::Ratio(1, 5),
        ])
        .areas(area);

        draw_sessions_chart(f, charts, c_sess);
        draw_tps_chart(f, charts, c_tps);
        draw_tuples_in_chart(f, charts, c_ti);
        draw_tuples_out_chart(f, charts, c_to);
        draw_block_io_chart(f, charts, c_bio);
    }
}

fn draw_sessions_chart(f: &mut Frame, charts: &DashboardCharts, area: Rect) {
    let scope_tag = match &charts.scope {
        Some(ChartScope::Database { name, .. }) => format!(" ({name})"),
        _ => String::new(),
    };
    let current = charts.last_sessions().map_or_else(|| "…".into(), |p| format_count(p.total));
    let title = Line::from(vec![
        Span::styled(
            format!(" Sessions{scope_tag} "),
            Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{current} "),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
    ]);

    let bottom = match charts.last_sessions() {
        Some(p) => Line::from(vec![
            Span::styled(
                format!(" tot {} ", format_count(p.total)),
                Style::default().fg(Color::Cyan),
            ),
            Span::styled(
                format!("act {} ", format_count(p.active)),
                Style::default().fg(Color::Green),
            ),
            Span::styled(
                format!("inact {} ", format_count(p.idle)),
                Style::default().fg(Color::Yellow),
            ),
        ]),
        None => {
            Line::from(Span::styled(" tot · act · inact ", Style::default().fg(Color::DarkGray)))
        }
    };

    let total = aligned_points(charts.sessions.iter().map(|p| p.total), charts.capacity);
    let active = aligned_points(charts.sessions.iter().map(|p| p.active), charts.capacity);
    let idle = aligned_points(charts.sessions.iter().map(|p| p.idle), charts.capacity);
    let max_y = max_of(&[&total, &active, &idle]);

    render_series_chart(
        f,
        area,
        title,
        bottom,
        charts.capacity,
        max_y,
        charts.sessions.is_empty(),
        &[(&total, Color::Cyan), (&idle, Color::Yellow), (&active, Color::Green)],
    );
}

fn draw_tps_chart(f: &mut Frame, charts: &DashboardCharts, area: Rect) {
    let current = charts
        .last_tps()
        .map_or_else(|| "…".into(), |p| format!("{}/s", format_rate(p.transactions)));
    let title = Line::from(vec![
        Span::styled(" TPS ", Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("{current} "),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
    ]);

    let bottom = match charts.last_tps() {
        Some(p) => Line::from(vec![
            Span::styled(
                format!(" com {} ", format_rate(p.commits)),
                Style::default().fg(Color::Green),
            ),
            Span::styled(
                format!("rbk {} ", format_rate(p.rollbacks)),
                Style::default().fg(Color::Red),
            ),
        ]),
        None => Line::from(Span::styled(" com · rbk ", Style::default().fg(Color::DarkGray))),
    };

    let total = aligned_points(charts.tps.iter().map(|p| p.transactions), charts.capacity);
    let commits = aligned_points(charts.tps.iter().map(|p| p.commits), charts.capacity);
    let rollbacks = aligned_points(charts.tps.iter().map(|p| p.rollbacks), charts.capacity);
    let max_y = max_of(&[&total, &commits, &rollbacks]);

    render_series_chart(
        f,
        area,
        title,
        bottom,
        charts.capacity,
        max_y,
        charts.tps.is_empty(),
        &[(&total, Color::Cyan), (&commits, Color::Green), (&rollbacks, Color::Red)],
    );
}

fn draw_tuples_in_chart(f: &mut Frame, charts: &DashboardCharts, area: Rect) {
    let current = charts
        .last_tuples_in()
        .map_or_else(|| "…".into(), |p| format!("{}/s", format_rate(p.total())));
    let title = Line::from(vec![
        Span::styled(" Tuples in ", Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("{current} "),
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ),
    ]);

    let bottom = match charts.last_tuples_in() {
        Some(p) => Line::from(vec![
            Span::styled(
                format!(" ins {} ", format_rate(p.inserts)),
                Style::default().fg(Color::Green),
            ),
            Span::styled(
                format!("upd {} ", format_rate(p.updates)),
                Style::default().fg(Color::Yellow),
            ),
            Span::styled(
                format!("del {} ", format_rate(p.deletes)),
                Style::default().fg(Color::Red),
            ),
        ]),
        None => Line::from(Span::styled(" ins · upd · del ", Style::default().fg(Color::DarkGray))),
    };

    let inserts = aligned_points(charts.tuples_in.iter().map(|p| p.inserts), charts.capacity);
    let updates = aligned_points(charts.tuples_in.iter().map(|p| p.updates), charts.capacity);
    let deletes = aligned_points(charts.tuples_in.iter().map(|p| p.deletes), charts.capacity);
    let max_y = max_of(&[&inserts, &updates, &deletes]);

    render_series_chart(
        f,
        area,
        title,
        bottom,
        charts.capacity,
        max_y,
        charts.tuples_in.is_empty(),
        &[(&inserts, Color::Green), (&updates, Color::Yellow), (&deletes, Color::Red)],
    );
}

fn draw_tuples_out_chart(f: &mut Frame, charts: &DashboardCharts, area: Rect) {
    let current = charts
        .last_tuples_out()
        .map_or_else(|| "…".into(), |p| format!("{}/s", format_rate(p.total())));
    let title = Line::from(vec![
        Span::styled(
            " Tuples out ",
            Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{current} "),
            Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD),
        ),
    ]);

    let bottom = match charts.last_tuples_out() {
        Some(p) => Line::from(vec![
            Span::styled(
                format!(" fet {} ", format_rate(p.fetched)),
                Style::default().fg(Color::Cyan),
            ),
            Span::styled(
                format!("ret {} ", format_rate(p.returned)),
                Style::default().fg(Color::Magenta),
            ),
        ]),
        None => Line::from(Span::styled(" fet · ret ", Style::default().fg(Color::DarkGray))),
    };

    let fetched = aligned_points(charts.tuples_out.iter().map(|p| p.fetched), charts.capacity);
    let returned = aligned_points(charts.tuples_out.iter().map(|p| p.returned), charts.capacity);
    let max_y = max_of(&[&fetched, &returned]);

    render_series_chart(
        f,
        area,
        title,
        bottom,
        charts.capacity,
        max_y,
        charts.tuples_out.is_empty(),
        &[(&returned, Color::Magenta), (&fetched, Color::Cyan)],
    );
}

fn draw_block_io_chart(f: &mut Frame, charts: &DashboardCharts, area: Rect) {
    let current = match charts.last_block_io() {
        Some(p) => {
            let rate = format!("{}/s", format_rate(p.total()));
            if area.width >= 26
                && let Some(pct) = p.cache_hit_pct()
            {
                format!("{rate} ({pct:.0}%)")
            } else {
                rate
            }
        }
        None => "…".into(),
    };
    let title = Line::from(vec![
        Span::styled(" Block I/O ", Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("{current} "),
            Style::default().fg(Color::LightGreen).add_modifier(Modifier::BOLD),
        ),
    ]);

    let bottom = match charts.last_block_io() {
        Some(p) => Line::from(vec![
            Span::styled(
                format!(" cache {} ", format_rate(p.hits)),
                Style::default().fg(Color::Green),
            ),
            Span::styled(
                format!("disq {} ", format_rate(p.reads)),
                Style::default().fg(Color::LightRed),
            ),
        ]),
        None => Line::from(Span::styled(" cache · disq ", Style::default().fg(Color::DarkGray))),
    };

    let hits = aligned_points(charts.block_io.iter().map(|p| p.hits), charts.capacity);
    let reads = aligned_points(charts.block_io.iter().map(|p| p.reads), charts.capacity);
    let max_y = max_of(&[&hits, &reads]);

    render_series_chart(
        f,
        area,
        title,
        bottom,
        charts.capacity,
        max_y,
        charts.block_io.is_empty(),
        &[(&hits, Color::Green), (&reads, Color::LightRed)],
    );
}

#[allow(clippy::too_many_arguments)]
fn render_series_chart(
    f: &mut Frame,
    area: Rect,
    title: Line<'static>,
    bottom: Line<'static>,
    capacity: usize,
    max_y: f64,
    waiting: bool,
    series: &[(&[(f64, f64)], Color)],
) {
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(Color::DarkGray))
        .title_top(title)
        .title_bottom(bottom);

    if waiting {
        let p = Paragraph::new(Span::styled("En attente…", Style::default().fg(Color::DarkGray)))
            .alignment(Alignment::Center)
            .block(block);
        f.render_widget(p, area);
        return;
    }

    let x_max = (capacity.saturating_sub(1)).max(1) as f64;
    let y_max = (max_y * 1.1).max(1.0);

    let datasets: Vec<Dataset> = series
        .iter()
        .map(|(pts, color)| {
            Dataset::default()
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(*color))
                .data(pts)
        })
        .collect();

    let chart = Chart::new(datasets)
        .block(block)
        .legend_position(None)
        .x_axis(Axis::default().bounds([0.0, x_max]))
        .y_axis(Axis::default().bounds([0.0, y_max]));
    f.render_widget(chart, area);
}

/// Aligne les points à droite sur `[0, capacity - 1]` (le plus récent tout à droite).
/// Si la série ne contient qu'un point, ajoute un micro-segment pour qu'il reste visible en `Line`.
fn aligned_points<I>(iter: I, capacity: usize) -> Vec<(f64, f64)>
where
    I: ExactSizeIterator<Item = f64>,
{
    let n = iter.len();
    if n == 0 {
        return Vec::new();
    }
    let start_x = capacity.saturating_sub(n);
    let mut pts: Vec<(f64, f64)> =
        iter.enumerate().map(|(i, y)| ((start_x + i) as f64, y.max(0.0))).collect();
    if pts.len() == 1 {
        let (x, y) = pts[0];
        pts.insert(0, ((x - 0.5).max(0.0), y));
    }
    pts
}

fn max_of(series: &[&[(f64, f64)]]) -> f64 {
    series.iter().flat_map(|pts| pts.iter().map(|(_, y)| *y)).fold(0.0_f64, f64::max)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::templates::Templates;
    use crate::tls::SslMode;

    fn sample_raw(base: f64) -> RawMetrics {
        RawMetrics {
            sessions_total: 5.0 + base,
            sessions_active: 2.0,
            sessions_idle: 3.0 + base,
            xact_total: 100.0 + base * 20.0,
            xact_commits: 90.0 + base * 18.0,
            xact_rollbacks: 10.0 + base * 2.0,
            tup_inserted: 1000.0 + base * 40.0,
            tup_updated: 500.0 + base * 10.0,
            tup_deleted: 200.0 + base * 4.0,
            tup_fetched: 4000.0 + base * 200.0,
            tup_returned: 8000.0 + base * 600.0,
            blks_read: 50.0 + base * 6.0,
            blks_hit: 950.0 + base * 194.0,
        }
    }

    fn make_server(name: &str, dbname: &str) -> Server {
        Server {
            group: None,
            name: name.into(),
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            password: None,
            dbname: dbname.into(),
            sslmode: SslMode::Prefer,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        }
    }

    fn make_node(
        kind: NodeKind,
        label: &str,
        server: usize,
        db: Option<&str>,
        oid: Option<u32>,
    ) -> Node {
        Node {
            kind,
            label: label.into(),
            depth: 0,
            expanded: false,
            server,
            db: db.map(str::to_string),
            schema: None,
            table: None,
            oid,
        }
    }

    #[test]
    fn compute_rate_first_point_returns_none() {
        assert_eq!(compute_rate(None, 42.0, 2.0), None);
    }

    #[test]
    fn compute_rate_normal_difference() {
        let r = compute_rate(Some(100.0), 130.0, 2.0).unwrap();
        assert!((r - 15.0).abs() < 1e-9);
    }

    #[test]
    fn compute_rate_unchanged_counter_returns_zero() {
        let r = compute_rate(Some(500.0), 500.0, 2.0).unwrap();
        assert_eq!(r, 0.0);
    }

    #[test]
    fn compute_rate_counter_reset_clamps_to_zero() {
        // Simule pg_stat_reset() ou un redémarrage du serveur.
        let r = compute_rate(Some(10_000.0), 12.0, 2.0).unwrap();
        assert_eq!(r, 0.0);
    }

    #[test]
    fn compute_rate_invalid_dt_or_nan_returns_none() {
        assert_eq!(compute_rate(Some(10.0), 20.0, 0.0), None);
        assert_eq!(compute_rate(Some(10.0), 20.0, -1.0), None);
        assert_eq!(compute_rate(Some(10.0), 20.0, f64::NAN), None);
        assert_eq!(compute_rate(Some(f64::NAN), 20.0, 2.0), None);
        assert_eq!(compute_rate(Some(10.0), f64::INFINITY, 2.0), None);
    }

    #[test]
    fn record_first_point_sets_sessions_only_then_rates_on_second() {
        let mut charts = DashboardCharts::with_capacity(60);
        let t0 = Instant::now();

        charts.record(sample_raw(0.0), t0);
        assert_eq!(charts.sessions.len(), 1);
        assert_eq!(charts.last_sessions().unwrap().total, 5.0);
        assert!(charts.tps.is_empty());
        assert!(charts.tuples_in.is_empty());
        assert!(charts.tuples_out.is_empty());
        assert!(charts.block_io.is_empty());

        let t1 = t0 + Duration::from_secs(2);
        charts.record(sample_raw(1.0), t1);
        assert_eq!(charts.sessions.len(), 2);
        assert_eq!(charts.tps.len(), 1);
        assert_eq!(charts.tuples_in.len(), 1);
        assert_eq!(charts.tuples_out.len(), 1);
        assert_eq!(charts.block_io.len(), 1);

        let tps = charts.last_tps().unwrap();
        assert!((tps.transactions - 10.0).abs() < 1e-9);
        assert!((tps.commits - 9.0).abs() < 1e-9);
        assert!((tps.rollbacks - 1.0).abs() < 1e-9);

        let ti = charts.last_tuples_in().unwrap();
        assert!((ti.inserts - 20.0).abs() < 1e-9);
        assert!((ti.updates - 5.0).abs() < 1e-9);
        assert!((ti.deletes - 2.0).abs() < 1e-9);

        let to = charts.last_tuples_out().unwrap();
        assert!((to.fetched - 100.0).abs() < 1e-9);
        assert!((to.returned - 300.0).abs() < 1e-9);

        let bio = charts.last_block_io().unwrap();
        assert!((bio.reads - 3.0).abs() < 1e-9);
        assert!((bio.hits - 97.0).abs() < 1e-9);
        assert!((bio.cache_hit_pct().unwrap() - 97.0).abs() < 1e-9);
    }

    #[test]
    fn record_handles_counter_reset_and_recovers_on_next_tick() {
        let mut charts = DashboardCharts::with_capacity(60);
        let t0 = Instant::now();

        charts.record(sample_raw(10.0), t0);
        // Remise à zéro des compteurs (tous redescendent sous la valeur précédente).
        let after_reset = RawMetrics {
            sessions_total: 3.0,
            sessions_active: 1.0,
            sessions_idle: 2.0,
            xact_total: 5.0,
            xact_commits: 5.0,
            xact_rollbacks: 0.0,
            tup_inserted: 10.0,
            tup_updated: 0.0,
            tup_deleted: 0.0,
            tup_fetched: 20.0,
            tup_returned: 40.0,
            blks_read: 1.0,
            blks_hit: 19.0,
        };
        charts.record(after_reset, t0 + Duration::from_secs(2));
        assert_eq!(charts.last_tps().unwrap().transactions, 0.0);
        assert_eq!(charts.last_tuples_in().unwrap().inserts, 0.0);
        assert_eq!(charts.last_tuples_out().unwrap().returned, 0.0);
        assert_eq!(charts.last_block_io().unwrap().hits, 0.0);

        // Mesure suivante : les taux repartent proprement depuis les nouveaux compteurs.
        let next = RawMetrics {
            xact_total: 25.0,
            xact_commits: 23.0,
            xact_rollbacks: 2.0,
            tup_inserted: 50.0,
            tup_fetched: 120.0,
            blks_hit: 219.0,
            ..after_reset
        };
        charts.record(next, t0 + Duration::from_secs(4));
        assert!((charts.last_tps().unwrap().transactions - 10.0).abs() < 1e-9);
        assert!((charts.last_tuples_in().unwrap().inserts - 20.0).abs() < 1e-9);
        assert!((charts.last_tuples_out().unwrap().fetched - 50.0).abs() < 1e-9);
        assert!((charts.last_block_io().unwrap().hits - 100.0).abs() < 1e-9);
    }

    #[test]
    fn record_zero_dt_does_not_push_rate_or_produce_nan() {
        let mut charts = DashboardCharts::with_capacity(60);
        let t0 = Instant::now();
        charts.record(sample_raw(0.0), t0);
        charts.record(sample_raw(5.0), t0);
        assert!(charts.tps.is_empty());
        assert_eq!(charts.sessions.len(), 2);
    }

    #[test]
    fn sliding_window_caps_at_capacity() {
        let mut charts = DashboardCharts::with_capacity(5);
        let t0 = Instant::now();
        for i in 0..10 {
            charts.record(sample_raw(i as f64), t0 + Duration::from_secs(i * 2));
        }
        assert_eq!(charts.sessions.len(), 5);
        assert_eq!(charts.tps.len(), 5);
        assert_eq!(charts.tuples_in.len(), 5);
        assert_eq!(charts.tuples_out.len(), 5);
        assert_eq!(charts.block_io.len(), 5);
        // La plus ancienne session restante doit correspondre à i=5 (5 + 5 = 10).
        assert_eq!(charts.sessions.front().unwrap().total, 10.0);
        assert_eq!(charts.sessions.back().unwrap().total, 14.0);
    }

    #[test]
    fn parse_raw_metrics_reads_all_five_charts_and_handles_strings_and_nulls() {
        let res = QueryResult {
            columns: vec!["chart_name".into(), "chart_data".into()],
            rows: vec![
                vec![
                    Some("session_stats".into()),
                    Some(r#"{"Total": 6, "Active": 2, "Idle": 4}"#.into()),
                ],
                vec![
                    Some("tps_stats".into()),
                    Some(r#"{"Transactions": "1234", "Commits": 1200, "Rollbacks": 34}"#.into()),
                ],
                vec![
                    Some("ti_stats".into()),
                    Some(r#"{"Inserts": 100, "Updates": null, "Deletes": "12"}"#.into()),
                ],
                vec![Some("to_stats".into()), Some(r#"{"Fetched": 500, "Returned": 2500}"#.into())],
                vec![Some("bio_stats".into()), Some(r#"{"Reads": 42, "Hits": 9958}"#.into())],
            ],
            ..Default::default()
        };
        let m = parse_raw_metrics(&res);
        assert_eq!(m.sessions_total, 6.0);
        assert_eq!(m.sessions_active, 2.0);
        assert_eq!(m.sessions_idle, 4.0);
        assert_eq!(m.xact_total, 1234.0);
        assert_eq!(m.xact_commits, 1200.0);
        assert_eq!(m.xact_rollbacks, 34.0);
        assert_eq!(m.tup_inserted, 100.0);
        assert_eq!(m.tup_updated, 0.0);
        assert_eq!(m.tup_deleted, 12.0);
        assert_eq!(m.tup_fetched, 500.0);
        assert_eq!(m.tup_returned, 2500.0);
        assert_eq!(m.blks_read, 42.0);
        assert_eq!(m.blks_hit, 9958.0);
    }

    #[test]
    fn resolve_scope_server_vs_database_and_descendant() {
        let servers = vec![make_server("local", "postgres")];
        let nodes = vec![
            make_node(NodeKind::Server, "local", 0, None, None),
            make_node(NodeKind::Database, "demo", 0, Some("demo"), Some(16384)),
            make_node(NodeKind::Table, "clients", 0, Some("demo"), Some(20001)),
        ];

        let (key_srv, scope_srv) = resolve_dashboard_target(&nodes, 0, &servers, None).unwrap();
        assert_eq!(key_srv, (0, "postgres".into()));
        assert_eq!(scope_srv, ChartScope::Server { name: "local".into() });
        assert_eq!(scope_srv.did(), None);

        let (key_db, scope_db) = resolve_dashboard_target(&nodes, 1, &servers, None).unwrap();
        assert_eq!(key_db, (0, "demo".into()));
        assert_eq!(scope_db, ChartScope::Database { name: "demo".into(), oid: 16384 });
        assert_eq!(scope_db.did(), Some(16384));

        // Un objet à l'intérieur de `demo` hérite aussi du filtre de la base `demo`.
        let (key_tbl, scope_tbl) = resolve_dashboard_target(&nodes, 2, &servers, None).unwrap();
        assert_eq!(key_tbl, (0, "demo".into()));
        assert_eq!(scope_tbl, ChartScope::Database { name: "demo".into(), oid: 16384 });
    }

    #[test]
    fn toggle_visible_and_reset_behavior() {
        let mut charts = DashboardCharts::new();
        assert!(charts.visible);
        let msg1 = charts.toggle_visible();
        assert!(!charts.visible);
        assert!(msg1.contains("masqués"));
        let msg2 = charts.toggle_visible();
        assert!(charts.visible);
        assert!(msg2.contains("affichés"));

        // set_scope réinitialise l'historique uniquement quand le périmètre change.
        let t0 = Instant::now();
        charts.set_scope(Some(ChartScope::Server { name: "local".into() }));
        charts.record(sample_raw(0.0), t0);
        assert_eq!(charts.sessions.len(), 1);
        charts.set_scope(Some(ChartScope::Server { name: "local".into() }));
        assert_eq!(charts.sessions.len(), 1);
        charts.set_scope(Some(ChartScope::Database { name: "demo".into(), oid: 16384 }));
        assert!(charts.sessions.is_empty());
        assert!(charts.visible);
    }

    #[test]
    fn format_helpers_are_compact() {
        assert_eq!(format_count(0.0), "0");
        assert_eq!(format_count(7.0), "7");
        assert_eq!(format_count(1500.0), "1.5k");
        assert_eq!(format_rate(0.01), "0");
        assert_eq!(format_rate(2.34), "2.3");
        assert_eq!(format_rate(42.8), "43");
        assert_eq!(format_rate(12_500.0), "12.5k");
        assert_eq!(format_rate(2_500_000.0), "2.5M");
    }

    #[test]
    fn dashboard_stats_template_renders_all_five_with_and_without_did() {
        let tpl = Templates::new();
        let sql_srv = tpl
            .render(
                "dashboard",
                "dashboard_stats.sql",
                170000,
                minijinja::context! { chart_names => CHART_NAMES },
            )
            .unwrap();
        for name in CHART_NAMES {
            assert!(sql_srv.contains(name), "manque {name}");
        }
        assert!(
            !sql_srv.contains(
                "WHERE datname = (SELECT datname FROM pg_catalog.pg_database WHERE oid ="
            )
        );

        let sql_db = tpl
            .render(
                "dashboard",
                "dashboard_stats.sql",
                170000,
                minijinja::context! { chart_names => CHART_NAMES, did => 16384u32 },
            )
            .unwrap();
        assert!(sql_db.contains("oid = 16384"));
    }

    #[test]
    fn render_charts_header_visible_and_hidden_on_test_backend() {
        let mut charts = DashboardCharts::new();
        charts.set_scope(Some(ChartScope::Database { name: "demo".into(), oid: 16384 }));
        let t0 = Instant::now();
        for i in 0..5 {
            charts.record(sample_raw(i as f64), t0 + Duration::from_secs(i * 2));
        }

        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut rest_visible = Rect::default();
        term.draw(|f| {
            rest_visible = draw_dashboard_header(f, &charts, Tab::Activity, f.area());
        })
        .unwrap();
        assert!(rest_visible.height > 0);
        assert!(rest_visible.y >= 12);

        let buf = term.backend().buffer();
        let text: String = (0..30)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Sessions (demo)"));
        assert!(text.contains("TPS"));
        assert!(text.contains("Tuples in"));
        assert!(text.contains("Tuples out"));
        assert!(text.contains("Block I/O"));
        assert!(text.contains("g : masquer graphiques"));

        charts.toggle_visible();
        let mut rest_hidden = Rect::default();
        term.draw(|f| {
            rest_hidden = draw_dashboard_header(f, &charts, Tab::Config, f.area());
        })
        .unwrap();
        assert_eq!(rest_hidden.y, 2);
        assert!(rest_hidden.height > rest_visible.height);
    }

    #[test]
    fn app_dashboard_key_g_scope_and_multiterminal_draw() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let cfg = crate::config::Config { servers: vec![make_server("local", "postgres")] };
        let mut app = crate::app::App::new(cfg).unwrap();
        let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);

        // 1. Nœud serveur sélectionné → `d` ouvre le tableau de bord au niveau serveur.
        app.on_key(key('d'));
        assert_eq!(app.view, crate::app::View::Dashboard);
        assert_eq!(app.focus, crate::app::Focus::Results);
        assert_eq!(app.dashboard.charts.scope, Some(ChartScope::Server { name: "local".into() }));
        assert!(app.dashboard.charts.visible);

        // 2. Touche `g` dans le tableau de bord masque puis réaffiche les graphiques.
        app.on_key(key('g'));
        assert!(!app.dashboard.charts.visible);
        app.on_key(key('g'));
        assert!(app.dashboard.charts.visible);

        // 3. Alimente quelques points puis dessine l'UI complète sur plusieurs tailles.
        let t0 = Instant::now();
        for i in 0..4 {
            app.dashboard.charts.record(sample_raw(i as f64), t0 + Duration::from_secs(i * 2));
        }
        for (w, h) in [(120, 36), (80, 24), (60, 18), (40, 12)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        }

        // 4. Ferme le tableau de bord, ajoute un nœud base et rouvre sur la base.
        app.on_key(key('d'));
        assert_eq!(app.view, crate::app::View::Query);
        app.nodes.push(make_node(NodeKind::Database, "demo", 0, Some("demo"), Some(16384)));
        app.selected = 1;
        app.focus = crate::app::Focus::Tree;
        app.on_key(key('d'));
        assert_eq!(
            app.dashboard.charts.scope,
            Some(ChartScope::Database { name: "demo".into(), oid: 16384 })
        );
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn integration_postgres_dashboard_charts_server_and_database() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let mut srv = make_server("local", "demo");
            srv.port = crate::testenv::port();
            srv.password = Some("postgres".into());
            let db = crate::db::Db::connect(&srv, "demo").await.unwrap();
            let tpl = Templates::new();

            // 1. Niveau serveur : tous les onglets + 5 séries de graphiques.
            for tab in Tab::ALL {
                let snap = crate::dashboard::fetch(&db, &tpl, tab, None).await.unwrap();
                assert!(snap.metrics.sessions_total >= 1.0);
                assert!(!snap.table.columns.is_empty());
            }

            // 2. Récupère l'OID de la base `demo`.
            let oid_res = db
                .run("SELECT oid FROM pg_catalog.pg_database WHERE datname = 'demo'")
                .await
                .unwrap();
            let demo_oid: u32 = oid_res.rows[0][0].as_deref().unwrap().parse().unwrap();

            // 3. Deux mesures consécutives filtrées sur la base `demo` avec activité entre les deux.
            let mut charts = DashboardCharts::new();
            charts.set_scope(Some(ChartScope::Database { name: "demo".into(), oid: demo_oid }));

            let snap1 =
                crate::dashboard::fetch(&db, &tpl, Tab::Activity, Some(demo_oid)).await.unwrap();
            charts.record(snap1.metrics, snap1.at);
            assert_eq!(charts.sessions.len(), 1);
            assert!(charts.tps.is_empty());

            // Génère quelques transactions / lectures sur `demo`.
            for _ in 0..5 {
                let _ = db.run("SELECT count(*) FROM pg_catalog.pg_class").await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(150)).await;

            let snap2 =
                crate::dashboard::fetch(&db, &tpl, Tab::Activity, Some(demo_oid)).await.unwrap();
            charts.record(snap2.metrics, snap2.at);

            assert_eq!(charts.sessions.len(), 2);
            assert_eq!(charts.tps.len(), 1);
            assert_eq!(charts.tuples_in.len(), 1);
            assert_eq!(charts.tuples_out.len(), 1);
            assert_eq!(charts.block_io.len(), 1);

            let tps = charts.last_tps().unwrap();
            assert!(tps.transactions >= 0.0 && tps.transactions.is_finite());
            let to = charts.last_tuples_out().unwrap();
            assert!(to.total() >= 0.0 && to.total().is_finite());
            let bio = charts.last_block_io().unwrap();
            assert!(bio.total() >= 0.0 && bio.total().is_finite());

            // Vérifie aussi que les onglets filtrables par `did` passent bien avec `Some(demo_oid)`.
            for tab in Tab::ALL {
                let snap = crate::dashboard::fetch(&db, &tpl, tab, Some(demo_oid)).await.unwrap();
                assert!(!snap.table.columns.is_empty());
            }
        });
    }
}
