//! SQLite storage: one file in the data directory, migrated on open.
//!
//! rusqlite is synchronous: every query runs on tokio's blocking pool, holding
//! the connection's mutex only while it runs.

use std::path::Path;
use std::sync::{Arc, Mutex};

use passgate::SqliteStore;
use rusqlite::{Connection, OptionalExtension};

/// What passgate's tables start with.
const PASSGATE_TABLES: &str = "passgate_";

/// Schema migrations, in order. `PRAGMA user_version` records how many have
/// been applied. Never edit one that has shipped: add a new one.
const MIGRATIONS: &[&str] = &[
    // 1: machines (M1).
    "CREATE TABLE machines (
        id           INTEGER PRIMARY KEY,
        name         TEXT    NOT NULL UNIQUE,
        host         TEXT    NOT NULL,
        ssh_port     INTEGER NOT NULL DEFAULT 22,
        ssh_user     TEXT    NOT NULL,
        mac          TEXT,
        power_method TEXT    NOT NULL DEFAULT 'wol',
        wol_target   TEXT,
        wol_port     INTEGER,
        created_at   INTEGER NOT NULL,
        updated_at   INTEGER NOT NULL
    ) STRICT;",
    // 2: SSH access (M2): the gateway's id, one key pair per machine (an
    // active one and, during a rotation, the next), pinned host keys and
    // detected capabilities.
    "CREATE TABLE settings (
        name  TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) STRICT;
    CREATE TABLE machine_keys (
        id          INTEGER PRIMARY KEY,
        machine_id  INTEGER NOT NULL REFERENCES machines (id) ON DELETE CASCADE,
        role        TEXT    NOT NULL CHECK (role IN ('active', 'next')),
        private_key TEXT    NOT NULL,
        public_key  TEXT    NOT NULL,
        created_at  INTEGER NOT NULL,
        verified_at INTEGER,
        UNIQUE (machine_id, role)
    ) STRICT;
    CREATE TABLE host_keys (
        machine_id INTEGER PRIMARY KEY REFERENCES machines (id) ON DELETE CASCADE,
        pinned     TEXT,
        pinned_at  INTEGER,
        offered    TEXT,
        offered_at INTEGER
    ) STRICT;
    CREATE TABLE capabilities (
        machine_id  INTEGER PRIMARY KEY REFERENCES machines (id) ON DELETE CASCADE,
        detected_at INTEGER NOT NULL,
        data        TEXT    NOT NULL
    ) STRICT;",
    // 3: agent profiles (M4). `args` is a JSON array of strings, `env` a JSON
    // object; `builtin` names a built-in profile. The built-ins are added by
    // `agents::add_missing_builtins` when the database opens.
    "CREATE TABLE agent_profiles (
        id          INTEGER PRIMARY KEY,
        builtin     TEXT    UNIQUE,
        name        TEXT    NOT NULL UNIQUE,
        program     TEXT    NOT NULL,
        args        TEXT    NOT NULL,
        folder      TEXT    NOT NULL,
        env         TEXT    NOT NULL,
        keep_awake  INTEGER NOT NULL,
        login_hint  TEXT    NOT NULL,
        remote_hint TEXT    NOT NULL,
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    ) STRICT;",
    // 4: access control (M5). Signed-in browsers (`token_hash` is the hash of
    // their cookie's nonce) and enrollments waiting for their first code: the
    // first-run setup (`session_hash` names the browser that claimed the
    // link) or a new secret (`device_id` asked for it). The secret itself,
    // the last accepted step and the cookie key are in `settings`.
    "CREATE TABLE devices (
        id           INTEGER PRIMARY KEY AUTOINCREMENT,
        name         TEXT    NOT NULL,
        token_hash   TEXT    NOT NULL,
        via          TEXT    NOT NULL CHECK (via IN ('lan', 'tunnel')),
        created_at   INTEGER NOT NULL,
        last_seen_at INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE totp_pending (
        purpose      TEXT    PRIMARY KEY CHECK (purpose IN ('setup', 'replace')),
        secret       BLOB    NOT NULL,
        session_hash TEXT,
        device_id    INTEGER REFERENCES devices (id) ON DELETE CASCADE,
        created_at   INTEGER NOT NULL
    ) STRICT;",
    // 5: the tunnel (M5): its server and subdomain (one tunnel at most), and
    // its key pairs, the one in use and, during a rotation, the next. Whether
    // TOTP applies over it is the `tunnel_totp` setting.
    "CREATE TABLE tunnel (
        id          INTEGER PRIMARY KEY CHECK (id = 1),
        kind        TEXT    NOT NULL CHECK (kind IN ('intergate', 'sish')),
        dashboard   TEXT,
        server_host TEXT    NOT NULL,
        server_port INTEGER NOT NULL,
        host_key    TEXT    NOT NULL,
        domain      TEXT    NOT NULL,
        subdomain   TEXT    NOT NULL,
        updated_at  INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE tunnel_keys (
        role        TEXT    PRIMARY KEY CHECK (role IN ('active', 'next')),
        private_key TEXT    NOT NULL,
        public_key  TEXT    NOT NULL,
        created_at  INTEGER NOT NULL,
        verified_at INTEGER
    ) STRICT;",
    // 6: machine accent color for grouping browser tabs.
    "ALTER TABLE machines ADD COLUMN color TEXT;",
    // 7: default starting folder for built-in profiles is ~/c0d3r.
    "UPDATE agent_profiles SET folder = '~/c0d3r' WHERE builtin IS NOT NULL AND folder = '~';",
    // 8: passkey sign-in over the tunnel (M15). passgate keeps the passkeys
    // and their sessions in its own `passgate_` tables; these say at which
    // address each passkey works, and which device a session is. A passkey
    // cannot go while a session made with it is left.
    "CREATE TABLE tunnel_passkeys (
        id     INTEGER PRIMARY KEY,
        origin TEXT    NOT NULL
    ) STRICT;
    CREATE TABLE passkey_sessions (
        device_id  INTEGER PRIMARY KEY REFERENCES devices (id) ON DELETE CASCADE,
        session_id TEXT    NOT NULL UNIQUE,
        passkey_id INTEGER NOT NULL REFERENCES tunnel_passkeys (id)
    ) STRICT;",
];

