//! About tab: version matrix, directories with inline clipboard copy, logs & diagnostics export,
//! platform-pruned keyboard shortcuts (`MonoKbd`), and licences.

use rv_ui_kit::theme::metrics;
use std::sync::Arc;

use crate::state::WorkbenchState;
use gpui_kit::base::{LogicalStyledExt as _, SelectableText, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Entity, IntoElement, Keystroke, Role, div, px};
use rv_app::AppService;
use rv_components::disclosure::Disclosure;
use rv_components::{
    AlertBanner, AlertTone, BadgeVariant, BrandMark, ControlSize, Divider, DividerTone, FieldRow,
    KeyValueRow, KeyValueTable, KeyValueTableRow, MetricStatCard, MetricStatRow, MonoButton,
    MonoButtonVariant, MonoClipboard, MonoKbd, SectionHeader, SettingsCard, StatusBadge,
    SurfaceCard, ToastTone,
};
use rv_core::{
    AppInfo, DiagnosticSettings, Locale, LogLevel, LogsStatus, SettingsPatch, SupportedPlatform,
};
use rv_ui_kit::theme::{MonoTheme, tabular_font_features};

use super::chrome::Probe;
use super::{SettingsDialogView, settings_bottom_spacer, settings_inset_x};
use rv_plugin_api::settings::{retry_banner, segmented_tabs_control};
use rv_ui_kit::format::format_bytes;

/// Tallest an expanded licence text grows before it scrolls.
const LICENCE_TEXT_MAX_H: gpui_kit::Pixels = px(240.);
const ABOUT_BRAND_SIZE: gpui_kit::Rems = gpui_kit::rems(48. / rv_core::REM_BASE_PX);
const ABOUT_KV_KEY_COL_W: gpui_kit::Rems = gpui_kit::rems(188. / rv_core::REM_BASE_PX);
const SHORTCUT_KV_KEY_COL_W: gpui_kit::Rems = gpui_kit::rems(240. / rv_core::REM_BASE_PX);

/// Lazy about-page data. Version probes run off the GPUI thread.
pub(super) struct AboutPane {
    /// `app.info`, filled after the background probe.
    pub info: Probe<AppInfo>,
    /// Latest log folder status.
    pub logs: Probe<LogsStatus>,
    /// Inline export result.
    pub export_status: Option<Result<String, String>>,
    /// True while a diagnostics bundle is being written.
    pub exporting: bool,
    /// Last log level applied to [`Self::logs`].
    pub seen_level: Option<LogLevel>,
    pub open_licence: Option<&'static str>,
    #[cfg(test)]
    pub(super) export_gate: Option<futures::channel::oneshot::Receiver<()>>,
    #[cfg(test)]
    pub(super) export_done: Option<futures::channel::oneshot::Sender<bool>>,
    #[cfg(test)]
    pub(super) exported_path: Option<std::path::PathBuf>,
    #[cfg(test)]
    pub(super) test_platform: Option<SupportedPlatform>,
}

