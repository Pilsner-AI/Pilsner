//! The shared store uses typed bindings and explicit transactions with either database.
use postgres::{
    Client, Config, Row as PgRow,
    config::{Host, SslMode},
    types::{FromSqlOwned, ToSql as PgSql},
};
use rusqlite::{
    Connection as Sqlite,
    types::{FromSql, ToSql as SqliteSql},
};
use std::{ops::Deref, path::Path, sync::mpsc, time::Duration};

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("SQLite operation failed")]
    Sqlite(#[from] rusqlite::Error),
    #[error("PostgreSQL operation failed")]
    Postgres(#[from] postgres::Error),
    #[error("database row was not found")]
    NoRow,
    #[error("database connection is unavailable")]
    Unavailable,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) enum Connection {
    Sqlite(Sqlite),
    Postgres(Postgres),
}

pub(crate) struct Postgres {
    commands: mpsc::Sender<Request>,
}

struct Request {
    query: String,
    params: Vec<Param>,
    operation: Operation,
    reply: mpsc::SyncSender<Result<Response>>,
}

enum Operation {
    Batch,
    Execute,
    Query,
}

enum Response {
    Done,
    Count(u64),
    Rows(Vec<PgRow>),
}

impl Postgres {
    fn connect(dsn: &str) -> anyhow::Result<Self> {
        let mut config: Config = dsn.parse()?;
        if config.get_hosts().iter().any(|host| match host {
            Host::Tcp(name) => !name
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback()),
            #[cfg(unix)]
            Host::Unix(_) => false,
        }) && config.get_ssl_mode() != SslMode::Require
        {
            anyhow::bail!(
                "require TLS for PostgreSQL TCP hosts outside numeric loopback (sslmode=require)"
            );
        }
        if config.get_hostaddrs().iter().any(|ip| !ip.is_loopback())
            && config.get_ssl_mode() != SslMode::Require
        {
            anyhow::bail!(
                "require TLS for PostgreSQL TCP hosts outside numeric loopback (sslmode=require)"
            );
        }
        config
            .connect_timeout(Duration::from_secs(5))
            .tcp_user_timeout(Duration::from_secs(15))
            .keepalives_idle(Duration::from_secs(15))
            .keepalives_interval(Duration::from_secs(5))
            .keepalives_retries(3);
        let tls = postgres_native_tls::MakeTlsConnector::new(native_tls::TlsConnector::new()?);
        let (commands, requests) = mpsc::channel::<Request>();
        let (ready, startup) = mpsc::sync_channel(1);
        // The synchronous postgres client owns an async runtime. Keep it on a dedicated
        // thread so it never creates, blocks or drops a runtime inside an HTTP runtime.
        std::thread::Builder::new()
            .name("pilsner-hub-postgres".into())
            .spawn(move || {
                let connect = || {
                    config.connect(tls.clone()).and_then(|mut client| {
                        client.batch_execute(
                            "SET statement_timeout = '5s'; SET lock_timeout = '4s';",
                        )?;
                        Ok(client)
                    })
                };
                let mut client = match connect() {
                    Ok(client) if ready.send(Ok(())).is_ok() => client,
                    Ok(_) => return,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let mut transaction = false;
                for request in requests {
                    let ends_transaction = matches!(request.query.as_str(), "COMMIT" | "ROLLBACK");
                    let result = if client.is_closed() && transaction {
                        // The server may have processed the request before dropping the
                        // connection. Fail the transaction and never replay it here.
                        Err(Error::Unavailable)
                    } else {
                        let available = if client.is_closed() {
                            connect().map(|new| client = new)
                        } else {
                            Ok(())
                        };
                        available
                            .map_err(Error::from)
                            .and_then(|()| process(&mut client, &request))
                    };
                    if ends_transaction {
                        transaction = false;
                    } else if request.query == "BEGIN" && result.is_ok() {
                        transaction = true;
                    }
                    let _ = request.reply.send(result);
                }
            })?;
        startup.recv()??;
        Ok(Self { commands })
    }

    fn call(&self, query: &str, params: &[Param], operation: Operation) -> Result<Response> {
        let (reply, result) = mpsc::sync_channel(1);
        self.commands
            .send(Request {
                query: pg_query(query),
                params: params.to_vec(),
                operation,
                reply,
            })
            .map_err(|_| Error::Unavailable)?;
        result.recv().map_err(|_| Error::Unavailable)?
    }
}

fn process(client: &mut Client, request: &Request) -> Result<Response> {
    let params = request
        .params
        .iter()
        .map(Param::postgres)
        .collect::<Vec<_>>();
    match request.operation {
        Operation::Batch => {
            client.batch_execute(&request.query)?;
            Ok(Response::Done)
        }
        Operation::Execute => Ok(Response::Count(client.execute(&request.query, &params)?)),
        Operation::Query => Ok(Response::Rows(client.query(&request.query, &params)?)),
    }
}

fn pg_query(query: &str) -> String {
    // These queries are compiled into the store; all input is bound separately.
    query
        .replace(
            "json_each(?2)",
            "json_array_elements_text(CAST(CAST(?2 AS TEXT) AS JSON))",
        )
        .replace(
            "json_each(?10)",
            "json_array_elements_text(CAST(CAST(?10 AS TEXT) AS JSON))",
        )
        .replace(
            "json_each(pw.workspaces)",
            "jsonb_array_elements_text(CAST(pw.workspaces AS JSONB)) AS workspaces(value)",
        )
        .replace(
            "json_each(w.workspaces)",
            "jsonb_array_elements_text(CAST(w.workspaces AS JSONB)) AS workspaces(value)",
        )
        .replace('?', "$")
}

#[derive(Clone)]
pub(crate) enum Param {
    Text(Option<String>),
    Number(Option<i64>),
    Bool(bool),
    Bytes(Vec<u8>),
}

pub(crate) trait Bind {
    fn bind(&self) -> Param;
}

impl Bind for str {
    fn bind(&self) -> Param {
        Param::Text(Some(self.to_owned()))
    }
}
impl Bind for String {
    fn bind(&self) -> Param {
        self.as_str().bind()
    }
}
impl Bind for i64 {
    fn bind(&self) -> Param {
        Param::Number(Some(*self))
    }
}
impl Bind for bool {
    fn bind(&self) -> Param {
        Param::Bool(*self)
    }
}
impl Bind for [u8] {
    fn bind(&self) -> Param {
        Param::Bytes(self.to_vec())
    }
}
impl Bind for Option<i64> {
    fn bind(&self) -> Param {
        Param::Number(*self)
    }
}
impl Bind for Option<String> {
    fn bind(&self) -> Param {
        Param::Text(self.clone())
    }
}
impl Bind for Option<&str> {
    fn bind(&self) -> Param {
        Param::Text(self.map(str::to_owned))
    }
}
impl<T: Bind + ?Sized> Bind for &T {
    fn bind(&self) -> Param {
        (*self).bind()
    }
}

impl Param {
    pub(crate) fn new(value: &impl Bind) -> Self {
        value.bind()
    }

    fn sqlite(&self) -> &dyn SqliteSql {
        match self {
            Self::Text(value) => value,
            Self::Number(value) => value,
            Self::Bool(value) => value,
            Self::Bytes(value) => value,
        }
    }
    fn postgres(&self) -> &(dyn PgSql + Sync) {
        match self {
            Self::Text(value) => value,
            Self::Number(value) => value,
            Self::Bool(value) => value,
            Self::Bytes(value) => value,
        }
    }
}

macro_rules! params {
    ($($value:expr),* $(,)?) => { [$( $crate::database::Param::new(&$value) ),*] };
}

pub(crate) use params;

pub(crate) enum Row<'a> {
    Sqlite(&'a rusqlite::Row<'a>),
    Postgres(&'a PgRow),
}

impl Row<'_> {
    pub(crate) fn get<T: FromSql + FromSqlOwned>(&self, i: usize) -> Result<T> {
        match self {
            Self::Sqlite(row) => Ok(row.get(i)?),
            Self::Postgres(row) => Ok(row.try_get(i)?),
        }
    }
}

