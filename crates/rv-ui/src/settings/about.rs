//! About tab: version matrix, logs, diagnostics export, and licences.

use rv_ui_kit::theme::metrics;
use std::sync::Arc;

use crate::state::WorkbenchState;
use gpui_kit::base::{LogicalStyledExt as _, SelectableText, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, ClipboardItem, Entity, IntoElement, Role, div, px};
use rv_app::AppService;
use rv_core::{AppInfo, DiagnosticSettings, LogLevel, LogsStatus, SettingsPatch};
use rv_ui_kit::components::disclosure::Disclosure;
use rv_ui_kit::components::{
    BrandMark, FieldRow, MonoButton, MonoButtonSize, MonoButtonVariant, SectionHeader, ToastTone,
};
use rv_ui_kit::theme::{MonoTheme, tabular_font_features};

use super::SettingsDialogView;
use super::chrome::Probe;
use rv_plugin_api::settings::{retry_banner, segmented_tabs_control};
use rv_ui_kit::format::format_bytes;

/// Tallest an expanded licence text grows before it scrolls.
const LICENCE_TEXT_MAX_H: gpui_kit::Pixels = px(240.);
const ABOUT_BRAND_SIZE: gpui_kit::Pixels = px(48.);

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
        }
    }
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

fn version_row(
    id: &'static str,
    label: String,
    value: String,
    theme: &MonoTheme,
    cx: &gpui_kit::App,
) -> AnyElement {
    div()
        .id(id)
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap_2()
        .px(metrics::SPACE_24)
        .py(metrics::SPACE_10)
        .border_b(px(1.))
        .border_color(theme.border)
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg)
        .role(Role::Group)
        .aria_label(label.clone())
        .aria_value(value.clone())
        .a11y_synthetic_children(|builder| {
            if let Some(id) = builder.parent_node().children().first().copied() {
                builder.parent_node().set_labelled_by(vec![id]);
            }
        })
        .child(
            div()
                .id(format!("{id}-label"))
                .test_support()
                .role(Role::Label)
                .aria_label(label.clone())
                .text_color(theme.fg_2)
                .child(label),
        )
        .child(
            div()
                .font_features(tabular_font_features())
                .child(value.clone().test_text(value)),
        )
        .test_support()
        .into_any_element()
}

struct RevealRow {
    id: &'static str,
    button_id: &'static str,
    label: String,
    value: String,
    reveal_label: String,
}

fn reveal_row(
    row: RevealRow,
    theme: &MonoTheme,
    state: Entity<WorkbenchState>,
    cx: &gpui_kit::App,
    reveal: impl Fn(&AppService) -> Result<(), String> + 'static + Clone,
) -> AnyElement {
    let RevealRow {
        id,
        button_id,
        label,
        value,
        reveal_label,
    } = row;
    let value_for_button = value.clone();
    let copy_label = state.read(cx).t("settings.about.copy");
    let copy_path_label = state.read(cx).t("library.contextMenu.copyPath");
    div()
        .id(id)
        .w_full()
        .flex_row_dir(cx)
        .items_center()
        .gap_2()
        .px(metrics::SPACE_24)
        .py(metrics::SPACE_10)
        .border_b(px(1.))
        .border_color(theme.border)
        .min_w(px(0.))
        .aria_label(value.clone())
        .child(
            div()
                .flex_shrink_0()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_2)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .flex_row_dir(cx)
                .items_center()
                .justify_flex_end()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_end(cx)
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg)
                        .child(value_for_button.clone().test_text(value_for_button)),
                )
                .child(
                    MonoButton::new(format!("{id}-copy"), copy_label)
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(theme, cx)
                        .accessibility_label(copy_path_label)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()))
                        }),
                )
                .child(
                    MonoButton::new(button_id, reveal_label)
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(theme, cx)
                        .on_click(move |_event, _window, cx| {
                            let app = Arc::clone(state.read(cx).app());
                            if let Err(error) = reveal(&app) {
                                state.update(cx, |state, cx| {
                                    state.push_toast(error, ToastTone::Err, cx)
                                });
                            }
                        }),
                ),
        )
        .test_support()
        .into_any_element()
}

