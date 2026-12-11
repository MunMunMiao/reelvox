//! SQLite connection open path, pragmas, telemetry gauges, and the shared library handle.
//!
//! One writer connection behind a mutex serialises every write. File databases also get a
//! small pool of read-only WAL reader connections ([`LibraryDatabase::with_read`]) so a large
//! library reload, AI tool query or selection summary does not queue behind a scan upsert.
//! In-memory databases cannot share their pages with a second connection, so their reads
//! use the writer.

use crate::library_stats::StatsCache;
use crate::migrations::{ensure_default_worklist, run_schema_migrations};
use crate::schema::{DatabaseError, DbResult};
use rusqlite::{Connection, OpenFlags};
use rv_core::{InvocationMetricsRegistry, TelemetrySnapshot};
use std::fs;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// Prepared statement LRU cache capacity per SQLite connection.
pub const STATEMENT_CACHE_CAPACITY: usize = 128;
/// Target SQLite page cache size in KiB (negative value = KiB, 8 MiB).
const SQLITE_CACHE_SIZE_KIB: i64 = -8_192;
/// Disable SQLite mmap so OS page cache is not double-mapped into process RSS.
const SQLITE_MMAP_SIZE_BYTES: i64 = 0;
/// Maximum retained WAL journal size after checkpoint (64 MiB).
const SQLITE_JOURNAL_SIZE_LIMIT_BYTES: i64 = 67_108_864;
/// Read-only connections a file database opens on demand. The GPUI thread, the scanner and
/// the AI tools are the concurrent readers; each reader keeps its own 8 MiB page cache.
pub const READER_POOL_CAPACITY: usize = 3;
const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

pub fn sqlite_version() -> &'static str {
    rusqlite::version()
}

/// Rejects empty paths, SQLite pseudo-paths, directories, and missing parents.
/// Does not create directories. [`LibraryDatabase::open`] fails when the parent is missing.
pub fn validate_database_path(db_path: &Path) -> DbResult<()> {
    reject_reserved_or_directory(db_path)?;
    let parent = match db_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    match fs::metadata(parent) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(DatabaseError::io(format!(
            "Parent path for SQLite database is not a directory: {}",
            parent.display()
        ))),
        Err(error) => Err(DatabaseError::io(format!(
            "Parent directory for SQLite database does not exist ({}): {error}",
            parent.display()
        ))),
    }
}

fn path_text(path: &Path) -> DbResult<&str> {
    path.to_str()
        .ok_or_else(|| DatabaseError::invalid_input("Database path must be valid Unicode"))
}

fn reject_reserved_or_directory(path: &Path) -> DbResult<&str> {
    let text = path_text(path)?;
    if text
        .trim_matches(rv_core::is_ecmascript_whitespace)
        .is_empty()
    {
        return Err(DatabaseError::invalid_input(
            "Database path must not be empty",
        ));
    }
    if text == ":memory:" || text.starts_with("file:") {
        return Err(DatabaseError::invalid_input(format!(
            "Reserved SQLite URI or pseudo-path rejected: {text}"
        )));
    }
    if path.is_dir() {
        return Err(DatabaseError::invalid_input(format!(
            "Database path points to a directory: {text}"
        )));
    }
    Ok(text)
}

fn main_schema_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.prepare_cached("PRAGMA main.schema_version")?
        .query_row((), |row| row.get(0))
}

/// The writer connection, locked. Dropping it advances the database's data revision
/// whenever DML (`total_changes()`) or DDL (`PRAGMA main.schema_version`) modified state.
pub struct WriterGuard<'a> {
    guard: MutexGuard<'a, Connection>,
    shared: &'a Shared,
}

impl std::fmt::Debug for WriterGuard<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriterGuard")
            .field("revision", &self.shared.revision.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Deref for WriterGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.guard
    }
}

impl DerefMut for WriterGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.guard
    }
}