impl AboutPane {
    pub(super) fn new() -> Self {
        Self {
            info: Probe::Idle,
            logs: Probe::Idle,
            export_status: None,
            exporting: false,
            seen_level: None,
            open_licence: None,
            #[cfg(test)]
            export_gate: None,
            #[cfg(test)]
            export_done: None,
            #[cfg(test)]
            exported_path: None,
            #[cfg(test)]
            test_platform: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShortcutEntry {
    pub id: &'static str,
    pub label: &'static str,
    pub keystroke: &'static str,
}

/// Platform-pruned keyboard shortcuts matching `crate::actions::bind_global_keys_for_platform`.
pub(super) fn platform_shortcuts(
    platform: SupportedPlatform,
    locale: Locale,
) -> Vec<ShortcutEntry> {
    let copy = rv_i18n::menu_copy(locale);
    let mac = platform == SupportedPlatform::Darwin;
    let mut list = vec![
        ShortcutEntry {
            id: "settings",
            label: copy.settings,
            keystroke: if mac { "cmd-," } else { "ctrl-," },
        },
        ShortcutEntry {
            id: "command-palette",
            label: copy.command_palette,
            keystroke: if mac { "cmd-shift-p" } else { "ctrl-shift-p" },
        },
        ShortcutEntry {
            id: "find-library",
            label: copy.find_in_library,
            keystroke: if mac { "cmd-k" } else { "ctrl-k" },
        },
        ShortcutEntry {
            id: "add-folder",
            label: copy.add_folder,
            keystroke: if mac { "cmd-o" } else { "ctrl-o" },
        },
        ShortcutEntry {
            id: "add-files",
            label: copy.add_files,
            keystroke: if mac { "cmd-shift-o" } else { "ctrl-shift-o" },
        },
        ShortcutEntry {
            id: "new-list",
            label: copy.new_list,
            keystroke: if mac { "cmd-n" } else { "ctrl-n" },
        },
        ShortcutEntry {
            id: "undo-tag-edit",
            label: copy.undo_tag_edit,
            keystroke: if mac { "cmd-shift-z" } else { "ctrl-shift-z" },
        },
        ShortcutEntry {
            id: "play-pause",
            label: copy.play_pause,
            keystroke: "space",
        },
        ShortcutEntry {
            id: "prev-track",
            label: copy.prev_track,
            keystroke: if mac { "cmd-left" } else { "ctrl-left" },
        },
        ShortcutEntry {
            id: "next-track",
            label: copy.next_track,
            keystroke: if mac { "cmd-right" } else { "ctrl-right" },
        },
        ShortcutEntry {
            id: "dsp-window",
            label: copy.dsp_window,
            keystroke: if mac { "cmd-d" } else { "ctrl-d" },
        },
        ShortcutEntry {
            id: "toggle-dsp",
            label: copy.enable_dsp,
            keystroke: if mac { "alt-cmd-d" } else { "ctrl-alt-d" },
        },
        ShortcutEntry {
            id: "fullscreen",
            label: copy.toggle_fullscreen,
            keystroke: if mac { "ctrl-cmd-f" } else { "f11" },
        },
        ShortcutEntry {
            id: "devtools",
            label: copy.dev_tools,
            keystroke: if mac { "cmd-alt-i" } else { "ctrl-shift-i" },
        },
        ShortcutEntry {
            id: "close-window",
            label: copy.close_window,
            keystroke: if mac { "cmd-w" } else { "ctrl-w" },
        },
        ShortcutEntry {
            id: "quit",
            label: copy.quit,
            keystroke: if mac { "cmd-q" } else { "ctrl-q" },
        },
    ];
    if mac {
        list.extend([
            ShortcutEntry {
                id: "hide",
                label: copy.hide,
                keystroke: "cmd-h",
            },
            ShortcutEntry {
                id: "hide-others",
                label: copy.hide_others,
                keystroke: "cmd-alt-h",
            },
            ShortcutEntry {
                id: "minimize",
                label: copy.minimize,
                keystroke: "cmd-m",
            },
        ]);
    }
    list
}

fn refresh_logs(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    if matches!(view.about.logs, Probe::Loading) {
        return;
    }
    view.about.seen_level = Some(view.state.read(cx).settings().diagnostics.log_level);
    view.about.logs = Probe::Loading;
    let app = Arc::clone(view.state.read(cx).app());
    view.spawn_service(
        cx,
        async move {
            tokio::task::spawn_blocking(move || {
                app.logs_status().map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|error| Err(error.to_string()))
        },
        |view, logs, cx| {
            view.about.logs = logs.into();
            cx.notify();
        },
    );
}

fn start_probe(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    if matches!(view.about.info, Probe::Loading) {
        return;
    }
    view.about.info = Probe::Loading;
    let app = Arc::clone(view.state.read(cx).app());
    view.spawn_service(
        cx,
        async move {
            tokio::task::spawn_blocking(move || app.app_info())
                .await
                .map_err(|error| error.to_string())
        },
        |view, info, cx| {
            view.about.info = info.into();
            cx.notify();
        },
    );
}

/// Header actions rendered in the top settings chrome when the About tab is active (Sketch Page 05·12).
pub(super) fn render_header_actions(
    view: &mut SettingsDialogView,
    theme: &MonoTheme,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let (locale, native) = {
        let snapshot = view.state.read(cx);
        (snapshot.locale(), snapshot.native_dialogs_enabled())
    };
    let exporting = view.about.exporting;
    let mut actions = Vec::new();
    if native {
        actions.push(
            MonoButton::new(
                "about-export-diagnostics-choose",
                rv_i18n::t(locale, "library.transcode.chooseFolder"),
            )
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Default)
            .build(theme, cx)
            .disabled(exporting)
            .on_click(cx.listener(|this, _event, _window, cx| {
                export_chosen(this, cx);
            }))
            .into_any_element(),
        );
    }
    actions.push(
        MonoButton::new(
            "about-export-diagnostics",
            rv_i18n::t(locale, "settings.about.diagnostics.exportButton"),
        )
        .variant(MonoButtonVariant::Primary)
        .size(ControlSize::Default)
        .build(theme, cx)
        .disabled(exporting)
        .on_click(cx.listener(|this, _event, _window, cx| {
            export_default(this, cx);
        }))
        .into_any_element(),
    );
    actions
}

struct RevealRow {
    id: &'static str,
    button_id: &'static str,
    label: String,
    value: String,
    reveal_label: String,
}

fn reveal_kv_row(
    row: RevealRow,
    theme: &MonoTheme,
    state: Entity<WorkbenchState>,
    cx: &gpui_kit::App,
    reveal: impl Fn(&AppService) -> Result<(), String> + 'static + Clone,
) -> KeyValueRow {
    let RevealRow {
        id,
        button_id,
        label,
        value,
        reveal_label,
    } = row;
    let copy_label = state.read(cx).t("settings.about.copy");
    let copy_path_label = state.read(cx).t("library.contextMenu.copyPath");
    KeyValueRow::new(id, label, value.clone(), *theme)
        .mono_value(true)
        .middle_truncate(true)
        .trailing(
            MonoClipboard::new(format!("{id}-copy"), *theme)
                .size(ControlSize::Compact)
                .value(value)
                .tooltip(copy_label)
                .accessibility_label(copy_path_label),
        )
        .trailing(
            MonoButton::new(button_id, reveal_label)
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click(move |_event, _window, cx| {
                    let app = Arc::clone(state.read(cx).app());
                    if let Err(error) = reveal(&app) {
                        state.update(cx, |state, cx| state.push_toast(error, ToastTone::Err, cx));
                    }
                }),
        )
}

/// Rows for About & Diagnostics.
pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    dialog_width: f32,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    if matches!(view.about.info, Probe::Idle) {
        start_probe(view, cx);
    }
    let level = view.state.read(cx).settings().diagnostics.log_level;
    if view.about.seen_level != Some(level) {
        refresh_logs(view, cx);
    }
    let state = view.state.clone();
    let (theme, locale, caps) = {
        let snapshot = state.read(cx);
        (
            snapshot.mono_theme(),
            snapshot.locale(),
            snapshot.app().app_capabilities(),
        )
    };
    #[cfg(test)]
    let platform = view.about.test_platform.unwrap_or(caps.platform);
    #[cfg(not(test))]
    let platform = caps.platform;
    let ffmpeg_present = caps.media_codecs.ffmpeg_present;
    let inset_x = settings_inset_x(dialog_width);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let open_dir_label = rv_i18n::open_directory_label(locale).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let export_status = view.about.export_status.clone();
    let mut rows = Vec::new();

    let version = match &view.about.info {
        Probe::Ready(info) => info.app_version.as_str(),
        _ => env!("CARGO_PKG_VERSION"),
    };
    rows.push(
        div()
            .id("about-brand-header")
            .test_support()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_16)
                    .px(inset_x)
                    .py(metrics::SPACE_16)
                    .child(
                        BrandMark::new(ABOUT_BRAND_SIZE, theme)
                            .id("about-brand-mark")
                            .tile(true),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .text_start(cx)
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_2XL)
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child("Reelvox"),
                            )
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_color(theme.fg_2)
                                    .font_features(tabular_font_features())
                                    .child(version.to_owned().test_text(version.to_owned())),
                            ),
                    ),
            )
            .child(Divider::horizontal(theme).tone(DividerTone::Default))
            .into_any_element(),
    );

    // -------------------------------------------------------------------------
    // Components / Version Matrix (`KeyValueTable`)
    // -------------------------------------------------------------------------
    view.reveal_row(&view.scroll, "versions", rows.len());
    view.reveal_row(&view.scroll, "about", rows.len());
    rows.push(
        SectionHeader::new("versions", text("settings.about.components"), theme)
            .highlighted(mark("versions") || mark("about"))
            .into_any_element(),
    );
    let not_bundled = text("settings.about.notBundled");
    match &view.about.info {
        Probe::Ready(info) => {
            let mut table =
                KeyValueTable::new("about-versions-card", theme).key_col_width(ABOUT_KV_KEY_COL_W);
            for (id, label, value) in [
                (
                    "about-app-version",
                    text("settings.about.version"),
                    info.app_version.clone(),
                ),
                (
                    "about-rust-version",
                    "Rust".to_owned(),
                    info.rust_version.clone(),
                ),
                (
                    "about-gpui-kit-version",
                    "GPUI Kit".to_owned(),
                    info.gpui_kit_version.clone(),
                ),
                (
                    "about-rig-version",
                    "rig".to_owned(),
                    info.rig_version.clone(),
                ),
                (
                    "about-taglib-version",
                    text("settings.about.taglib"),
                    info.taglib_version.clone(),
                ),
                (
                    "about-sqlite-version",
                    "SQLite".to_owned(),
                    info.sqlite_version.clone(),
                ),
                (
                    "about-ffmpeg-version",
                    text("settings.about.ffmpeg"),
                    info.ffmpeg_version
                        .clone()
                        .unwrap_or_else(|| not_bundled.clone()),
                ),
                (
                    "about-ffprobe-version",
                    text("settings.about.ffprobe"),
                    info.ffprobe_version
                        .clone()
                        .unwrap_or_else(|| not_bundled.clone()),
                ),
                (
                    "about-platform",
                    text("settings.about.platform"),
                    info.platform_display(),
                ),
            ] {
                let val_el = div()
                    .id(format!("{id}-value"))
                    .w_full()
                    .text_end(cx)
                    .font_features(tabular_font_features())
                    .text_color(theme.fg)
                    .truncate()
                    .child(value.clone().test_text(value))
                    .test_support();
                table = table
                    .row(KeyValueTableRow::new(id, label, val_el).label_id(format!("{id}-label")));
            }
            rows.push(
                div()
                    .px(inset_x)
                    .pt(metrics::SPACE_4)
                    .pb(metrics::SPACE_8)
                    .w_full()
                    .flex_shrink_0()
                    .child(table)
                    .into_any_element(),
            );
        }
        Probe::Failed(detail) => {
            let banner = retry_banner(
                "about-info-error",
                text("settings.about.error.title"),
                format!("{}\n{detail}", text("settings.about.error.body")),
                text("settings.retry"),
                &theme,
                cx,
                cx.listener(|view, _event, _window, cx| {
                    start_probe(view, cx);
                    cx.notify();
                }),
            )
            .mx(metrics::SPACE_12)
            .my(metrics::SPACE_8);
            rows.push(
                SettingsCard::new("about-versions-card", theme)
                    .inset_x(inset_x)
                    .item(banner)
                    .into_any_element(),
            );
        }
        Probe::Idle | Probe::Loading => {
            rows.push(
                SettingsCard::new("about-versions-card", theme)
                    .inset_x(inset_x)
                    .item(probe_notice(
                        "about-info-loading",
                        text("settings.about.loading"),
                        &theme,
                    ))
                    .into_any_element(),
            );
        }
    }

    // -------------------------------------------------------------------------
    // Directories Card (`KeyValueRow` + `MonoClipboard` + uniform "打开目录")
    // -------------------------------------------------------------------------
    let data_dir_row = reveal_kv_row(
        RevealRow {
            id: "about-data-dir",
            button_id: "about-reveal-data-dir",
            label: text("settings.about.dataDirLabel"),
            value: state.read(cx).app().data_dir().display().to_string(),
            reveal_label: open_dir_label.clone(),
        },
        &theme,
        state.clone(),
        cx,
        |app| {
            app.reveal_data_dir()
                .map(|_| ())
                .map_err(|error| error.to_string())
        },
    );
    let logs_dir_row = reveal_kv_row(
        RevealRow {
            id: "about-logs-dir",
            button_id: "about-reveal-logs-dir",
            label: text("settings.about.logDirLabel"),
            value: state.read(cx).app().logs_dir().display().to_string(),
            reveal_label: open_dir_label,
        },
        &theme,
        state.clone(),
        cx,
        |app| {
            app.reveal_logs_dir()
                .map(|_| ())
                .map_err(|error| error.to_string())
        },
    );
    view.reveal_row(&view.scroll, "data-folder", rows.len());
    rows.push(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                SectionHeader::new("data-folder", text("settings.about.dataDirLabel"), theme)
                    .highlighted(mark("data-folder")),
            )
            .child(
                SettingsCard::new("about-paths-card", theme)
                    .inset_x(inset_x)
                    .key_value_row(data_dir_row)
                    .key_value_row(logs_dir_row),
            )
            .into_any_element(),
    );

    // -------------------------------------------------------------------------
    // Logs & Diagnostics Card (`MetricStatRow` + `MetricStatCard` + status banner)
    // -------------------------------------------------------------------------
    let level_state = state.clone();
    let levels = segmented_tabs_control(
        (
            "about-log-level-options",
            text("settings.about.diagnostics.logLevel"),
        ),
        [
            (
                "about-log-level-info",
                text("settings.about.diagnostics.levelInfo"),
                LogLevel::Info,
            ),
            (
                "about-log-level-debug",
                text("settings.about.diagnostics.levelDebug"),
                LogLevel::Debug,
            ),
        ],
        level,
        &theme,
        move |level, cx| {
            level_state.update(cx, |state, cx| {
                state.patch_settings(
                    SettingsPatch {
                        diagnostics: Some(Some(DiagnosticSettings { log_level: level })),
                        ..SettingsPatch::default()
                    },
                    cx,
                );
            });
        },
    );
    let mut diag_card = SettingsCard::new("diagnostics", theme)
        .inset_x(inset_x)
        .highlighted(mark("diagnostics"))
        .field_row(
            FieldRow::new(
                "log-level",
                text("settings.about.diagnostics.logLevel"),
                theme,
            )
            .highlighted(mark("log-level"))
            .control(levels),
        );
    match &view.about.logs {
        Probe::Ready(logs) => {
            let retention = state.read(cx).t_args(
                "settings.about.diagnostics.retentionValue",
                &[("days", &logs.retention_days.to_string())],
            );
            diag_card = diag_card.item(MetricStatRow::new(
                "about-log-stats",
                vec![
                    MetricStatCard::new(
                        "about-log-files",
                        text("settings.about.diagnostics.fileCountLabel"),
                        logs.file_count.to_string(),
                        theme,
                    ),
                    MetricStatCard::new(
                        "about-log-size",
                        text("settings.about.diagnostics.totalSizeLabel"),
                        format_bytes(logs.total_bytes),
                        theme,
                    ),
                    MetricStatCard::new(
                        "about-log-retention",
                        text("settings.about.diagnostics.retentionLabel"),
                        retention,
                        theme,
                    ),
                ],
            ));
        }
        Probe::Failed(detail) => {
            diag_card = diag_card.item(
                retry_banner(
                    "about-logs-error",
                    text("settings.about.diagnostics.errorTitle"),
                    format!("{}\n{detail}", text("settings.about.diagnostics.errorBody")),
                    text("settings.retry"),
                    &theme,
                    cx,
                    cx.listener(|view, _event, _window, cx| {
                        refresh_logs(view, cx);
                        cx.notify();
                    }),
                )
                .mx(metrics::SPACE_12)
                .my(metrics::SPACE_8),
            );
        }
        Probe::Idle | Probe::Loading => {
            diag_card = diag_card.item(probe_notice(
                "about-logs-loading",
                text("settings.about.diagnostics.loading"),
                &theme,
            ));
        }
    }
    if let Some(status) = export_status {
        let (tone, message) = match status {
            Ok(message) => (AlertTone::Ok, message),
            Err(message) => (AlertTone::Err, message),
        };
        diag_card = diag_card.item(div().px(metrics::SPACE_16).pb(metrics::SPACE_12).child(
            AlertBanner::new("diagnostics-export-status", tone, "", message, theme).compact(),
        ));
    }

    view.reveal_row(&view.scroll, "log-level", rows.len());
    view.reveal_row(&view.scroll, "diagnostics", rows.len());
    rows.push(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                SectionHeader::new(
                    "settings-diagnostics-section",
                    text("settings.about.diagnostics.title"),
                    theme,
                )
                .highlighted(mark("diagnostics")),
            )
            .child(diag_card)
            .into_any_element(),
    );

    // -------------------------------------------------------------------------
    // Platform-Pruned Keyboard Shortcuts (`KeyValueTable` + `MonoKbd`)
    // -------------------------------------------------------------------------
    let mut shortcuts_table =
        KeyValueTable::new("about-shortcuts-card", theme).key_col_width(SHORTCUT_KV_KEY_COL_W);
    for entry in platform_shortcuts(platform, locale) {
        if let Ok(stroke) = Keystroke::parse(entry.keystroke) {
            let kbd_cell = div().w_full().flex_row_dir(cx).justify_end().child(
                MonoKbd::new(stroke, theme)
                    .id(format!("about-shortcut-kbd-{}", entry.id))
                    .platform(platform),
            );
            shortcuts_table = shortcuts_table.row(KeyValueTableRow::new(
                format!("about-shortcut-{}", entry.id),
                entry.label,
                kbd_cell,
            ));
        }
    }
    view.reveal_row(&view.scroll, "shortcuts", rows.len());
    rows.push(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                SectionHeader::new(
                    "settings-about-shortcuts",
                    text("settings.about.shortcutsTitle"),
                    theme,
                )
                .highlighted(mark("shortcuts")),
            )
            .child(
                div()
                    .px(inset_x)
                    .pt(metrics::SPACE_4)
                    .pb(metrics::SPACE_8)
                    .w_full()
                    .flex_shrink_0()
                    .child(shortcuts_table),
            )
            .into_any_element(),
    );

    // -------------------------------------------------------------------------
    // Licences Card (`SettingsCard` + `Disclosure` + `Divider`)
    // -------------------------------------------------------------------------
    let licences = licence_rows(view, &theme, ffmpeg_present, text, cx);
    let mut licences_card = SettingsCard::new("about-licences-card", theme).inset_x(inset_x);
    let licence_total = licences.len();
    for (ix, row) in licences.into_iter().enumerate() {
        licences_card = licences_card.item(row);
        if ix + 1 < licence_total {
            licences_card =
                licences_card.item(Divider::horizontal(theme).tone(DividerTone::Subtle));
        }
    }
    view.reveal_row(&view.scroll, "licences", rows.len());
    rows.push(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                SectionHeader::new(
                    "settings-licences",
                    text("settings.about.legal.title"),
                    theme,
                )
                .highlighted(mark("licences")),
            )
            .child(licences_card)
            .into_any_element(),
    );
    rows.push(settings_bottom_spacer());
    rows
}