/// Seconds since the Unix epoch.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone)]
pub struct Db {
    connection: Arc<Mutex<Connection>>,
    passgate: SqliteStore,
}

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    /// The file was migrated by a newer build.
    NewerSchema {
        found: i64,
        supported: i64,
    },
    /// Stored data that does not read back (edited by hand, or a bug).
    Corrupt(String),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DbError::Sqlite(error) => write!(f, "database: {error}"),
            DbError::Io(error) => write!(f, "database file: {error}"),
            DbError::NewerSchema { found, supported } => write!(
                f,
                "the database is at schema version {found}, newer than this build \
                 ({supported}): run a newer lan-c0d3r"
            ),
            DbError::Corrupt(what) => write!(f, "database: unreadable data: {what}"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(error: rusqlite::Error) -> Self {
        DbError::Sqlite(error)
    }
}

impl Db {
    /// Opens (or creates) `lan-c0d3r.db` in `data_dir`, creating the
    /// directory with mode 0700, and migrates it.
    pub fn open(data_dir: &Path) -> Result<Self, DbError> {
        create_private_dir(data_dir).map_err(DbError::Io)?;
        let path = data_dir.join("lan-c0d3r.db");
        let connection = Connection::open(&path)?;
        restrict_file(&path).map_err(DbError::Io)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(connection)
    }

