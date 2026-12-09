//! Tableau de bord, à partir des templates de pgAdmin4
//! (`web/pgadmin/dashboard/templates/dashboard/sql/default/`).

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::charts::{self, ChartScope, DashboardCharts, RawMetrics};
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
    pub const ALL: [Tab; 5] =
        [Tab::Activity, Tab::Locks, Tab::Prepared, Tab::Config, Tab::Replication];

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

/// Résultat d'un rafraîchissement.
pub struct Snapshot {
    pub metrics: RawMetrics,
    pub table: QueryResult,
    pub at: Instant,
}

pub struct Dashboard {
    pub tab: Tab,
    pub charts: DashboardCharts,
    pub last_refresh: Option<Instant>,
}

impl Dashboard {
    pub fn new() -> Self {
        Self { tab: Tab::Activity, charts: DashboardCharts::new(), last_refresh: None }
    }

    pub fn due(&self) -> bool {
        self.last_refresh.is_none_or(|t| t.elapsed() >= REFRESH)
    }

    /// Définit le périmètre (serveur ou base) du tableau de bord.
    pub fn set_scope(&mut self, scope: Option<ChartScope>) {
        self.charts.set_scope(scope);
    }

    /// OID de la base filtrée, ou `None` au niveau serveur.
    pub fn did(&self) -> Option<u32> {
        self.charts.scope.as_ref().and_then(ChartScope::did)
    }

    /// Réinitialise l'historique et les taux (changement de serveur ou de base).
    pub fn reset(&mut self) {
        self.charts.reset();
        self.last_refresh = None;
    }

    pub fn apply(&mut self, snap: &Snapshot) {
        self.charts.record(snap.metrics, snap.at);
        self.last_refresh = Some(snap.at);
    }
}

/// Exécute les requêtes du tableau de bord (statistiques des 5 graphiques + onglet courant).
pub async fn fetch(db: &Db, tpl: &Templates, tab: Tab, did: Option<u32>) -> Result<Snapshot> {
    let ctx = minijinja::context! {
        chart_names => charts::CHART_NAMES,
        did => did,
    };
    let sql = tpl.render("dashboard", "dashboard_stats.sql", db.version_num, ctx)?;
    let metrics = charts::parse_raw_metrics(&db.run(&sql).await?);

    let sql = tpl.render(
        "dashboard",
        tab.template(),
        db.version_num,
        minijinja::context! { did => did },
    )?;
    let table = db.run(&sql).await?;
    Ok(Snapshot { metrics, table, at: Instant::now() })
}