/// Rows for About & Diagnostics.
pub(super) fn render_rows(
    view: &mut SettingsDialogView,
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
    let theme = state.read(cx).mono_theme();
    let locale = state.read(cx).locale();
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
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
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_16)
            .px(metrics::SPACE_24)
            .py(metrics::SPACE_16)
            .border_b(px(1.))
            .border_color(theme.border)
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
            )
            .into_any_element(),
    );
    view.reveal_row(&view.scroll, "versions", rows.len());
    view.reveal_row(&view.scroll, "about", rows.len());
    rows.push(
        SectionHeader::new("versions", text("settings.about.components"), theme)
            .highlighted(mark("versions") || mark("about"))
            .into_any_element(),
    );
    let not_bundled = text("settings.about.notBundled");
    let mut versions = Vec::new();
    let paths = vec![
        reveal_row(
            RevealRow {
                id: "about-data-dir",
                button_id: "about-reveal-data-dir",
                label: text("settings.about.openDataFolder"),
                value: state.read(cx).app().data_dir().display().to_string(),
                reveal_label: text("settings.about.openDataFolder"),
            },
            &theme,
            state.clone(),
            cx,
            |app| {
                app.reveal_data_dir()
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            },
        ),
        reveal_row(
            RevealRow {
                id: "about-logs-dir",
                button_id: "about-reveal-logs-dir",
                label: text("settings.about.diagnostics.dirLabel"),
                value: state.read(cx).app().logs_dir().display().to_string(),
                reveal_label: text("settings.about.diagnostics.openFolder"),
            },
            &theme,
            state.clone(),
            cx,
            |app| {
                app.reveal_logs_dir()
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            },
        ),
    ];
    if let Probe::Ready(info) = &view.about.info {
        versions.push(version_row(
            "about-app-version",
            text("settings.about.version"),
            info.app_version.clone(),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-rust-version",
            "Rust".to_owned(),
            info.rust_version.clone(),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-gpui-kit-version",
            "GPUI Kit".to_owned(),
            info.gpui_kit_version.clone(),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-rig-version",
            "rig".to_owned(),
            info.rig_version.clone(),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-taglib-version",
            text("settings.about.taglib"),
            info.taglib_version.clone(),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-sqlite-version",
            "SQLite".to_owned(),
            info.sqlite_version.clone(),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-ffmpeg-version",
            text("settings.about.ffmpeg"),
            info.ffmpeg_version
                .clone()
                .unwrap_or_else(|| not_bundled.clone()),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-ffprobe-version",
            text("settings.about.ffprobe"),
            info.ffprobe_version
                .clone()
                .unwrap_or_else(|| not_bundled.clone()),
            &theme,
            cx,
        ));
        versions.push(version_row(
            "about-platform",
            text("settings.about.platform"),
            format!("{} ({})", info.platform, info.arch),
            &theme,
            cx,
        ));
    } else if let Probe::Failed(detail) = &view.about.info {
        versions.push(
            retry_banner(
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
            .mx(metrics::SPACE_24)
            .into_any_element(),
        );
    } else {
        versions.push(probe_notice(
            "about-info-loading",
            text("settings.about.loading"),
            &theme,
        ));
    }
    rows.push(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .children(versions)
            .into_any_element(),
    );
    view.reveal_row(&view.scroll, "data-folder", rows.len());
    rows.push(
        SectionHeader::new("data-folder", text("settings.about.openDataFolder"), theme)
            .highlighted(mark("data-folder"))
            .into_any_element(),
    );
    rows.extend(paths);
    rows.push(
        SectionHeader::new(
            "settings-diagnostics-section",
            text("settings.about.diagnostics.title"),
            theme,
        )
        .into_any_element(),
    );
    view.reveal_row(&view.scroll, "log-level", rows.len());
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
    rows.push(
        FieldRow::new(
            "log-level",
            text("settings.about.diagnostics.logLevel"),
            theme,
        )
        .hint(Some(text("settings.about.diagnostics.logLevelHint").into()))
        .highlighted(mark("log-level"))
        .control(levels)
        .into_any_element(),
    );
    let log_rows = match &view.about.logs {
        Probe::Ready(logs) => {
            let retention = state.read(cx).t_args(
                "settings.about.diagnostics.retentionValue",
                &[("days", &logs.retention_days.to_string())],
            );
            vec![
                version_row(
                    "about-log-files",
                    text("settings.about.diagnostics.fileCountLabel"),
                    logs.file_count.to_string(),
                    &theme,
                    cx,
                ),
                version_row(
                    "about-log-size",
                    text("settings.about.diagnostics.totalSizeLabel"),
                    format_bytes(logs.total_bytes),
                    &theme,
                    cx,
                ),
                version_row(
                    "about-log-retention",
                    text("settings.about.diagnostics.retentionLabel"),
                    retention,
                    &theme,
                    cx,
                ),
            ]
        }
        Probe::Failed(detail) => vec![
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
            .mx(metrics::SPACE_24)
            .into_any_element(),
        ],
        Probe::Idle | Probe::Loading => vec![probe_notice(
            "about-logs-loading",
            text("settings.about.diagnostics.loading"),
            &theme,
        )],
    };
    rows.push(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .children(log_rows)
            .into_any_element(),
    );
    let diagnostics_marked = mark("diagnostics");
    let mut diagnostics = div()
        .id("diagnostics")
        .px(metrics::SPACE_24)
        .py_2()
        .rounded(px(theme.radius_md))
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_2)
        .when(diagnostics_marked, |this| {
            this.bg(theme.accent_soft)
                .border_1()
                .border_color(theme.accent)
        })
        .child(text("settings.about.diagnostics.privacy"));
    if let Some(status) = export_status {
        let (message, color) = match status {
            Ok(message) => (message, theme.ok),
            Err(message) => (message, theme.err),
        };
        diagnostics = diagnostics.child(
            div()
                .id("diagnostics-export-status")
                .role(Role::Status)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(color)
                .aria_label(message.clone())
                .child(message.clone().test_text(message))
                .test_support(),
        );
    }
    view.reveal_row(&view.scroll, "diagnostics", rows.len());
    rows.push(diagnostics.test_support().into_any_element());

    view.reveal_row(&view.scroll, "licences", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-licences",
            text("settings.about.legal.title"),
            theme,
        )
        .highlighted(mark("licences"))
        .into_any_element(),
    );
    rows.extend(licence_rows(view, &theme, text, cx));
    rows
}

