//! Settings service. Missing, corrupt, and out-of-range rows fall back to
//! `AppSettings::default()`. `set` ignores absent and JSON-null patch fields.

use crate::connection::LibraryDatabase;
use crate::library_repo::{delete_setting_on_conn, set_setting_on_conn};
use crate::schema::{DatabaseError, DbResult};
use rusqlite::OptionalExtension;
use rv_core::{
    AppSettings, InvocationMetricsRegistry, LibrarySettings, MetricOp, NetworkProxySettings,
    PlaybackSettings, SettingsKey, SettingsPatch, TranscodePresetConfig, WorkspaceState,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdateResult {
    pub settings: AppSettings,
    pub changed_keys: Vec<SettingsKey>,
}

#[derive(Clone, Debug)]
pub struct SettingsService {
    handle: LibraryDatabase,
}

impl SettingsService {
    pub fn new(handle: LibraryDatabase) -> Self {
        Self { handle }
    }

    pub fn get(&self) -> DbResult<AppSettings> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(MetricOp::SettingsGet, || {
            self.handle
                .with_conn(|conn| Ok(load_settings_inner(conn, telemetry, true)?.0))
        })
    }

    /// Reads all settings plus the unparsed `"workspace"` JSON string in a single query,
    /// skipping redundant `WorkspaceState` deserialization when the caller runs its own validator.
    pub fn get_with_raw_workspace(&self) -> DbResult<(AppSettings, Option<String>)> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(MetricOp::SettingsGet, || {
            self.handle
                .with_conn(|conn| load_settings_inner(conn, telemetry, false))
        })
    }

    /// Reads only the `"playback"` setting row via primary-key lookup.
    pub fn get_playback(&self) -> DbResult<PlaybackSettings> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(MetricOp::SettingsGet, || {
            self.handle.with_conn(|conn| {
                let mut stmt = conn.prepare_cached(
                    r#"SELECT "value" FROM "settings" WHERE "key" = 'playback' LIMIT 1"#,
                )?;
                let raw: Option<String> = stmt.query_row((), |row| row.get(0)).optional()?;
                telemetry.record_db_query(usize::from(raw.is_some()));
                let fallback = AppSettings::default().playback;
                Ok(raw
                    .as_deref()
                    .and_then(|json| serde_json::from_str::<PlaybackSettings>(json).ok())
                    .filter(playback_ok)
                    .unwrap_or(fallback))
            })
        })
    }

    pub fn set(&self, patch: SettingsPatch) -> DbResult<SettingsUpdateResult> {
        self.set_inner(patch, true).map(|(result, _)| result)
    }

    pub fn set_with_raw_workspace(
        &self,
        patch: SettingsPatch,
    ) -> DbResult<(SettingsUpdateResult, Option<String>)> {
        self.set_inner(patch, false)
    }

    fn set_inner(
        &self,
        patch: SettingsPatch,
        parse_workspace: bool,
    ) -> DbResult<(SettingsUpdateResult, Option<String>)> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(MetricOp::SettingsSet, || {
            if let Some(Some(library)) = patch.library.as_ref()
                && let Some(message) = library_error(library)
            {
                return Err(DatabaseError::invalid_input(message));
            }
            if let Some(Some(playback)) = patch.playback.as_ref()
                && let Some(message) = playback_error(playback)
            {
                return Err(DatabaseError::invalid_input(message));
            }
            if let Some(Some(proxy)) = patch.proxy.as_ref()
                && let Some(message) = proxy_error(proxy)
            {
                return Err(DatabaseError::invalid_input(message));
            }
            if let Some(Some(presets)) = patch.transcode_presets.as_ref()
                && let Some(message) = transcode_presets_error(presets)
            {
                return Err(DatabaseError::invalid_input(message));
            }
            if let Some(Some(workspace)) = patch.workspace.as_ref()
                && !workspace_ok(workspace)
            {
                return Err(DatabaseError::invalid_input(
                    "workspace is out of range or schema-invalid",
                ));
            }

            self.handle.with_transaction(|tx| {
                let mut changed = Vec::new();
                macro_rules! save_opt {
                    ($field:expr, $key:expr) => {
                        if let Some(Some(value)) = $field.as_ref() {
                            persist(tx, telemetry, $key, value, &mut changed)?;
                        }
                    };
                }
                save_opt!(patch.locale, SettingsKey::Locale);
                save_opt!(patch.theme, SettingsKey::Theme);
                save_opt!(patch.color_theme, SettingsKey::ColorTheme);
                save_opt!(patch.ui_font_size, SettingsKey::UiFontSize);
                save_opt!(patch.library, SettingsKey::Library);
                save_opt!(patch.playback, SettingsKey::Playback);
                save_opt!(patch.proxy, SettingsKey::Proxy);
                save_opt!(patch.lyrics, SettingsKey::Lyrics);
                save_opt!(patch.transcode_presets, SettingsKey::TranscodePresets);
                save_opt!(patch.diagnostics, SettingsKey::Diagnostics);
                save_opt!(patch.workspace, SettingsKey::Workspace);
                let (settings, raw_workspace) =
                    load_settings_inner(tx, telemetry, parse_workspace)?;
                Ok((
                    SettingsUpdateResult {
                        settings,
                        changed_keys: changed,
                    },
                    raw_workspace,
                ))
            })
        })
    }

    pub fn reset(&self, keys: Vec<SettingsKey>) -> DbResult<SettingsUpdateResult> {
        self.reset_inner(keys, true).map(|(result, _)| result)
    }

    pub fn reset_with_raw_workspace(
        &self,
        keys: Vec<SettingsKey>,
    ) -> DbResult<(SettingsUpdateResult, Option<String>)> {
        self.reset_inner(keys, false)
    }

    fn reset_inner(
        &self,
        keys: Vec<SettingsKey>,
        parse_workspace: bool,
    ) -> DbResult<(SettingsUpdateResult, Option<String>)> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(MetricOp::SettingsReset, || {
            let mut seen = HashSet::with_capacity(keys.len());
            let unique = keys
                .into_iter()
                .filter(|key| seen.insert(*key))
                .collect::<Vec<_>>();
            self.handle.with_transaction(|tx| {
                for key in &unique {
                    let removed = delete_setting_on_conn(tx, settings_key_name(*key))?;
                    telemetry.record_db_write(removed);
                }
                let (settings, raw_workspace) =
                    load_settings_inner(tx, telemetry, parse_workspace)?;
                Ok((
                    SettingsUpdateResult {
                        settings,
                        changed_keys: unique,
                    },
                    raw_workspace,
                ))
            })
        })
    }
}