impl Drop for WriterGuard<'_> {
    fn drop(&mut self) {
        // Every in-process write/DDL goes through the writer, and readers are `query_only`.
        // Tracking both `total_changes()` (DML) and `PRAGMA main.schema_version` (DDL) ensures
        // caches invalidate on table renames, drops, and schema changes as well as row writes.
        let changes = self.guard.total_changes();
        let prev_changes = self.shared.last_changes.swap(changes, Ordering::Relaxed);
        let prev_schema = self.shared.last_schema.load(Ordering::Relaxed);
        let schema =
            main_schema_version(&self.guard).unwrap_or_else(|_| prev_schema.wrapping_add(1));
        if schema != prev_schema {
            self.shared.last_schema.store(schema, Ordering::Relaxed);
        }
        if changes != prev_changes || schema != prev_schema {
            self.shared.revision.fetch_add(1, Ordering::AcqRel);
        }
    }
}

/// How the reader pool has been used, for diagnostics and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReaderPoolStats {
    /// Connections the pool may open (0 when reads use the writer).
    pub capacity: usize,
    /// Connections opened so far.
    pub opened: usize,
    /// Read calls served by a pooled connection.
    pub reads_served: u64,
    /// Read calls that fell back to the writer because a reader could not be opened.
    pub writer_fallbacks: u64,
}

#[derive(Default)]
struct ReaderPoolState {
    idle: Vec<Connection>,
    opened: usize,
}

struct ReaderPool {
    path: PathBuf,
    capacity: usize,
    state: Mutex<ReaderPoolState>,
    returned: Condvar,
    reads_served: AtomicU64,
    writer_fallbacks: AtomicU64,
    /// Set once a reader fails to open, so later reads go straight to the writer.
    disabled: AtomicBool,
}

enum ReaderSlot {
    Idle(Connection),
    Open,
}

impl ReaderPool {
    fn new(path: PathBuf, capacity: usize) -> Self {
        Self {
            path,
            capacity,
            state: Mutex::new(ReaderPoolState::default()),
            returned: Condvar::new(),
            reads_served: AtomicU64::new(0),
            writer_fallbacks: AtomicU64::new(0),
            disabled: AtomicBool::new(false),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ReaderPoolState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Takes an idle reader, reserves a slot for a new one, or waits for one to come back.
    fn acquire(&self, telemetry: &InvocationMetricsRegistry) -> DbResult<Connection> {
        let started = Instant::now();
        let mut waited = false;
        let mut state = self.lock_state();
        let slot = loop {
            if let Some(conn) = state.idle.pop() {
                break ReaderSlot::Idle(conn);
            }
            if state.opened < self.capacity {
                state.opened += 1;
                break ReaderSlot::Open;
            }
            waited = true;
            state = self
                .returned
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        };
        drop(state);
        let wait_us = if waited {
            u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
        } else {
            0
        };
        telemetry.record_db_lock(wait_us);
        match slot {
            ReaderSlot::Idle(conn) => Ok(conn),
            ReaderSlot::Open => open_reader(&self.path).inspect_err(|_| {
                self.disabled.store(true, Ordering::Release);
                self.lock_state().opened -= 1;
                self.returned.notify_all();
            }),
        }
    }

    fn release(&self, conn: Connection) {
        self.lock_state().idle.push(conn);
        self.returned.notify_one();
    }

    fn discard(&self, conn: Connection) {
        drop(conn);
        self.lock_state().opened -= 1;
        self.returned.notify_one();
    }

    fn stats(&self) -> ReaderPoolStats {
        ReaderPoolStats {
            capacity: self.capacity,
            opened: self.lock_state().opened,
            reads_served: self.reads_served.load(Ordering::Relaxed),
            writer_fallbacks: self.writer_fallbacks.load(Ordering::Relaxed),
        }
    }
}

/// A reader on loan from the pool; it goes back on drop, even when the read panicked.
struct PooledReader<'a> {
    pool: &'a ReaderPool,
    conn: Option<Connection>,
}

impl Drop for PooledReader<'_> {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        // A reader left inside a transaction would pin an old WAL snapshot; replace it.
        if conn.is_autocommit() && !std::thread::panicking() {
            self.pool.release(conn);
        } else {
            self.pool.discard(conn);
        }
    }
}

fn open_reader(path: &Path) -> DbResult<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.pragma_update(None, "mmap_size", SQLITE_MMAP_SIZE_BYTES)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", SQLITE_CACHE_SIZE_KIB)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
    Ok(conn)
}

