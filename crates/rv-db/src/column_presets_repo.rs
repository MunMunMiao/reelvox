//! SQLite persistence for playlist column presets (`column_presets`) and per-playlist
//! overrides (`worklist_column_overrides`, cascade-deleted with `worklists`).

use crate::connection::LibraryDatabase;
use crate::schema::{DatabaseError, DbResult, now_iso};
use rusqlite::{Connection, OptionalExtension};
use rv_core::{
    CORE_COLUMN_IDS, ColumnId, ColumnPreset, ColumnWidthMode, CreateColumnPresetParams,
    SetWorklistColumnsParams, UpdateColumnPresetParams, WorklistColumnOverride,
    is_ecmascript_whitespace, normalize_visible_columns,
};

pub const DEFAULT_COLUMN_PRESET_NAME: &str = "标准列表";

fn parse_width_mode(raw: &str) -> ColumnWidthMode {
    match raw {
        "fixed" => ColumnWidthMode::Fixed,
        _ => ColumnWidthMode::Adaptive,
    }
}

fn parse_columns_json(raw: &str) -> Vec<ColumnId> {
    serde_json::from_str::<Vec<ColumnId>>(raw)
        .map(|cols| normalize_visible_columns(&cols))
        .unwrap_or_else(|_| CORE_COLUMN_IDS.to_vec())
}

fn encode_columns_json(columns: &[ColumnId]) -> DbResult<String> {
    if columns.is_empty() {
        return Err(DatabaseError::invalid_input(
            "Column preset must contain at least one visible column",
        ));
    }
    let normalized = normalize_visible_columns(columns);
    serde_json::to_string(&normalized)
        .map_err(|err| DatabaseError::io(format!("failed to serialize column ids: {err}")))
}