fn load_settings_inner(
    conn: &rusqlite::Connection,
    telemetry: &InvocationMetricsRegistry,
    parse_workspace: bool,
) -> DbResult<(AppSettings, Option<String>)> {
    // Use B-tree range predicates so SQLite skips `__ai_meta__:*` compaction checkpoints
    // stored in `settings` without scanning their payloads.
    let mut stmt = conn.prepare_cached(
        r#"SELECT "key", "value" FROM "settings" WHERE "key" < '__ai_meta__:' OR "key" >= '__ai_meta__;'"#,
    )?;
    let rows = stmt.query_map((), |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut raw_map = HashMap::with_capacity(11);
    let mut row_count = 0usize;
    for row in rows {
        let (key, value) = row?;
        raw_map.insert(key, value);
        row_count += 1;
    }
    telemetry.record_db_query(row_count);

    let defaults = AppSettings::default();
    let workspace = if parse_workspace {
        decode_field(
            &raw_map,
            SettingsKey::Workspace,
            defaults.workspace,
            workspace_ok,
        )
    } else {
        defaults.workspace
    };
    let raw_workspace = raw_map.remove(settings_key_name(SettingsKey::Workspace));
    let settings = AppSettings {
        locale: decode_field(&raw_map, SettingsKey::Locale, defaults.locale, |_| true),
        theme: decode_field(&raw_map, SettingsKey::Theme, defaults.theme, |_| true),
        color_theme: decode_field(
            &raw_map,
            SettingsKey::ColorTheme,
            defaults.color_theme,
            |_| true,
        ),
        ui_font_size: decode_field(
            &raw_map,
            SettingsKey::UiFontSize,
            defaults.ui_font_size,
            |_| true,
        ),
        library: decode_field(&raw_map, SettingsKey::Library, defaults.library, library_ok),
        playback: decode_field(
            &raw_map,
            SettingsKey::Playback,
            defaults.playback,
            playback_ok,
        ),
        proxy: decode_field(&raw_map, SettingsKey::Proxy, defaults.proxy, |p| {
            proxy_error(p).is_none()
        }),
        lyrics: decode_field(&raw_map, SettingsKey::Lyrics, defaults.lyrics, |_| true),
        transcode_presets: decode_field(
            &raw_map,
            SettingsKey::TranscodePresets,
            defaults.transcode_presets,
            |p| transcode_presets_error(p).is_none(),
        ),
        diagnostics: decode_field(
            &raw_map,
            SettingsKey::Diagnostics,
            defaults.diagnostics,
            |_| true,
        ),
        workspace,
    };
    Ok((settings, raw_workspace))
}

fn settings_key_name(key: SettingsKey) -> &'static str {
    match key {
        SettingsKey::Locale => "locale",
        SettingsKey::Theme => "theme",
        SettingsKey::ColorTheme => "colorTheme",
        SettingsKey::UiFontSize => "uiFontSize",
        SettingsKey::Library => "library",
        SettingsKey::Playback => "playback",
        SettingsKey::Proxy => "proxy",
        SettingsKey::Lyrics => "lyrics",
        SettingsKey::TranscodePresets => "transcodePresets",
        SettingsKey::Diagnostics => "diagnostics",
        SettingsKey::Workspace => "workspace",
    }
}