impl Connection {
    pub(crate) fn sqlite(path: &Path) -> Result<Self> {
        let connection = Sqlite::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )?;
        Ok(Self::Sqlite(connection))
    }

    pub(crate) fn postgres(dsn: &str) -> anyhow::Result<Self> {
        Ok(Self::Postgres(Postgres::connect(dsn)?))
    }

    pub(crate) fn is_sqlite(&self) -> bool {
        matches!(self, Self::Sqlite(_))
    }

    pub(crate) fn transaction(&mut self) -> Result<Transaction<'_>> {
        if self.is_sqlite() {
            self.batch("BEGIN IMMEDIATE")?;
        } else {
            self.batch("BEGIN")?;
        }
        let transaction = Transaction {
            connection: self,
            closed: false,
        };
        if !transaction.is_sqlite() {
            // Serialize compare-and-write operations across Hub processes, matching
            // the SQLite immediate transaction semantics.
            transaction.batch("SELECT pg_advisory_xact_lock(224093421, 132553933)")?;
        }
        Ok(transaction)
    }

    pub(crate) fn batch(&self, query: &str) -> Result<()> {
        match self {
            Self::Sqlite(conn) => Ok(conn.execute_batch(query)?),
            Self::Postgres(conn) => {
                conn.call(query, &[], Operation::Batch)?;
                Ok(())
            }
        }
    }

    pub(crate) fn execute(&self, query: &str, params: impl AsRef<[Param]>) -> Result<u64> {
        let params = params.as_ref();
        match self {
            Self::Sqlite(conn) => Ok(conn.execute(
                query,
                rusqlite::params_from_iter(params.iter().map(Param::sqlite)),
            )? as u64),
            Self::Postgres(conn) => {
                let Response::Count(count) = conn.call(query, params, Operation::Execute)? else {
                    return Err(Error::Unavailable);
                };
                Ok(count)
            }
        }
    }

    pub(crate) fn query_row<T>(
        &self,
        query: &str,
        params: impl AsRef<[Param]>,
        mut row: impl FnMut(Row<'_>) -> Result<T>,
    ) -> Result<T> {
        match self {
            Self::Sqlite(conn) => {
                let mut stmt = conn.prepare_cached(query)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(
                    params.as_ref().iter().map(Param::sqlite),
                ))?;
                row(Row::Sqlite(rows.next()?.ok_or(Error::NoRow)?))
            }
            Self::Postgres(conn) => {
                let Response::Rows(rows) = conn.call(query, params.as_ref(), Operation::Query)?
                else {
                    return Err(Error::Unavailable);
                };
                row(Row::Postgres(rows.first().ok_or(Error::NoRow)?))
            }
        }
    }

    pub(crate) fn query<T>(
        &self,
        query: &str,
        params: impl AsRef<[Param]>,
        mut row: impl FnMut(Row<'_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        match self {
            Self::Sqlite(conn) => {
                let mut stmt = conn.prepare_cached(query)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(
                    params.as_ref().iter().map(Param::sqlite),
                ))?;
                let mut result = Vec::new();
                while let Some(next) = rows.next()? {
                    result.push(row(Row::Sqlite(next))?);
                }
                Ok(result)
            }
            Self::Postgres(conn) => {
                let Response::Rows(rows) = conn.call(query, params.as_ref(), Operation::Query)?
                else {
                    return Err(Error::Unavailable);
                };
                rows.iter().map(|value| row(Row::Postgres(value))).collect()
            }
        }
    }
}

pub(crate) trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>>;
}
impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(Error::NoRow) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

pub(crate) struct Transaction<'a> {
    connection: &'a Connection,
    closed: bool,
}

impl Transaction<'_> {
    pub(crate) fn commit(mut self) -> Result<()> {
        self.batch("COMMIT")?;
        self.closed = true;
        Ok(())
    }
}

impl Deref for Transaction<'_> {
    type Target = Connection;
    fn deref(&self) -> &Self::Target {
        self.connection
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.batch("ROLLBACK");
        }
    }
}