fn licence_rows(
    view: &SettingsDialogView,
    theme: &MonoTheme,
    text: impl Fn(&str) -> String,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let licenses = [
        (
            "app",
            "Reelvox · CC0 1.0",
            Some("settings.about.legal.own"),
            include_str!("../../../../CC0-1.0.txt"),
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
    let view_entity = cx.entity();
    licenses
        .into_iter()
        .map(|(id, name, description, license)| {
            let open = view.about.open_licence == Some(id);
            div()
                .flex_shrink_0()
                .px(metrics::SPACE_24)
                .border_b(px(1.))
                .border_color(theme.border)
                .child(
                    Disclosure::new(
                        format!("about-licence-card-{id}"),
                        format!("about-licence-{id}"),
                        *theme,
                    )
                    .open(open)
                    .label(name)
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
                    .when(open, |disc| {
                        disc.content(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(description.map(|key| {
                                    div()
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .text_color(theme.fg_2)
                                        .child(text(key))
                                }))
                                .child(
                                    div()
                                        .id(format!("about-licence-text-{id}"))
                                        .mb_3()
                                        .font_family(rv_ui_kit::theme::mono_font_family(cx))
                                        .text_color(theme.fg_2)
                                        .test_support()
                                        .role(Role::Document)
                                        .aria_label(name)
                                        .max_h(LICENCE_TEXT_MAX_H)
                                        .overflow_y_scroll()
                                        .p_2()
                                        .rounded(px(theme.radius_md))
                                        .bg(theme.surface_code)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .child(
                                            SelectableText::new("about-licence-body", license)
                                                .test_text(license),
                                        ),
                                ),
                        )
                    }),
                )
                .into_any_element()
        })
        .collect()
}

fn probe_notice(id: &'static str, message: String, theme: &MonoTheme) -> AnyElement {
    div()
        .id(id)
        .px(metrics::SPACE_24)
        .py_2()
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg_2)
        .aria_label(message.clone())
        .child(message)
        .test_support()
        .into_any_element()
}

fn note_export(
    view: &mut SettingsDialogView,
    state: &Entity<WorkbenchState>,
    message: String,
    cx: &mut Context<SettingsDialogView>,
) {
    view.about.export_status = Some(Ok(message.clone()));
    state.update(cx, |state, cx| state.push_toast(message, ToastTone::Ok, cx));
}

pub(super) fn export_default(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    if view.about.exporting {
        return;
    }
    let state = view.state.clone();
    let (session, tab) = (view.session_generation, view.tab_epoch);
    view.about.exporting = true;
    view.about.export_status = Some(Ok(state.read(cx).t("settings.about.diagnostics.exporting")));
    let app = Arc::clone(state.read(cx).app());
    #[cfg(test)]
    let export_gate = view.about.export_gate.take();
    #[cfg(test)]
    let export_done = view.about.export_done.take();
    view.spawn_service(
        cx,
        async move {
            #[cfg(test)]
            if let Some(gate) = export_gate {
                let _ = gate.await;
            }
            tokio::task::spawn_blocking(move || {
                app.export_diagnostics().map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|error| Err(error.to_string()))
        },
        move |view, result, cx| {
            #[cfg(test)]
            let succeeded = result.is_ok();
            if !view.session_open || view.session_generation != session || view.tab_epoch != tab {
                #[cfg(test)]
                if let Some(done) = export_done {
                    let _ = done.send(succeeded);
                }
                return;
            }
            view.about.exporting = false;
            match result {
                Ok(exported) => {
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
                    note_export(view, &state, message, cx);
                }
                Err(error) => note_export_failure(view, &state, error.to_string(), cx),
            }
            cx.notify();
            #[cfg(test)]
            if let Some(done) = export_done {
                let _ = done.send(succeeded);
            }
        },
    );
    cx.notify();
}

pub(super) fn export_chosen(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    if view.about.exporting {
        return;
    }
    let state = view.state.clone();
    let (session, tab) = (view.session_generation, view.tab_epoch);
    view.about.exporting = true;
    view.about.export_status = Some(Ok(state.read(cx).t("settings.about.diagnostics.exporting")));
    let app = Arc::clone(state.read(cx).app());
    view.spawn_service(
        cx,
        async move {
            let handle = rfd::AsyncFileDialog::new().pick_folder().await?;
            let dir = handle.path().to_path_buf();
            Some(
                tokio::task::spawn_blocking(move || {
                    app.export_diagnostics_to(&dir)
                        .map_err(|error| error.message)
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string())),
            )
        },
        move |view, result, cx| {
            if !view.session_open || view.session_generation != session || view.tab_epoch != tab {
                return;
            }
            view.about.exporting = false;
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
                    note_export(view, &state, message, cx);
                }
                Some(Err(error)) => note_export_failure(view, &state, error, cx),
            }
            cx.notify();
        },
    );
    cx.notify();
}

fn note_export_failure(
    view: &mut SettingsDialogView,
    state: &Entity<WorkbenchState>,
    error: String,
    cx: &mut Context<SettingsDialogView>,
) {
    view.about.export_status = Some(Err(state
        .read(cx)
        .t("settings.about.diagnostics.exportError")));
    state.update(cx, |state, cx| state.push_toast(error, ToastTone::Err, cx));
}
