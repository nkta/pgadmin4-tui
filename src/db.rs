//! Accès PostgreSQL via `tokio-postgres`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use tokio_postgres::types::private::BytesMut;
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{AsyncMessage, CancelToken, Client, SimpleQueryMessage};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::config::Server;

/// Nombre maximal de lignes gardées pour l'affichage.
pub const MAX_ROWS: usize = 10_000;

/// Nombre maximal de messages `NOTICE` / `INFO` conservés pour une commande.
pub const MAX_NOTICES: usize = 10_000;

/// Message asynchrone (`NOTICE`, `INFO`, `WARNING`…) renvoyé par PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgNotice {
    pub severity: String,
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
}

/// Résultat structuré d'une instruction SQL unique (avec capture des `NOTICE`
/// et distinction entre instruction renvoyant un jeu de lignes et commande DDL/DML).
#[derive(Debug, Clone)]
pub struct StatementExec {
    pub result: QueryResult,
    /// Vrai si PostgreSQL a émis une description de colonnes (`RowDescription`) ou des lignes.
    pub has_rows: bool,
    /// Nombre de lignes renvoyé dans `CommandComplete(n)` (le cas échéant).
    pub command_rows: Option<u64>,
    /// Messages `NOTICE` / `INFO` / `WARNING` capturés pendant l'instruction.
    pub notices: Vec<PgNotice>,
}

/// Erreur structurée renvoyée par PostgreSQL lors d'une instruction SQL,
/// en conservant le `SQLSTATE`, la position éventuelle et les `NOTICE` déjà émis.
#[derive(Debug, Clone)]
pub struct StatementExecError {
    /// Message principal (enrichi de `DETAIL` / `HINT` s'ils existent).
    pub formatted: String,
    pub sqlstate: Option<String>,
    /// Position 1-indexée (en caractères) dans le texte de l'instruction (`ErrorPosition::Original`).
    pub position: Option<u32>,
    /// Vrai si la connexion PostgreSQL a été coupée.
    pub connection_closed: bool,
    /// Messages `NOTICE` / `INFO` / `WARNING` émis avant l'erreur.
    pub notices: Vec<PgNotice>,
}

pub struct Db {
    client: Client,
    /// Ex. 170004 pour PostgreSQL 17.4 (même format que pgAdmin).
    pub version_num: u32,
    /// Vrai si la connexion est chiffrée (TLS).
    pub ssl: bool,
    /// PID du processus backend PostgreSQL pour cette connexion (`pg_backend_pid()`).
    pub backend_pid: i32,
    /// Gardé pour envoyer les demandes d'annulation par le même canal chiffré.
    tls: MakeRustlsConnect,
    /// Tampon des messages `NOTICE`/`INFO` collectés pendant une commande active.
    notices: Arc<Mutex<Vec<PgNotice>>>,
    /// Active la mise en tampon des messages `NOTICE`/`INFO` pour la commande courante.
    capturing_notices: Arc<AtomicBool>,
}

/// De quoi annuler la requête en cours, depuis une autre tâche.
#[derive(Clone)]
pub struct Canceller {
    token: CancelToken,
    tls: MakeRustlsConnect,
}

impl Canceller {
    pub async fn cancel(self) -> Result<()> {
        Ok(self.token.cancel_query(self.tls).await?)
    }
}

#[derive(Debug, Default, Clone)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub message: String,
    pub truncated: bool,
}

impl Db {
    #[allow(dead_code)]
    pub async fn connect(server: &Server, dbname: &str) -> Result<Self> {
        Self::connect_with_password(server, dbname, None).await
    }

    pub async fn connect_with_password(
        server: &Server,
        dbname: &str,
        session_password: Option<&str>,
    ) -> Result<Self> {
        Self::connect_with_endpoint(server, dbname, session_password, None).await
    }