fn decode_field<T, F>(
    raw_map: &HashMap<String, String>,
    key: SettingsKey,
    fallback: T,
    valid: F,
) -> T
where
    T: DeserializeOwned,
    F: Fn(&T) -> bool,
{
    match raw_map.get(settings_key_name(key)) {
        None => fallback,
        Some(raw) => match serde_json::from_str::<T>(raw) {
            Ok(value) if valid(&value) => value,
            _ => fallback,
        },
    }
}

fn persist<T: Serialize>(
    conn: &rusqlite::Connection,
    telemetry: &InvocationMetricsRegistry,
    key: SettingsKey,
    value: &T,
    changed: &mut Vec<SettingsKey>,
) -> DbResult<()> {
    let json = serde_json::to_string(value)
        .map_err(|error| DatabaseError::io(format!("failed to encode settings value: {error}")))?;
    set_setting_on_conn(conn, settings_key_name(key), &json)?;
    telemetry.record_db_write(1);
    changed.push(key);
    Ok(())
}

fn library_error(library: &LibrarySettings) -> Option<&'static str> {
    if library.columns.is_empty() {
        return Some("library.columns must not be empty");
    }
    if library
        .column_widths
        .values()
        .any(|value| !(32..=2000).contains(value))
    {
        return Some("library.columnWidths values must be integers from 32 to 2000");
    }
    if library
        .column_weights
        .values()
        .any(|value| !(1..=1000).contains(value))
    {
        return Some("library.columnWeights values must be integers from 1 to 1000");
    }
    None
}

fn library_ok(library: &LibrarySettings) -> bool {
    library_error(library).is_none()
}

fn playback_error(playback: &PlaybackSettings) -> Option<&'static str> {
    if !playback.volume.is_finite() || !(0.0..=1.0).contains(&playback.volume) {
        return Some("playback.volume must be a finite number from 0 to 1");
    }
    if playback.cache_limit_bytes.is_some_and(|value| value < 0) {
        return Some("playback.cacheLimitBytes must be a non-negative integer");
    }
    if playback
        .cover_cache_limit_bytes
        .is_some_and(|value| value < 0)
    {
        return Some("playback.coverCacheLimitBytes must be a non-negative integer");
    }
    None
}

fn playback_ok(playback: &PlaybackSettings) -> bool {
    playback_error(playback).is_none()
}

fn proxy_error(proxy: &NetworkProxySettings) -> Option<&'static str> {
    if let NetworkProxySettings::Custom(cfg) = proxy
        && let Err(msg) = cfg.proxy_url()
    {
        return Some(msg);
    }
    None
}

fn transcode_presets_error(presets: &[TranscodePresetConfig]) -> Option<&'static str> {
    let mut ids = HashSet::with_capacity(presets.len());
    for preset in presets {
        if preset.id.trim().is_empty() || preset.name.trim().is_empty() {
            return Some("transcode preset id and name must not be empty");
        }
        if !ids.insert(preset.id.as_str()) {
            return Some("transcode preset ids must be unique");
        }
    }
    None
}

fn workspace_ok(state: &WorkspaceState) -> bool {
    state.validate().is_ok()
}
