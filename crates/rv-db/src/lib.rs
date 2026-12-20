//! SQLite library store, schema migrations, BLAKE3 identity, repository, and settings.
//!
//! `rv-db` owns the connection, the migrations and the library and settings tables
//! (`tracks`, `worklists`, `worklist_tracks`, `library_roots`, `settings`, FTS); no other crate
//! issues SQL against them. Engine crates keep SQL for their own tables only
//! (`docs/project-decisions.md` #28); [`shared_rows`] serves the rows they need inside their
//! own transactions.

#![forbid(unsafe_code)]

pub mod column_presets_repo;
pub mod connection;
pub mod forensics_repo;
pub mod identity;
pub mod library_repo;
mod library_stats;
pub mod migrations;
pub mod scan_state;
pub mod schema;
mod selection_summary;
pub mod settings;
pub mod shared_rows;
pub mod worklist_order;

pub use column_presets_repo::{
    ColumnPresetsService, DEFAULT_COLUMN_PRESET_NAME, ensure_default_column_preset,
};
pub use connection::{
    LibraryDatabase, LibraryDatabaseHandle, READER_POOL_CAPACITY, ReaderPoolStats,
    STATEMENT_CACHE_CAPACITY, WriterGuard, sqlite_version, validate_database_path,
};
pub use identity::{
    ALBUM_KEY_DELIMITER, ALBUM_KEY_ESCAPE, CatalogFields, album_key, artist_key,
    below_root_patterns, blake3, compute_catalog_fields, cover_hash, escape_like, group_id,
    is_below, split_album_key, to_hex, trim_separators,
};
pub use library_repo::LibraryRepository;
pub use migrations::{
    CORE_TABLES_DDL, CURRENT_SCHEMA_VERSION, DEFAULT_WORKLIST_NAME, DROPPED_INDEXES, FTS_SCHEMA,
    LIBRARY_INDEXES_DDL, ensure_default_worklist, run_schema_migrations, table_exists,
};
pub use rusqlite::{Connection, OptionalExtension};
pub use scan_state::{TrackScanState, TrackStamp};
pub use schema::{
    ALL_ATTENTION_REASONS, ALL_SEARCH_COLUMNS, DatabaseError, DatabaseErrorCode, DbResult,
    FTS_MIN_CHARS, MAX_QUERY_LIMIT, MAX_SECONDARY_SORTS, MAX_TABLE_QUERY_LIMIT, NewTrack,
    TrackCoverSource, TrackQueryOptions, UpsertReport,
};
pub use settings::{SettingsService, SettingsUpdateResult};
pub use worklist_order::{
    POSITION_GAP, WORKLIST_ORDER_CONFLICT, merge_visible_order, plan_positions, restore_order,
    rewrites,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod worklist_tests;