    /// Connexion PostgreSQL avec surcharge facultative de l'hôte/port réseau (tunnel SSH).
    ///
    /// La résolution `~/.pgpass` et la configuration TLS conservent l'identité réelle de
    /// `server`, tandis que la socket TCP (et le [`Canceller`]) se connectent à `endpoint`.
    pub async fn connect_with_endpoint(
        server: &Server,
        dbname: &str,
        session_password: Option<&str>,
        endpoint: Option<(&str, u16)>,
    ) -> Result<Self> {
        let (connect_host, connect_port) = endpoint.unwrap_or((server.host.as_str(), server.port));
        let mut cfg = tokio_postgres::Config::new();
        cfg.host(connect_host)
            .port(connect_port)
            .user(&server.user)
            .dbname(dbname)
            .application_name("pgadmin4-tui");
        if let Some(pw) = crate::auth::resolve_password(server, dbname, session_password).password {
            cfg.password(pw);
        }
        let mut options = crate::prefs::session_timeout_options();
        if server.read_only {
            options.insert(0, "-c default_transaction_read_only=on".to_string());
        }
        if !options.is_empty() {
            cfg.options(options.join(" "));
        }
        cfg.ssl_mode(server.sslmode.postgres());
        let tls = crate::tls::connector(server).context("configuration TLS")?;
        let (client, mut connection) = cfg.connect(tls.clone()).await?;
        let notices = Arc::new(Mutex::new(Vec::new()));
        let capturing_notices = Arc::new(AtomicBool::new(false));
        let notices_bg = Arc::clone(&notices);
        let capturing_bg = Arc::clone(&capturing_notices);
        tokio::spawn(async move {
            // Les erreurs de connexion remontent lors de la requête suivante.
            while let Some(msg) =
                std::future::poll_fn(|cx| connection.poll_message(cx)).await
            {
                match msg {
                    Ok(AsyncMessage::Notice(db_err)) => {
                        if capturing_bg.load(Ordering::Acquire)
                            && let Ok(mut buf) = notices_bg.lock()
                            && buf.len() < MAX_NOTICES
                        {
                            buf.push(PgNotice {
                                severity: db_err.severity().to_string(),
                                message: db_err.message().to_string(),
                                detail: db_err.detail().map(str::to_string),
                                hint: db_err.hint().map(str::to_string),
                            });
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });

        let row = client
            .query_one(
                "SELECT current_setting('server_version_num')::int,
                        COALESCE((SELECT ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_catalog.pg_backend_pid()), false),
                        pg_catalog.pg_backend_pid()",
                &[],
            )
            .await?;
        let version_num = row.get::<_, i32>(0) as u32;
        let ssl = row.get::<_, bool>(1);
        let backend_pid = row.get::<_, i32>(2);

        Ok(Self { client, version_num, ssl, backend_pid, tls, notices, capturing_notices })
    }

    /// Pour annuler la requête en cours depuis une autre tâche.
    pub fn canceller(&self) -> Canceller {
        Canceller { token: self.client.cancel_token(), tls: self.tls.clone() }
    }

    /// Active (ou coupe) la collecte des `NOTICE` en continu, hors `run_with_notices`
    /// (débogueur : attente du message `PLDBGBREAK` pendant l'appel de la fonction).
    pub(crate) fn set_notice_capture(&self, on: bool) {
        if on && let Ok(mut buf) = self.notices.lock() {
            buf.clear();
        }
        self.capturing_notices.store(on, Ordering::Release);
    }

    /// Retire et renvoie les `NOTICE` collectées depuis le dernier appel.
    pub(crate) fn take_notices(&self) -> Vec<PgNotice> {
        self.notices.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default()
    }

    /// Accès interne au client `tokio-postgres` (utilisé notamment pour `COPY ... FROM STDIN`).
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// Exécute du SQL brut (protocole simple : toutes les valeurs en texte).
    /// Renvoie le résultat de la dernière instruction.
    ///
    /// Aucune limite de lignes : réservé aux requêtes internes (catalogue, arbre,
    /// comparaison de schémas…). Pour le SQL saisi par l'utilisateur, voir [`Db::run_capped`].
    pub async fn run(&self, sql: &str) -> Result<QueryResult> {
        self.run_limit(sql, usize::MAX).await
    }

    /// Comme [`Db::run`], mais garde au plus [`MAX_ROWS`] lignes (`truncated` signale la coupe).
    pub async fn run_capped(&self, sql: &str) -> Result<QueryResult> {
        self.run_limit(sql, MAX_ROWS).await
    }

    async fn run_limit(&self, sql: &str, max_rows: usize) -> Result<QueryResult> {
        let messages = self.client.simple_query(sql).await?;
        let mut current = QueryResult::default();
        let mut last = QueryResult::default();

        for msg in messages {
            match msg {
                SimpleQueryMessage::RowDescription(cols) => {
                    current.columns = cols.iter().map(|c| c.name().to_string()).collect();
                }
                SimpleQueryMessage::Row(row) => {
                    if current.columns.is_empty() {
                        current.columns =
                            row.columns().iter().map(|c| c.name().to_string()).collect();
                    }
                    if current.rows.len() >= max_rows {
                        current.truncated = true;
                        continue;
                    }
                    let values = (0..row.len()).map(|i| row.get(i).map(str::to_string)).collect();
                    current.rows.push(values);
                }
                SimpleQueryMessage::CommandComplete(n) => {
                    current.message = format!("{n} ligne(s)");
                    last = std::mem::take(&mut current);
                }
                _ => {}
            }
        }
        Ok(last)
    }

    /// Exécute du SQL brut (protocole simple) en collectant tous les messages
    /// `NOTICE` / `INFO` / `WARNING` émis par le serveur pendant l'exécution.
    pub async fn run_with_notices(&self, sql: &str) -> Result<(QueryResult, Vec<PgNotice>)> {
        let _guard = NoticeCaptureGuard::begin(&self.notices, &self.capturing_notices);
        let messages = self.client.simple_query(sql).await.map_err(format_pg_error)?;
        let mut current = QueryResult::default();
        let mut last = QueryResult::default();

        for msg in messages {
            match msg {
                SimpleQueryMessage::RowDescription(cols) => {
                    current.columns = cols.iter().map(|c| c.name().to_string()).collect();
                }
                SimpleQueryMessage::Row(row) => {
                    if current.columns.is_empty() {
                        current.columns =
                            row.columns().iter().map(|c| c.name().to_string()).collect();
                    }
                    if current.rows.len() >= MAX_ROWS {
                        current.truncated = true;
                        continue;
                    }
                    let values = (0..row.len()).map(|i| row.get(i).map(str::to_string)).collect();
                    current.rows.push(values);
                }
                SimpleQueryMessage::CommandComplete(n) => {
                    current.message = format!("{n} ligne(s)");
                    last = std::mem::take(&mut current);
                }
                _ => {}
            }
        }
        let notices = self.notices.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default();
        Ok((last, notices))
    }

    /// Exécute une instruction SQL unique (protocole simple) en capturant les `NOTICE`
    /// et en préservant les métadonnées d'erreur PostgreSQL (`SQLSTATE`, position, détail, indice).
    pub async fn run_statement(
        &self,
        sql: &str,
    ) -> std::result::Result<StatementExec, StatementExecError> {
        let _guard = NoticeCaptureGuard::begin(&self.notices, &self.capturing_notices);
        let outcome = self.client.simple_query(sql).await;
        // Laisse la tâche réseau livrer tout `AsyncMessage::Notice` en attente avant drainage.
        tokio::task::yield_now().await;
        let notices = self.notices.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default();

        match outcome {
            Ok(messages) => {
                let mut current = QueryResult::default();
                let mut cur_has_rows = false;
                let mut last = QueryResult::default();
                let mut last_has_rows = false;
                let mut command_rows = None;

                for msg in messages {
                    match msg {
                        SimpleQueryMessage::RowDescription(cols) => {
                            cur_has_rows = true;
                            current.columns = cols.iter().map(|c| c.name().to_string()).collect();
                        }
                        SimpleQueryMessage::Row(row) => {
                            cur_has_rows = true;
                            if current.columns.is_empty() {
                                current.columns =
                                    row.columns().iter().map(|c| c.name().to_string()).collect();
                            }
                            if current.rows.len() >= MAX_ROWS {
                                current.truncated = true;
                                continue;
                            }
                            let values =
                                (0..row.len()).map(|i| row.get(i).map(str::to_string)).collect();
                            current.rows.push(values);
                        }
                        SimpleQueryMessage::CommandComplete(n) => {
                            command_rows = Some(n);
                            current.message = format!("{n} ligne(s)");
                            last = std::mem::take(&mut current);
                            last_has_rows = std::mem::take(&mut cur_has_rows);
                        }
                        _ => {}
                    }
                }
                Ok(StatementExec {
                    result: last,
                    has_rows: last_has_rows,
                    command_rows,
                    notices,
                })
            }
            Err(err) => {
                let connection_closed = err.is_closed();
                if let Some(d) = err.as_db_error() {
                    let sqlstate = Some(d.code().code().to_string());
                    let position = match d.position() {
                        Some(tokio_postgres::error::ErrorPosition::Original(p)) => Some(*p),
                        _ => None,
                    };
                    let formatted = format_pg_error(err).to_string();
                    Err(StatementExecError {
                        formatted,
                        sqlstate,
                        position,
                        connection_closed,
                        notices,
                    })
                } else {
                    Err(StatementExecError {
                        formatted: err.to_string(),
                        sqlstate: None,
                        position: None,
                        connection_closed,
                        notices,
                    })
                }
            }
        }
    }

    /// Exécute une requête et renvoie la première colonne de chaque ligne.
    /// Liste d'objets : 1re colonne = libellé, 2e colonne (facultative) = oid.
    pub async fn list(&self, sql: &str) -> Result<Vec<(String, Option<u32>)>> {
        let res = self.run(sql).await?;
        Ok(res
            .rows
            .into_iter()
            .filter_map(|r| {
                let mut it = r.into_iter();
                let label = it.next().flatten()?;
                let oid = it.next().flatten().and_then(|o| o.parse().ok());
                Some((label, oid))
            })
            .collect())
    }

    /// Première cellule du résultat (ex. : une définition SQL).
    pub async fn scalar(&self, sql: &str) -> Result<Option<String>> {
        let res = self.run(sql).await?;
        Ok(res.rows.into_iter().next().and_then(|r| r.into_iter().next().flatten()))
    }

    /// Exécute une requête paramétrée (paramètres au format texte) et lit toutes les colonnes en texte.
    /// Les colonnes renvoyées doivent être compatibles `text` (ex. via `pg_catalog.format('%s', col)`).
    pub async fn query_text_params(
        &self,
        sql: &str,
        params: &[Option<String>],
    ) -> Result<Vec<Vec<Option<String>>>> {
        let wrapped: Vec<TextParam<'_>> = params.iter().map(|p| TextParam(p.as_deref())).collect();
        let refs: Vec<&(dyn ToSql + Sync)> = wrapped.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        let rows = self.client.query(sql, &refs).await.map_err(format_pg_error)?;
        Ok(rows
            .iter()
            .map(|r| (0..r.len()).map(|i| r.get::<_, Option<String>>(i)).collect())
            .collect())
    }

    /// Exécute une instruction paramétrée (UPDATE / DELETE) et renvoie le nombre de lignes affectées.
    pub async fn execute_text_params(&self, sql: &str, params: &[Option<String>]) -> Result<u64> {
        let wrapped: Vec<TextParam<'_>> = params.iter().map(|p| TextParam(p.as_deref())).collect();
        let refs: Vec<&(dyn ToSql + Sync)> = wrapped.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        self.client.execute(sql, &refs).await.map_err(format_pg_error)
    }
}

/// Paramètre envoyé au format texte PostgreSQL (`Format::Text`), accepté pour tout type de colonne.
#[derive(Debug)]
struct TextParam<'a>(Option<&'a str>);

impl ToSql for TextParam<'_> {
    fn to_sql(
        &self,
        _ty: &Type,
        out: &mut BytesMut,
    ) -> std::result::Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match self.0 {
            Some(s) => {
                out.extend_from_slice(s.as_bytes());
                Ok(IsNull::No)
            }
            None => Ok(IsNull::Yes),
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    fn encode_format(&self, _ty: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

/// Garde RAII activant la collecte des `NOTICE`/`INFO` sur une connexion le temps d'une commande.
struct NoticeCaptureGuard<'a> {
    capturing: &'a AtomicBool,
}

impl<'a> NoticeCaptureGuard<'a> {
    fn begin(notices: &Mutex<Vec<PgNotice>>, capturing: &'a AtomicBool) -> Self {
        if let Ok(mut buf) = notices.lock() {
            buf.clear();
        }
        capturing.store(true, Ordering::Release);
        Self { capturing }
    }
}

impl Drop for NoticeCaptureGuard<'_> {
    fn drop(&mut self) {
        self.capturing.store(false, Ordering::Release);
    }
}

/// Met en forme une erreur PostgreSQL avec son détail éventuel.
fn format_pg_error(err: tokio_postgres::Error) -> anyhow::Error {
    if let Some(db) = err.as_db_error() {
        match db.detail() {
            Some(detail) => anyhow!("{} ({detail})", db.message()),
            None => anyhow!("{}", db.message()),
        }
    } else {
        err.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "nécessite PostgreSQL de test"]
    fn integration_limite_de_lignes_interne_et_utilisateur() {
        let srv: Server = toml::from_str(&format!(
            "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"postgres\"",
            crate::testenv::port()
        ))
        .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = Db::connect(&srv, "postgres").await.unwrap();
            let sql = format!("SELECT g FROM generate_series(1, {}) g", MAX_ROWS + 5);
            let all = db.run(&sql).await.unwrap();
            assert_eq!(all.rows.len(), MAX_ROWS + 5);
            assert!(!all.truncated);
            let capped = db.run_capped(&sql).await.unwrap();
            assert_eq!(capped.rows.len(), MAX_ROWS);
            assert!(capped.truncated);
        });
    }
}
