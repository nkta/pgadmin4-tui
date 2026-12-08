//! Accès PostgreSQL via `tokio-postgres`.

use anyhow::{Context, Result, anyhow};
use tokio_postgres::types::private::BytesMut;
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{CancelToken, Client, SimpleQueryMessage};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::config::Server;

/// Nombre maximal de lignes gardées pour l'affichage.
pub const MAX_ROWS: usize = 10_000;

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
        let mut cfg = tokio_postgres::Config::new();
        cfg.host(&server.host)
            .port(server.port)
            .user(&server.user)
            .dbname(dbname)
            .application_name("pgadmin4-tui");
        if let Some(pw) = crate::auth::resolve_password(server, dbname, session_password).password {
            cfg.password(pw);
        }
        if server.read_only {
            cfg.options("-c default_transaction_read_only=on");
        }
        cfg.ssl_mode(server.sslmode.postgres());
        let tls = crate::tls::connector(server).context("configuration TLS")?;
        let (client, connection) = cfg.connect(tls.clone()).await?;
        tokio::spawn(async move {
            // Les erreurs de connexion remontent lors de la requête suivante.
            let _ = connection.await;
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

        Ok(Self { client, version_num, ssl, backend_pid, tls })
    }

    /// Pour annuler la requête en cours depuis une autre tâche.
    pub fn canceller(&self) -> Canceller {
        Canceller { token: self.client.cancel_token(), tls: self.tls.clone() }
    }

    /// Accès interne au client `tokio-postgres` (utilisé notamment pour `COPY ... FROM STDIN`).
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// Exécute du SQL brut (protocole simple : toutes les valeurs en texte).
    /// Renvoie le résultat de la dernière instruction.
    pub async fn run(&self, sql: &str) -> Result<QueryResult> {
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
        Ok(last)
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