    /// A private in-memory database, for tests.
    pub fn open_in_memory() -> Result<Self, DbError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut connection: Connection) -> Result<Self, DbError> {
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&mut connection)?;
        crate::agents::add_missing_builtins(&connection)?;
        let connection = Arc::new(Mutex::new(connection));
        let passgate = SqliteStore::shared(Arc::clone(&connection), PASSGATE_TABLES)
            .map_err(|error| DbError::Corrupt(format!("passgate's tables: {error}")))?;
        Ok(Self {
            connection,
            passgate,
        })
    }

    /// Runs `f` with the connection on the blocking pool.
    pub async fn call<T, E>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E>
    where
        T: Send + 'static,
        E: From<DbError> + Send + 'static,
    {
        let connection = Arc::clone(&self.connection);
        tokio::task::spawn_blocking(move || {
            let mut connection = connection
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            f(&mut connection)
        })
        .await
        .expect("database task panicked")
    }

    /// passgate's passkeys and sessions, in this same database. It locks the
    /// connection itself: never use it inside `call`.
    pub fn passgate(&self) -> &SqliteStore {
        &self.passgate
    }

    /// The schema version, for tests and diagnostics.
    pub async fn schema_version(&self) -> Result<i64, DbError> {
        self.call(|connection| Ok(schema_version(connection)?))
            .await
    }
}

/// A value from the `settings` table.
pub fn setting(connection: &Connection, name: &str) -> Result<Option<String>, DbError> {
    Ok(connection
        .query_row(
            "SELECT value FROM settings WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn set_setting(connection: &Connection, name: &str, value: &str) -> Result<(), DbError> {
    connection.execute(
        "INSERT INTO settings (name, value) VALUES (?1, ?2) \
         ON CONFLICT (name) DO UPDATE SET value = excluded.value",
        rusqlite::params![name, value],
    )?;
    Ok(())
}

impl Db {
    /// Preferred terminal scrolling mode: `"tmux"` (default, mouse on) or `"xterm"` (native scrollbar).
    pub async fn terminal_scroll(&self) -> Result<String, DbError> {
        self.call(|connection| {
            let value = setting(connection, "terminal_scroll")?;
            Ok(match value.as_deref() {
                Some("xterm") => "xterm".to_string(),
                _ => "tmux".to_string(),
            })
        })
        .await
    }

    /// Saves the preferred terminal scrolling mode (`"tmux"` or `"xterm"`).
    pub async fn set_terminal_scroll(&self, mode: &str) -> Result<(), DbError> {
        let mode = mode.to_string();
        self.call(move |connection| set_setting(connection, "terminal_scroll", &mode))
            .await
    }
}

impl Db {
    pub async fn setting(&self, name: &'static str) -> Result<Option<String>, DbError> {
        self.call(move |connection| setting(connection, name)).await
    }

    pub async fn set_setting(&self, name: &'static str, value: String) -> Result<(), DbError> {
        self.call(move |connection| set_setting(connection, name, &value))
            .await
    }
}

/// The number of migrations this build knows.
pub fn latest_version() -> i64 {
    MIGRATIONS.len() as i64
}

fn schema_version(connection: &Connection) -> rusqlite::Result<i64> {
    connection.query_row("PRAGMA user_version", [], |row| row.get(0))
}

fn migrate(connection: &mut Connection) -> Result<(), DbError> {
    let current = schema_version(connection)?;
    if current > latest_version() {
        return Err(DbError::NewerSchema {
            found: current,
            supported: latest_version(),
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(sql)?;
        transaction.pragma_update(None, "user_version", index as i64 + 1)?;
        transaction.commit()?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if !dir.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn restrict_file(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_file(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_new_database_is_fully_migrated() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.schema_version().await.unwrap(), latest_version());
    }

    #[test]
    fn migrating_twice_changes_nothing() {
        let mut connection = Connection::open_in_memory().unwrap();
        migrate(&mut connection).unwrap();
        migrate(&mut connection).unwrap();
        assert_eq!(schema_version(&connection).unwrap(), latest_version());
    }

    #[test]
    fn refuses_a_database_from_a_newer_build() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "user_version", latest_version() + 1)
            .unwrap();
        let error = migrate(&mut connection).unwrap_err().to_string();
        assert!(error.contains("newer than this build"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn files_on_disk_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lan-c0d3r-db-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data_dir = dir.join("data");
        Db::open(&data_dir).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&data_dir), 0o700);
        assert_eq!(mode(&data_dir.join("lan-c0d3r.db")), 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