fn licence_rows(
    view: &SettingsDialogView,
    theme: &MonoTheme,
    ffmpeg_present: bool,
    text: impl Fn(&str) -> String,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let licenses = [
        (
            "app",
            "Reelvox · MIT",
            Some("settings.about.legal.own"),
            include_str!("../../../../LICENSE"),
        ),
        (
            "taglib",
            "TagLib · MPL 1.1",
            Some("settings.about.legal.taglib"),
            include_str!("../../../../licenses/taglib/MPL-1.1.txt"),
        ),
        (
            "utfcpp",
            "utfcpp · Boost Software License 1.0",
            None,
            include_str!("../../../../licenses/taglib/UTFCPP-LICENSE.txt"),
        ),
        (
            "ffmpeg",
            "FFmpeg / ffprobe · LGPL 2.1",
            Some("settings.about.legal.ffmpeg"),
            include_str!("../../../../scripts/build-ffmpeg/LICENSES/LGPL-2.1.txt"),
        ),
        (
            "lame",
            "LAME · LGPL 2.0",
            Some("settings.about.legal.lame"),
            include_str!("../../../../scripts/build-ffmpeg/LICENSES/LGPL-2.0.txt"),
        ),
        (
            "opus",
            "libopus · BSD 3-Clause",
            Some("settings.about.legal.opus"),
            include_str!("../../../../scripts/build-ffmpeg/LICENSES/OPUS-COPYING.txt"),
        ),
    ];
    let ffmpeg_status_label = if ffmpeg_present {
        text("settings.playback.encoderCapabilityAvailable")
    } else {
        text("settings.about.notBundled")
    };
    let ffmpeg_status_variant = if ffmpeg_present {
        BadgeVariant::Ok
    } else {
        BadgeVariant::Neutral
    };
    let view_entity = cx.entity();
    licenses
        .into_iter()
        .map(|(id, name, description, license)| {
            let open = view.about.open_licence == Some(id);
            let description = description.map(&text);
            let body_theme = *theme;
            let mut disclosure = Disclosure::new(
                format!("about-licence-card-{id}"),
                format!("about-licence-{id}"),
                *theme,
            )
            .open(open)
            .trigger_style(
                gpui_kit::StyleRefinement::default()
                    .h(metrics::CONTROL_H_LG)
                    .px(metrics::SPACE_0),
            )
            .on_toggle({
                let view_entity = view_entity.clone();
                move |next, _, cx| {
                    view_entity.update(cx, |view, cx| {
                        view.about.open_licence = next.then_some(id);
                        cx.notify();
                    });
                }
            })
            .content_fn(move |_, cx| {
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .children(description.map(|description| {
                        div()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(body_theme.fg_2)
                            .child(description)
                    }))
                    .child(
                        SurfaceCard::code(body_theme)
                            .id(format!("about-licence-text-{id}"))
                            .mb(metrics::SPACE_12)
                            .font_family(rv_ui_kit::theme::mono_font_family(cx))
                            .text_color(body_theme.fg_2)
                            .role(Role::Document)
                            .aria_label(name)
                            .max_h(LICENCE_TEXT_MAX_H)
                            .overflow_y_scroll()
                            .p(metrics::SPACE_8)
                            .text_size(metrics::FONT_SIZE_XS)
                            .child(
                                SelectableText::new("about-licence-body", license)
                                    .test_text(license),
                            ),
                    )
                    .into_any_element()
            });

            if id == "ffmpeg" {
                disclosure = disclosure.aria_label(name).trigger_content(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_between()
                        .gap(metrics::SPACE_8)
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg)
                                .truncate()
                                .child(name.test_text(name)),
                        )
                        .child(StatusBadge::new(
                            "about-licence-ffmpeg-status",
                            ffmpeg_status_label.clone(),
                            ffmpeg_status_variant,
                            *theme,
                        )),
                );
            } else {
                disclosure = disclosure.label(name);
            }

            div()
                .flex_shrink_0()
                .px(metrics::SPACE_16)
                .child(disclosure)
                .into_any_element()
        })
        .collect()
}