/// State every clone of a [`LibraryDatabase`] shares.
struct Shared {
    readers: Option<ReaderPool>,
    revision: AtomicU64,
    last_changes: AtomicU64,
    last_schema: AtomicI64,
    stats: StatsCache,
}

#[derive(Clone)]
pub struct LibraryDatabase {
    conn: Arc<Mutex<Connection>>,
    telemetry: Arc<InvocationMetricsRegistry>,
    default_worklist_id: i64,
    is_memory: bool,
    shared: Arc<Shared>,
}

pub type LibraryDatabaseHandle = LibraryDatabase;

impl std::fmt::Debug for LibraryDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryDatabase")
            .field("default_worklist_id", &self.default_worklist_id)
            .field("is_memory", &self.is_memory)
            .finish_non_exhaustive()
    }
}

impl LibraryDatabase {
    pub fn sqlite_version(&self) -> &'static str {
        sqlite_version()
    }

    pub fn default_worklist_id(&self) -> i64 {
        self.default_worklist_id
    }

    pub fn is_in_memory(&self) -> bool {
        self.is_memory
    }

    pub fn connection(&self) -> &Arc<Mutex<Connection>> {
        &self.conn
    }

    /// Shared lock-free telemetry registry recording DB and service metrics.
    pub fn telemetry(&self) -> &Arc<InvocationMetricsRegistry> {
        &self.telemetry
    }

    /// Point-in-time snapshot of all recorded database and operation metrics.
    pub fn telemetry_snapshot(&self) -> TelemetrySnapshot {
        self.telemetry.snapshot()
    }

    /// Reset all recorded telemetry counters and latency histograms.
    pub fn reset_telemetry(&self) {
        self.telemetry.reset();
    }

    /// Locks the writer connection. Reads that do not need to see this caller's uncommitted
    /// writes should use [`Self::with_read`] instead.
    pub fn lock_conn(&self) -> DbResult<WriterGuard<'_>> {
        let guard = self.lock_writer()?;
        Ok(WriterGuard {
            guard,
            shared: &self.shared,
        })
    }

    fn lock_writer(&self) -> DbResult<MutexGuard<'_, Connection>> {
        match self.conn.try_lock() {
            Ok(guard) => {
                self.telemetry.record_db_lock(0);
                Ok(guard)
            }
            Err(TryLockError::Poisoned(error)) => Err(DatabaseError::io(format!(
                "SQLite connection mutex poisoned: {error}"
            ))),
            Err(TryLockError::WouldBlock) => {
                let wait_started = Instant::now();
                let guard = self.conn.lock().map_err(|error| {
                    DatabaseError::io(format!("SQLite connection mutex poisoned: {error}"))
                })?;
                let wait_us = u64::try_from(wait_started.elapsed().as_micros()).unwrap_or(u64::MAX);
                self.telemetry.record_db_lock(wait_us);
                Ok(guard)
            }
        }
    }

    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> DbResult<T>) -> DbResult<T> {
        let guard = self.lock_conn()?;
        f(&guard)
    }

    /// Runs read-only `f` on a pooled `query_only` reader when the database is a file, or on
    /// the writer when it is in memory. A file reader sees the last committed state, never the
    /// caller's own open transaction, and runs all of `f` in one read transaction so a page and
    /// its count come from the same snapshot.
    pub fn with_read<T>(&self, f: impl FnOnce(&Connection) -> DbResult<T>) -> DbResult<T> {
        let Some(pool) = self
            .shared
            .readers
            .as_ref()
            .filter(|pool| !pool.disabled.load(Ordering::Acquire))
        else {
            let guard = self.lock_writer()?;
            return f(&guard);
        };
        let conn = match pool.acquire(&self.telemetry) {
            Ok(conn) => conn,
            Err(error) => {
                pool.writer_fallbacks.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(%error, "read-only SQLite connection unavailable; reading on the writer");
                let guard = self.lock_writer()?;
                return f(&guard);
            }
        };
        pool.reads_served.fetch_add(1, Ordering::Relaxed);
        let mut reader = PooledReader {
            pool,
            conn: Some(conn),
        };
        let conn = reader.conn.as_mut().expect("reader taken above");
        read_in_transaction(conn, f)
    }

    /// Reader-pool usage. `capacity` is 0 for in-memory databases.
    pub fn reader_pool_stats(&self) -> ReaderPoolStats {
        self.shared
            .readers
            .as_ref()
            .map(ReaderPool::stats)
            .unwrap_or_default()
    }

    /// Monotonic revision of the library data and schema, bumped whenever a writer lock
    /// observes DML (`total_changes()`) or DDL (`PRAGMA main.schema_version`) changes.
    pub fn data_revision(&self) -> u64 {
        self.shared.revision.load(Ordering::Acquire)
    }

    pub(crate) fn stats_cache(&self) -> &StatsCache {
        &self.shared.stats
    }

    pub fn with_conn_mut<T>(&self, f: impl FnOnce(&mut Connection) -> DbResult<T>) -> DbResult<T> {
        let mut guard = self.lock_conn()?;
        f(&mut guard)
    }

    /// Runs `f` inside one transaction. `f` must not lock this handle again.
    pub fn with_transaction<T>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> DbResult<T>,
    ) -> DbResult<T> {
        let mut guard = self.lock_conn()?;
        self.telemetry.record_db_transaction();
        let tx = guard.transaction()?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    pub fn open(db_path: impl AsRef<Path>) -> DbResult<Self> {
        Self::open_with_telemetry(db_path, Arc::new(InvocationMetricsRegistry::new()))
    }

    pub fn open_with_telemetry(
        db_path: impl AsRef<Path>,
        telemetry: Arc<InvocationMetricsRegistry>,
    ) -> DbResult<Self> {
        let path = db_path.as_ref();
        validate_database_path(path)?;
        let text = path_text(path)?;
        tracing::debug!(path = text, "opening library database");
        let conn = Connection::open(path)?;
        // Readers open lazily; resolve the path now so a later working-directory change
        // cannot point them at another file.
        let reader_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Self::finish(conn, Some(reader_path), telemetry)
    }

    pub fn open_in_memory() -> DbResult<Self> {
        Self::open_in_memory_with_telemetry(Arc::new(InvocationMetricsRegistry::new()))
    }

    pub fn open_in_memory_with_telemetry(
        telemetry: Arc<InvocationMetricsRegistry>,
    ) -> DbResult<Self> {
        tracing::debug!("opening in-memory library database");
        let conn = Connection::open_in_memory()?;
        Self::finish(conn, None, telemetry)
    }

    fn finish(
        conn: Connection,
        file_path: Option<PathBuf>,
        telemetry: Arc<InvocationMetricsRegistry>,
    ) -> DbResult<Self> {
        let is_memory = file_path.is_none();
        telemetry.set_default_slow_call_hook(Arc::new(
            |operation, category, elapsed_us, threshold_us, is_error| {
                tracing::warn!(
                    operation = %operation,
                    category = category.as_str(),
                    elapsed_us,
                    threshold_us,
                    is_error,
                    "slow invocation exceeded latency threshold"
                );
            },
        ));
        if !is_memory {
            // `journal_mode` returns a row; `pragma_update` goes through `sqlite3_exec`.
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "mmap_size", SQLITE_MMAP_SIZE_BYTES)?;
            conn.pragma_update(None, "journal_size_limit", SQLITE_JOURNAL_SIZE_LIMIT_BYTES)?;
        }
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "cache_size", SQLITE_CACHE_SIZE_KIB)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
        let mut conn = conn;
        run_schema_migrations(&mut conn)?;
        let default_worklist_id = ensure_default_worklist(&mut conn)?;
        let last_changes = AtomicU64::new(conn.total_changes());
        let last_schema = AtomicI64::new(main_schema_version(&conn).unwrap_or(0));
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            telemetry,
            default_worklist_id,
            is_memory,
            shared: Arc::new(Shared {
                readers: file_path.map(|path| ReaderPool::new(path, READER_POOL_CAPACITY)),
                revision: AtomicU64::new(0),
                last_changes,
                last_schema,
                stats: StatsCache::default(),
            }),
        })
    }
}

fn read_in_transaction<T>(
    conn: &mut Connection,
    f: impl FnOnce(&Connection) -> DbResult<T>,
) -> DbResult<T> {
    let tx = conn.transaction()?;
    let value = f(&tx)?;
    // Ending a read transaction cannot lose data; commit just releases the snapshot.
    tx.commit()?;
    Ok(value)
}
