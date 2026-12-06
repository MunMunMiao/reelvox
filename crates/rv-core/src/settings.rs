//! Persisted application settings and partial patches.

use crate::columns::CORE_COLUMN_IDS;
use crate::ids::{ColumnId, LogLevel, PlaybackMode, SettingsKey, ThemePreference};
use crate::locale::Locale;
use crate::workspace::WorkspaceState;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySettings {
    pub columns: Vec<ColumnId>,
    pub column_widths: BTreeMap<String, i64>,
    #[serde(default)]
    pub auto_size_columns: bool,
    #[serde(default)]
    pub column_weights: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSettings {
    pub volume: f64,
    pub transcode_fallback: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    pub cache_limit_bytes: Option<i64>,
    #[serde(default)]
    pub mode: PlaybackMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupSettings {
    pub restore_workspace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticSettings {
    pub log_level: LogLevel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub locale: Locale,
    pub theme: ThemePreference,
    pub library: LibrarySettings,
    pub playback: PlaybackSettings,
    pub startup: StartupSettings,
    pub diagnostics: DiagnosticSettings,
    #[serde(default)]
    pub workspace: WorkspaceState,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            locale: Locale::EnUs,
            theme: ThemePreference::System,
            library: LibrarySettings {
                columns: CORE_COLUMN_IDS.to_vec(),
                column_widths: BTreeMap::new(),
                auto_size_columns: true,
                column_weights: BTreeMap::new(),
            },
            playback: PlaybackSettings {
                volume: 1.0,
                transcode_fallback: true,
                cache_limit_bytes: Some(512 * 1024 * 1024),
                mode: PlaybackMode::Sequential,
            },
            startup: StartupSettings {
                restore_workspace: true,
            },
            diagnostics: DiagnosticSettings {
                log_level: LogLevel::Info,
            },
            workspace: WorkspaceState::default(),
        }
    }
}

/// Settings as committed by one write, with the settings revision that write produced.
///
/// The revision is monotonic per process and bumped under the settings lock by every committed
/// write (`settings.set`, `settings.reset`), so a reader can order snapshots and
/// [`crate::SettingsChangedPayload`]s exactly. On the wire the settings fields are flattened
/// and `revision` is one additional field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    #[serde(flatten)]
    pub settings: AppSettings,
    #[serde(default)]
    pub revision: u64,
}

pub fn default_settings() -> AppSettings {
    AppSettings::default()
}

pub(crate) fn deserialize_optional_field<'de, T, D>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

/// Patch accepted by `settings.set`. `None` means absent, `Some(None)` means JSON null.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsPatch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_field"
    )]
    pub locale: Option<Option<Locale>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_field"
    )]
    pub theme: Option<Option<ThemePreference>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_field"
    )]
    pub library: Option<Option<LibrarySettings>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_field"
    )]
    pub playback: Option<Option<PlaybackSettings>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_field"
    )]
    pub startup: Option<Option<StartupSettings>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_field"
    )]
    pub diagnostics: Option<Option<DiagnosticSettings>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_field"
    )]
    pub workspace: Option<Option<WorkspaceState>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsResetParams {
    pub keys: Vec<SettingsKey>,
}