fn probe_notice(id: &'static str, message: String, theme: &MonoTheme) -> AnyElement {
    div()
        .id(id)
        .px(metrics::SPACE_24)
        .py(metrics::SPACE_10)
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg_2)
        .aria_label(message.clone())
        .child(message)
        .test_support()
        .into_any_element()
}

fn apply_export_result(
    view: &mut SettingsDialogView,
    state: &Entity<WorkbenchState>,
    result: Option<Result<rv_core::DiagnosticsExport, String>>,
    cx: &mut Context<SettingsDialogView>,
) {
    match result {
        None => view.about.export_status = None,
        Some(Ok(exported)) => {
            #[cfg(test)]
            {
                view.about.exported_path = Some(exported.path.clone().into());
            }
            let message = state.read(cx).t_args(
                "settings.about.diagnostics.exportSuccess",
                &[
                    ("file", exported.path.as_str()),
                    ("count", &exported.log_file_count.to_string()),
                ],
            );
            view.about.export_status = Some(Ok(message.clone()));
            state.update(cx, |state, cx| state.push_toast(message, ToastTone::Ok, cx));
        }
        Some(Err(error)) => {
            view.about.export_status = Some(Err(state
                .read(cx)
                .t("settings.about.diagnostics.exportError")));
            state.update(cx, |state, cx| state.push_toast(error, ToastTone::Err, cx));
        }
    }
}

