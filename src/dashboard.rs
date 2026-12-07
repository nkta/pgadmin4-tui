//! Tableau de bord, à partir des templates de pgAdmin4
//! (`web/pgadmin/dashboard/templates/dashboard/sql/default/`).

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::db::{Db, QueryResult};
use crate::templates::Templates;

/// Intervalle de rafraîchissement automatique.
pub const REFRESH: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Activity,
    Locks,
    Prepared,
    Config,
    Replication,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Activity, Tab::Locks, Tab::Prepared, Tab::Config, Tab::Replication];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Activity => "Activité",
            Tab::Locks => "Verrous",
            Tab::Prepared => "Tx préparées",
            Tab::Config => "Configuration",
            Tab::Replication => "Réplication",
        }
    }

    fn template(self) -> &'static str {
        match self {
            Tab::Activity => "activity.sql",
            Tab::Locks => "locks.sql",
            Tab::Prepared => "prepared.sql",
            Tab::Config => "config.sql",
            Tab::Replication => "replication_stats.sql",
        }
    }
}

/// Compteurs bruts lus dans `dashboard_stats.sql`.
#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub total: f64,
    pub active: f64,
    pub idle: f64,
    pub xacts: f64,
    pub commits: f64,
    pub rollbacks: f64,
    pub reads: f64,
    pub hits: f64,
}

/// Résultat d'un rafraîchissement.
pub struct Snapshot {
    pub stats: Stats,
    pub table: QueryResult,
    pub at: Instant,
}

pub struct Dashboard {
    pub tab: Tab,
    pub stats: Option<Stats>,
    /// Transactions par seconde, calculées entre deux rafraîchissements.
    pub tps: Option<f64>,
    pub last_refresh: Option<Instant>,
    prev: Option<(f64, Instant)>,
}

impl Dashboard {
    pub fn new() -> Self {
        Self { tab: Tab::Activity, stats: None, tps: None, last_refresh: None, prev: None }
    }

    pub fn due(&self) -> bool {
        self.last_refresh.is_none_or(|t| t.elapsed() >= REFRESH)
    }

    /// Réinitialise le calcul des TPS (changement de serveur).
    pub fn reset(&mut self) {
        self.stats = None;
        self.tps = None;
        self.prev = None;
        self.last_refresh = None;
    }

    pub fn apply(&mut self, snap: &Snapshot) {
        if let Some((prev_x, prev_t)) = self.prev {
            let dt = snap.at.duration_since(prev_t).as_secs_f64();
            if dt > 0.0 {
                self.tps = Some(((snap.stats.xacts - prev_x) / dt).max(0.0));
            }
        }
        self.prev = Some((snap.stats.xacts, snap.at));
        self.stats = Some(snap.stats.clone());
        self.last_refresh = Some(snap.at);
    }

    /// Ligne de résumé affichée au-dessus du tableau.
    pub fn summary(&self) -> String {
        let Some(s) = &self.stats else {
            return "Chargement…".into();
        };
        let hit = if s.hits + s.reads > 0.0 { 100.0 * s.hits / (s.hits + s.reads) } else { 100.0 };
        let tps = self.tps.map_or("…".into(), |t| format!("{t:.1}"));
        format!(
            "Sessions {} (actives {}, inactives {})   TPS {}   Commits {}   Rollbacks {}   Cache {:.1} %",
            s.total, s.active, s.idle, tps, s.commits, s.rollbacks, hit
        )
    }
}

/// Exécute les requêtes du tableau de bord (statistiques + onglet courant).
pub async fn fetch(db: &Db, tpl: &Templates, tab: Tab) -> Result<Snapshot> {
    let ctx = minijinja::context! {
        chart_names => ["session_stats", "tps_stats", "bio_stats"],
    };
    let sql = tpl.render("dashboard", "dashboard_stats.sql", db.version_num, ctx)?;
    let stats = parse_stats(&db.run(&sql).await?);

    let sql = tpl.render("dashboard", tab.template(), db.version_num, minijinja::context! {})?;
    let table = db.run(&sql).await?;
    Ok(Snapshot { stats, table, at: Instant::now() })
}

/// Lignes `(chart_name, chart_data JSON)` → `Stats`.
fn parse_stats(res: &QueryResult) -> Stats {
    let mut s = Stats::default();
    for row in &res.rows {
        let (Some(Some(name)), Some(Some(data))) = (row.first(), row.get(1)) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        let get = |k: &str| match &json[k] {
            serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
            serde_json::Value::String(t) => t.parse().unwrap_or(0.0),
            _ => 0.0,
        };
        match name.as_str() {
            "session_stats" => {
                s.total = get("Total");
                s.active = get("Active");
                s.idle = get("Idle");
            }
            "tps_stats" => {
                s.xacts = get("Transactions");
                s.commits = get("Commits");
                s.rollbacks = get("Rollbacks");
            }
            "bio_stats" => {
                s.reads = get("Reads");
                s.hits = get("Hits");
            }
            _ => {}
        }
    }
    s
}