fn read_column_preset_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ColumnPreset> {
    let cols_raw: String = row.get(3)?;
    let mode_raw: String = row.get(4)?;
    Ok(ColumnPreset {
        id: row.get(0)?,
        name: row.get(1)?,
        is_default: row.get::<_, i64>(2)? != 0,
        columns: parse_columns_json(&cols_raw),
        width_mode: parse_width_mode(&mode_raw),
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

/// Ensures at least one default [`ColumnPreset`] exists in `column_presets`.
pub fn ensure_default_column_preset(conn: &Connection) -> DbResult<i64> {
    if let Some(id) = conn
        .query_row(
            r#"SELECT "id" FROM "column_presets" WHERE "is_default" = 1 ORDER BY "id" ASC LIMIT 1"#,
            (),
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    if let Some(first_id) = conn
        .query_row(
            r#"SELECT "id" FROM "column_presets" ORDER BY "id" ASC LIMIT 1"#,
            (),
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    {
        conn.execute(
            r#"UPDATE "column_presets" SET "is_default" = 1 WHERE "id" = ?1"#,
            [first_id],
        )?;
        return Ok(first_id);
    }
    let now = now_iso();
    let cols_json = encode_columns_json(&CORE_COLUMN_IDS)?;
    conn.execute(
        r#"INSERT INTO "column_presets" ("name", "is_default", "columns_json", "width_mode", "created_at", "updated_at")
           VALUES (?1, 1, ?2, 'adaptive', ?3, ?4)"#,
        rusqlite::params![DEFAULT_COLUMN_PRESET_NAME, cols_json, now, now],
    )?;
    Ok(conn.last_insert_rowid())
}

#[derive(Clone, Debug)]
pub struct ColumnPresetsService {
    handle: LibraryDatabase,
}

impl ColumnPresetsService {
    pub fn new(handle: LibraryDatabase) -> Self {
        Self { handle }
    }

    pub fn list_presets(&self) -> DbResult<Vec<ColumnPreset>> {
        self.handle.with_read(|conn| {
            let mut stmt = conn.prepare_cached(
                r#"SELECT "id", "name", "is_default", "columns_json", "width_mode", "created_at", "updated_at"
                   FROM "column_presets"
                   ORDER BY "is_default" DESC, "id" ASC"#,
            )?;
            let rows = stmt.query_map((), read_column_preset_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn create_preset(&self, params: &CreateColumnPresetParams) -> DbResult<ColumnPreset> {
        let name = params.name.trim_matches(is_ecmascript_whitespace);
        if name.is_empty() {
            return Err(DatabaseError::invalid_input(
                "Column preset name must not be empty",
            ));
        }
        let cols_json = encode_columns_json(&params.columns)?;
        self.handle.with_transaction(|tx| {
            let now = now_iso();
            let any_existing: Option<i64> = tx
                .query_row(
                    r#"SELECT "id" FROM "column_presets" LIMIT 1"#,
                    (),
                    |r| r.get(0),
                )
                .optional()?;
            let make_default = params.set_as_default || any_existing.is_none();
            if make_default {
                tx.execute(r#"UPDATE "column_presets" SET "is_default" = 0"#, ())?;
            }
            tx.execute(
                r#"INSERT INTO "column_presets" ("name", "is_default", "columns_json", "width_mode", "created_at", "updated_at")
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6)"#,
                rusqlite::params![
                    name,
                    i64::from(make_default),
                    cols_json,
                    params.width_mode.as_str(),
                    now,
                    now
                ],
            )?;
            let id = tx.last_insert_rowid();
            get_preset_on_conn(tx, id)
        })
    }

    pub fn update_preset(&self, params: &UpdateColumnPresetParams) -> DbResult<ColumnPreset> {
        self.handle.with_transaction(|tx| {
            let current = get_preset_on_conn(tx, params.id)?;
            let next_name = match params.name.as_deref() {
                Some(raw) => {
                    let trimmed = raw.trim_matches(is_ecmascript_whitespace);
                    if trimmed.is_empty() {
                        return Err(DatabaseError::invalid_input(
                            "Column preset name must not be empty",
                        ));
                    }
                    trimmed.to_owned()
                }
                None => current.name,
            };
            let next_cols_json = match params.columns.as_deref() {
                Some(cols) => encode_columns_json(cols)?,
                None => encode_columns_json(&current.columns)?,
            };
            let next_mode = params.width_mode.unwrap_or(current.width_mode);
            let next_default = if params.is_default == Some(true) {
                tx.execute(r#"UPDATE "column_presets" SET "is_default" = 0"#, ())?;
                true
            } else {
                current.is_default
            };
            let now = now_iso();
            tx.execute(
                r#"UPDATE "column_presets"
                   SET "name" = ?1, "is_default" = ?2, "columns_json" = ?3, "width_mode" = ?4, "updated_at" = ?5
                   WHERE "id" = ?6"#,
                rusqlite::params![
                    next_name,
                    i64::from(next_default),
                    next_cols_json,
                    next_mode.as_str(),
                    now,
                    params.id
                ],
            )?;
            get_preset_on_conn(tx, params.id)
        })
    }

    pub fn delete_preset(&self, id: i64) -> DbResult<()> {
        self.handle.with_transaction(|tx| {
            let target = get_preset_on_conn(tx, id)?;
            if target.is_default {
                return Err(DatabaseError::constraint(
                    "Cannot delete the default column preset",
                ));
            }
            tx.execute(r#"DELETE FROM "column_presets" WHERE "id" = ?1"#, [id])?;
            Ok(())
        })
    }

    pub fn get_worklist_override(
        &self,
        worklist_id: i64,
    ) -> DbResult<Option<WorklistColumnOverride>> {
        self.handle.with_read(|conn| {
            let mut stmt = conn.prepare_cached(
                r#"SELECT "worklist_id", "preset_id", "columns_json", "width_mode", "updated_at"
                   FROM "worklist_column_overrides"
                   WHERE "worklist_id" = ?1 LIMIT 1"#,
            )?;
            stmt.query_row([worklist_id], |row| {
                let cols_raw: String = row.get(2)?;
                let mode_raw: String = row.get(3)?;
                Ok(WorklistColumnOverride {
                    worklist_id: row.get(0)?,
                    preset_id: row.get(1)?,
                    columns: parse_columns_json(&cols_raw),
                    width_mode: parse_width_mode(&mode_raw),
                    updated_at: row.get(4)?,
                })
            })
            .optional()
            .map_err(DatabaseError::from)
        })
    }

    pub fn set_worklist_override(
        &self,
        params: &SetWorklistColumnsParams,
    ) -> DbResult<WorklistColumnOverride> {
        let cols_json = encode_columns_json(&params.columns)?;
        self.handle.with_transaction(|tx| {
            let exists: Option<i64> = tx
                .query_row(
                    r#"SELECT "id" FROM "worklists" WHERE "id" = ?1 LIMIT 1"#,
                    [params.worklist_id],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(DatabaseError::not_found(format!(
                    "Worklist {} not found",
                    params.worklist_id
                )));
            }
            let now = now_iso();
            tx.execute(
                r#"INSERT INTO "worklist_column_overrides" ("worklist_id", "preset_id", "columns_json", "width_mode", "updated_at")
                   VALUES (?1, ?2, ?3, ?4, ?5)
                   ON CONFLICT("worklist_id") DO UPDATE SET
                     "preset_id" = excluded."preset_id",
                     "columns_json" = excluded."columns_json",
                     "width_mode" = excluded."width_mode",
                     "updated_at" = excluded."updated_at""#,
                rusqlite::params![
                    params.worklist_id,
                    params.preset_id,
                    cols_json,
                    params.width_mode.as_str(),
                    now
                ],
            )?;
            Ok(WorklistColumnOverride {
                worklist_id: params.worklist_id,
                preset_id: params.preset_id,
                columns: normalize_visible_columns(&params.columns),
                width_mode: params.width_mode,
                updated_at: now,
            })
        })
    }

    pub fn clear_worklist_override(&self, worklist_id: i64) -> DbResult<usize> {
        self.handle.with_transaction(|tx| {
            let deleted = tx.execute(
                r#"DELETE FROM "worklist_column_overrides" WHERE "worklist_id" = ?1"#,
                [worklist_id],
            )?;
            Ok(deleted)
        })
    }
}

fn get_preset_on_conn(conn: &Connection, id: i64) -> DbResult<ColumnPreset> {
    conn.query_row(
        r#"SELECT "id", "name", "is_default", "columns_json", "width_mode", "created_at", "updated_at"
           FROM "column_presets" WHERE "id" = ?1 LIMIT 1"#,
        [id],
        read_column_preset_row,
    )
    .optional()?
    .ok_or_else(|| DatabaseError::not_found(format!("Column preset {id} not found")))
}