fn spawn_export(
    view: &mut SettingsDialogView,
    cx: &mut Context<SettingsDialogView>,
    pick_dir: bool,
) {
    if view.about.exporting {
        return;
    }
    let state = view.state.clone();
    let (session, tab) = (view.session_generation, view.tab_epoch);
    view.about.exporting = true;
    view.about.export_status = Some(Ok(state.read(cx).t("settings.about.diagnostics.exporting")));
    let app = Arc::clone(state.read(cx).app());
    #[cfg(test)]
    let (export_gate, export_done) = if pick_dir {
        (None, None)
    } else {
        (view.about.export_gate.take(), view.about.export_done.take())
    };
    view.spawn_service(
        cx,
        async move {
            #[cfg(test)]
            if let Some(gate) = export_gate {
                let _ = gate.await;
            }
            let dir = if pick_dir {
                Some(
                    rfd::AsyncFileDialog::new()
                        .pick_folder()
                        .await?
                        .path()
                        .to_path_buf(),
                )
            } else {
                None
            };
            Some(
                tokio::task::spawn_blocking(move || match dir {
                    Some(dir) => app.export_diagnostics_to(&dir).map_err(|e| e.message),
                    None => app.export_diagnostics().map_err(|e| e.to_string()),
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string())),
            )
        },
        move |view, result, cx| {
            #[cfg(test)]
            let succeeded = matches!(result, Some(Ok(_)));
            if !view.session_open || view.session_generation != session || view.tab_epoch != tab {
                #[cfg(test)]
                if let Some(done) = export_done {
                    let _ = done.send(succeeded);
                }
                return;
            }
            view.about.exporting = false;
            apply_export_result(view, &state, result, cx);
            cx.notify();
            #[cfg(test)]
            if let Some(done) = export_done {
                let _ = done.send(succeeded);
            }
        },
    );
    cx.notify();
}

pub(super) fn export_default(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    spawn_export(view, cx, false);
}

pub(super) fn export_chosen(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    spawn_export(view, cx, true);
}
