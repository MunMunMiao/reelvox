//! Transcode queue, preset picker, and per-file results.

use rv_ui_kit::components::{MonoInput, MonoInputSize};
use rv_ui_kit::components::{MonoProgress, MonoProgressSize};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, LogicalStyledExt, Radio, RadioGroup, TestSupportExt};
use gpui_kit::component::input::InputState;
use gpui_kit::component::{Icon, Sizable, spinner::Spinner};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    Window, div, px,
};
use rv_core::{
    TrackDetail, TrackIdsParams, TranscodePreset, TranscodePresetId, TranscodeTracksResult,
};
use rv_plugin_api::pane::{
    fresh_input, observed_text, pane_shell, sync_input, sync_input_placeholder, watch_input,
};
use rv_plugin_api::tab_store::{TabStore, tab_store};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::empty_state::EmptyState;
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant, ToastTone};
use rv_ui_kit::format::format_compact_audio_spec;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use super::TranscodeTabState;

/// The workspace disallows empty tab IDs. Keep the live job under this key so closing its tab
/// leaves the queue available to reopen. Finished reports belong to their tab and expire with it.
const ACTIVE_JOB: &str = "";

#[path = "results.rs"]
mod results;
#[path = "runner.rs"]
mod runner;

#[cfg(any(test, feature = "test-support"))]
pub use runner::transcode_with_progress;

#[derive(Clone)]
struct JobProgress {
    queue: Rc<TranscodeTabState>,
    total: usize,
    processed: usize,
    current_path: Option<String>,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone)]
enum Job {
    Running(JobProgress),
    Finished {
        worklist_id: i64,
        result: Result<Arc<TranscodeTracksResult>, String>,
        cancelled: bool,
        processed: usize,
        total: usize,
    },
}

pub(super) fn running_queue(host: &PluginHost, cx: &mut App) -> Option<Rc<TranscodeTabState>> {
    let jobs = tab_store::<Job>(host, cx);
    match jobs.read(cx).entries.get(ACTIVE_JOB) {
        Some(Job::Running(progress)) => Some(progress.queue.clone()),
        _ => None,
    }
}

/// Preset, destination, and target queue for `transcode.start`.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "The view is exported for plugin integration tests"
    )
)]
#[derive(Debug)]
pub struct TranscodeView {
    host: PluginHost,
    tab_id: SharedString,
    dest_input: Entity<InputState>,
    dest_placeholder: String,
    dest_text: String,
    presets: Vec<TranscodePreset>,
    tracks: Vec<TrackDetail>,
    loaded_ids: Option<Vec<i64>>,
    jobs: Entity<TabStore<Job>>,
    load_gen: u64,
    _subs: [Subscription; 3],
    #[cfg(any(test, feature = "test-support"))]
    pub cancel_after_publish: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub pause_before_track: Option<(usize, tokio::sync::oneshot::Receiver<()>)>,
}

impl TranscodeView {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(
            unreachable_pub,
            reason = "The group is inspected by plugin integration tests"
        )
    )]
    pub fn preset_group(&self, width: f32, cx: &App) -> RadioGroup {
        RadioGroup::new("transcode-presets")
            .aria_label(self.host.t("transcode.preset", cx))
            .grid()
            .grid_cols(preset_grid_cols(width))
            .gap_2()
    }

    #[cfg(feature = "test-support")]
    pub fn report<'a>(&self, cx: &'a App) -> Option<(&'a TranscodeTracksResult, bool)> {
        match self.job(cx)? {
            Job::Finished {
                result: Ok(report),
                cancelled,
                ..
            } => Some((report, *cancelled)),
            _ => None,
        }
    }

    pub(super) fn new(
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let services = host.services();
        let presets = services.app(cx).transcode_presets_list();
        let dest_text = services
            .tab(&tab_id, cx)
            .as_ref()
            .map(|record| TranscodeTabState::from_record(record, &host, cx))
            .map(|tab| tab.dest_dir)
            .unwrap_or_default();
        let placeholder = host.t("transcode.summaryDefaultDestination", cx);
        let events = services.events(cx);
        let dest_input = cx.new(|cx| fresh_input(placeholder.clone(), window, cx));
        let jobs = tab_store(&host, cx);
        let jobs_sub = cx.observe(&jobs, |_, _, cx| cx.notify());
        let host_sub = cx.subscribe(&events, |this: &mut Self, _, event, cx| match event {
            HostEvent::LibraryChanged { .. } => {
                this.loaded_ids = None;
                this.load_gen = this.load_gen.wrapping_add(1);
                cx.notify();
            }
            HostEvent::SelectionChanged => cx.notify(),
            HostEvent::TabStateChanged { tab_id } if tab_id == &this.tab_id => cx.notify(),
            _ => {}
        });
        let input_sub = watch_input(&dest_input, &host, cx, |this, cx| {
            let value = this.dest_input.read(cx).value().to_string();
            this.set_dest(value, cx);
        });
        Self {
            host,
            tab_id,
            dest_input,
            dest_placeholder: placeholder,
            dest_text,
            presets,
            tracks: Vec::new(),
            loaded_ids: None,
            jobs,
            load_gen: 0,
            _subs: [jobs_sub, host_sub, input_sub],
            #[cfg(any(test, feature = "test-support"))]
            cancel_after_publish: false,
            #[cfg(any(test, feature = "test-support"))]
            pause_before_track: None,
        }
    }

    fn job<'a>(&self, cx: &'a App) -> Option<&'a Job> {
        let entries = &self.jobs.read(cx).entries;
        entries
            .get(ACTIVE_JOB)
            .or_else(|| entries.get(&self.tab_id))
    }

    fn running(&self, cx: &App) -> bool {
        self.jobs.read(cx).entries.contains_key(ACTIVE_JOB)
    }

    fn tab(&self, cx: &mut App) -> TranscodeTabState {
        self.host
            .services()
            .tab(&self.tab_id, cx)
            .as_ref()
            .map(|record| TranscodeTabState::from_record(record, &self.host, cx))
            .unwrap_or_default()
    }

    fn write_tab(&self, cx: &mut Context<Self>, edit: impl FnOnce(&mut TranscodeTabState)) {
        let mut tab = self.tab(cx);
        edit(&mut tab);
        self.host.set_state(&tab, cx);
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(
            unreachable_pub,
            reason = "Plugin integration tests configure the destination"
        )
    )]
    pub fn set_dest(&mut self, value: String, cx: &mut Context<Self>) {
        if self.running(cx) || self.dest_text == value {
            return;
        }
        self.dest_text = value.clone();
        self.write_tab(cx, |tab| tab.dest_dir = value);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(
            unreachable_pub,
            reason = "Plugin integration tests configure the preset"
        )
    )]
    pub fn set_preset(&self, preset: TranscodePresetId, cx: &mut Context<Self>) {
        if self.running(cx) {
            return;
        }
        self.write_tab(cx, |tab| tab.preset_id = preset);
    }

    fn add_selected(&self, cx: &mut Context<Self>) {
        if self.running(cx) {
            return;
        }
        let services = self.host.services();
        let source = services.active_worklist_id(cx);
        let selected = services.selected_track_ids(cx);
        let mut tab = self.tab(cx);
        let ids = &mut tab.target_track_ids;
        if selected.is_empty() || (!ids.is_empty() && tab.worklist_id != source) {
            return;
        }
        let mut seen: HashSet<_> = ids.iter().copied().collect();
        ids.extend(selected.iter().copied().filter(|id| seen.insert(*id)));
        tab.worklist_id = source;
        self.host.set_state(&tab, cx);
    }

    fn clear_queue(&mut self, cx: &mut Context<Self>) {
        if self.running(cx) {
            return;
        }
        self.jobs.update(cx, |store, cx| {
            store.entries.remove(&self.tab_id);
            cx.notify();
        });
        self.tracks.clear();
        self.write_tab(cx, |tab| {
            tab.target_track_ids.clear();
            tab.worklist_id = None;
        });
        cx.notify();
    }

    fn remove_target(&self, track_id: i64, cx: &mut Context<Self>) {
        if self.running(cx) {
            return;
        }
        self.write_tab(cx, |tab| {
            tab.target_track_ids.retain(|id| *id != track_id);
            if tab.target_track_ids.is_empty() {
                tab.worklist_id = None;
            }
        });
    }

    fn ensure_tracks(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        if self.loaded_ids.as_deref() == Some(ids) {
            return;
        }
        self.loaded_ids = Some(ids.to_vec());
        self.load_gen = self.load_gen.wrapping_add(1);
        if ids.is_empty() {
            self.tracks.clear();
            return;
        }
        let generation = self.load_gen;
        let app = self.host.services().app(cx);
        let ids = ids.to_vec();
        spawn_blocking(
            &self.host,
            cx,
            move || app.get_tracks(&TrackIdsParams { ids }),
            move |this, result, cx| {
                if this.load_gen != generation {
                    return;
                }
                this.tracks = result.unwrap_or_default();
                cx.notify();
            },
        );
    }

    /// Load track rows synchronously for the deterministic playground scene.
    #[cfg(feature = "test-support")]
    pub fn load_tracks_sync(&mut self, cx: &mut Context<Self>) {
        let ids = self.tab(cx).target_track_ids;
        let app = self.host.services().app(cx);
        self.loaded_ids = Some(ids.clone());
        self.tracks = if ids.is_empty() {
            Vec::new()
        } else {
            app.get_tracks(&TrackIdsParams { ids }).unwrap_or_default()
        };
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.host.services().native_dialogs_enabled(cx) {
            self.dest_input
                .update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        spawn_blocking(
            &self.host,
            cx,
            || rfd::FileDialog::new().pick_folder(),
            |this, path, cx| {
                if let Some(path) = path {
                    this.set_dest(path.to_string_lossy().to_string(), cx);
                }
            },
        );
    }
}

impl Render for TranscodeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tab = self.tab(cx);
        let active_worklist = self.host.services().active_worklist_id(cx);
        if !tab.target_track_ids.is_empty()
            && tab.worklist_id.is_none()
            && active_worklist.is_some()
        {
            // Bind a queue without a source to the current worklist.
            tab.worklist_id = active_worklist;
            self.host.set_state(&tab, cx);
        }
        self.ensure_tracks(&tab.target_track_ids, cx);
        if self.dest_input.read(cx).value().as_ref() != tab.dest_dir
            && tab.dest_dir != self.dest_text
        {
            self.dest_text = tab.dest_dir.clone();
        }
        sync_input(&self.dest_input, &self.dest_text, window, cx);
        sync_input_placeholder(
            &self.dest_input,
            &mut self.dest_placeholder,
            self.host.t("transcode.summaryDefaultDestination", cx),
            window,
            cx,
        );
        let tab_id = self.tab_id.clone();
        let services = self.host.services();
        let theme = services.theme(cx);
        let width = services.pane_size(&tab_id, window, cx).width.as_f32();
        let preset_id = tab.preset_id;
        let job = self.job(cx).cloned();
        let running = matches!(job, Some(Job::Running(_)));
        let ids = tab.target_track_ids;
        let selected_empty = services.selected_track_ids(cx).is_empty();
        let cue = self.tracks.iter().any(|track| track.row.cue_path.is_some());
        let pane = cx.entity();
        let add_pane = pane.clone();
        let clear_pane = pane.clone();
        let mut actions = div()
            .id(SharedString::from(format!("transcode-actions-{tab_id}")))
            .test_support()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .child(
                MonoButton::new(
                    SharedString::from(format!("transcode-add-selected-{tab_id}")),
                    self.host.t("transcode.addSelected", cx),
                )
                .size(MonoButtonSize::Xs)
                .build(&theme, cx)
                .icon(Icon::new(IconName::Plus))
                .disabled(
                    selected_empty
                        || running
                        || (!ids.is_empty() && tab.worklist_id != active_worklist),
                )
                .on_click(move |_e, _w, cx| add_pane.update(cx, |this, cx| this.add_selected(cx))),
            )
            .when(!ids.is_empty(), |actions| {
                let label = self.host.t("transcode.clearTargets", cx);
                actions.child(
                    MonoButton::icon_only(
                        SharedString::from(format!("transcode-clear-{tab_id}")),
                        IconName::Trash,
                        label.clone(),
                    )
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .accessibility_label(label)
                    .disabled(running)
                    .on_click(move |_e, _w, cx| {
                        clear_pane.update(cx, |this, cx| this.clear_queue(cx))
                    }),
                )
            })
            .when(!running, |actions| {
                actions.child(
                    MonoButton::new(
                        SharedString::from(format!("transcode-start-{tab_id}")),
                        self.host.t("transcode.start", cx),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .disabled(
                        running
                            || ids.is_empty()
                            || self.presets.is_empty()
                            || tab.worklist_id.is_none(),
                    )
                    .on_click(move |_e, _w, cx| pane.update(cx, |this, cx| this.start(cx))),
                )
            });
        let mut body = div().flex().flex_col().gap_2().pb(metrics::SPACE_16);
        if let Some(Job::Running(job)) = &job {
            let running_label = self.host.t("transcode.running", cx);
            let cancel = job.cancel.clone();
            let cancelling = cancel.load(Ordering::Relaxed);
            let active = job.current_path.is_some();
            let store = self.jobs.clone();
            actions = actions.child(
                MonoButton::new(
                    SharedString::from(format!("transcode-cancel-{tab_id}")),
                    self.host.t("transcode.cancel", cx),
                )
                .size(MonoButtonSize::Xs)
                .build(&theme, cx)
                .disabled(cancelling)
                .on_click(move |_, _, cx| {
                    cancel.store(true, Ordering::Relaxed);
                    store.update(cx, |_, cx| cx.notify());
                }),
            );
            body = body
                .child(AlertBanner::new(
                    SharedString::from(format!("transcode-running-{tab_id}")),
                    AlertTone::Info,
                    running_label.clone(),
                    "",
                    theme,
                ))
                .child(progress_bar(
                    &tab_id,
                    job.processed,
                    job.total,
                    active,
                    running_label,
                    theme,
                    cx,
                ))
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap_1()
                                .when(active, |row| {
                                    row.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "transcode-in-flight-{tab_id}"
                                            )))
                                            .test_support()
                                            .child(Spinner::new().xsmall()),
                                    )
                                })
                                .child(progress_count(&tab_id, job.processed, job.total))
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "transcode-current-{tab_id}"
                                        )))
                                        .test_support()
                                        .min_w(px(0.))
                                        .text_ellipsis()
                                        .aria_label(
                                            job.current_path
                                                .as_deref()
                                                .unwrap_or_default()
                                                .to_owned(),
                                        )
                                        .child(observed_text(
                                            job.current_path
                                                .as_deref()
                                                .unwrap_or_default()
                                                .to_owned(),
                                        )),
                                ),
                        ),
                );
        }
        body = body.child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(self.host.t("transcode.body", cx)),
        );
        body = body.child(self.host.t("transcode.preset", cx));
        if self.presets.is_empty() {
            body = body.child(self.host.t("transcode.noPresets", cx));
        }
        let mut presets = self.preset_group(width, cx);
        for (index, preset) in self.presets.iter().enumerate() {
            let selected = preset.id == preset_id;
            let specs = format_preset_specs(preset, &self.host, cx);
            let kind = if preset.lossless {
                self.host.t("transcode.presetKindLossless", cx)
            } else if preset.variable_bitrate {
                self.host.t("transcode.presetKindVbr", cx)
            } else {
                self.host.t("transcode.presetKindCbr", cx)
            };
            let id = preset.id;
            let pane = cx.entity();
            presets = presets.child(
                Radio::new(SharedString::from(format!(
                    "transcode-preset-{tab_id}-{}",
                    preset.id.as_str()
                )))
                .col_start(if services.is_rtl(cx) {
                    (usize::from(preset_grid_cols(width))
                        - index % usize::from(preset_grid_cols(width))) as i16
                } else {
                    (index % usize::from(preset_grid_cols(width))) as i16 + 1
                })
                .row_start((index / usize::from(preset_grid_cols(width))) as i16 + 1)
                .text_start(cx)
                .checked(selected)
                .disabled(running)
                .accessibility_label(SharedString::from(format!(
                    "{} {specs}",
                    preset.id.as_str()
                )))
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap_2()
                .p(metrics::SPACE_10)
                .rounded(metrics::RADIUS_MD)
                .border_1()
                .border_color(if selected { theme.accent } else { theme.border })
                .bg(if selected {
                    theme.bg_sel
                } else if theme.is_dark {
                    theme.bg
                } else {
                    theme.bg_elev
                })
                .focus_visible(move |style| style.border_color(theme.focus))
                .when(!running, |card| card.cursor_pointer())
                .when(!selected && !running, |card| {
                    card.hover(move |s| s.bg(theme.bg_hover).border_color(theme.border_strong))
                })
                .on_change(move |_, _, _, cx| {
                    pane.update(cx, |this, cx| this.set_preset(id, cx));
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_MD)
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(theme.fg)
                                .child(preset.id.as_str().to_owned()),
                        )
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_2)
                                .child(specs),
                        ),
                )
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .flex_shrink_0()
                        .child(StatusBadge::new(
                            SharedString::from(format!(
                                "transcode-kind-{tab_id}-{}",
                                preset.id.as_str()
                            )),
                            kind,
                            if preset.lossless {
                                BadgeVariant::Ok
                            } else {
                                BadgeVariant::Neutral
                            },
                            theme,
                        ))
                        .when(selected, |row| {
                            row.child(
                                Icon::new(IconName::Check)
                                    .size(metrics::ICON_SIZE_SM)
                                    .text_color(theme.fg),
                            )
                        }),
                ),
            );
        }
        let choose_pane = cx.entity();
        let clear_dir = cx.entity();
        body = body
            .child(presets)
            .child(self.host.t("transcode.output", cx))
            .child(
                MonoInput::new(&self.dest_input, theme)
                    .size(MonoInputSize::Md)
                    .id(SharedString::from(format!("transcode-output-dir-{tab_id}")))
                    .disabled(running)
                    .aria_label(SharedString::from(self.host.t("transcode.output", cx))),
            )
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_2XS)
                    .text_color(theme.fg_3)
                    .child(self.host.t("transcode.outputHint", cx)),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap_1()
                    .child(
                        MonoButton::new(
                            SharedString::from(format!("transcode-choose-{tab_id}")),
                            self.host.t("transcode.chooseFolder", cx),
                        )
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .icon(Icon::new(IconName::FolderOpen))
                        .disabled(running)
                        .on_click(move |_e, window, cx| {
                            choose_pane.update(cx, |this, cx| this.choose_folder(window, cx));
                        }),
                    )
                    .when(!self.dest_text.is_empty(), |this| {
                        this.child(
                            MonoButton::new(
                                SharedString::from(format!("transcode-clear-folder-{tab_id}")),
                                self.host.t("transcode.clearFolder", cx),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .size(MonoButtonSize::Xs)
                            .build(&theme, cx)
                            .disabled(running)
                            .on_click(move |_e, _w, cx| {
                                clear_dir.update(cx, |this, cx| this.set_dest(String::new(), cx));
                            }),
                        )
                    }),
            );
        body = body.child(
            div()
                .id(SharedString::from(format!(
                    "transcode-queue-heading-{tab_id}"
                )))
                .test_support()
                .font_features(tabular_font_features())
                .child(observed_text(format!(
                    "{} ({})",
                    self.host.t("transcode.trackCount", cx),
                    ids.len()
                ))),
        );
        if ids.is_empty() {
            body = body.child(
                EmptyState::new(
                    SharedString::from(format!("transcode-empty-{tab_id}")),
                    IconName::Disc3,
                    self.host.t("transcode.emptyTargets", cx),
                    self.host.t("transcode.subtitle", cx),
                    theme,
                )
                .density(rv_ui_kit::components::empty_state::EmptyDensity::Compact),
            );
        }
        if cue {
            body = body.child(AlertBanner::new(
                SharedString::from(format!("transcode-cue-{tab_id}")),
                AlertTone::Cue,
                self.host.t("transcode.cueNote", cx),
                "",
                theme,
            ));
        }
        for track in &self.tracks {
            let spec = format_compact_audio_spec(
                &track.row.container,
                &track.row.codec,
                track.row.bit_depth,
                track.row.sample_rate,
                track.row.bitrate,
                track.row.cue_path.is_some(),
            )
            .unwrap_or_else(|| track.row.codec.clone());
            let spec = if services.is_rtl(cx) {
                format!("{} ← {spec}", preset_id.as_str())
            } else {
                format!("{spec} → {}", preset_id.as_str())
            };
            let title = track
                .row
                .title
                .clone()
                .unwrap_or_else(|| self.host.t("transcode.untitled", cx));
            let id = track.row.id;
            let pane = cx.entity();
            body = body.child(
                div()
                    .id(SharedString::from(format!(
                        "transcode-target-{tab_id}-{id}"
                    )))
                    .test_support()
                    .aria_label(SharedString::from(format!("{title} {spec}")))
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py(metrics::SPACE_6)
                    .rounded(px(theme.radius_md))
                    .hover(|s| s.bg(theme.bg_hover))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .font_family(rv_ui_kit::theme::mono_font_family(cx))
                                    .font_features(tabular_font_features())
                                    .child(observed_text(spec)),
                            ),
                    )
                    .child({
                        let remove_label = self.host.t("transcode.removeTarget", cx);
                        MonoButton::icon_only(
                            SharedString::from(format!("transcode-remove-{tab_id}-{id}")),
                            IconName::X,
                            remove_label.clone(),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .accessibility_label(remove_label)
                        .disabled(running)
                        .on_click(move |_e, _w, cx| {
                            pane.update(cx, |this, cx| this.remove_target(id, cx))
                        })
                    }),
            );
        }
        if let Some(Job::Finished {
            worklist_id,
            result,
            cancelled,
            processed,
            total,
        }) = job
        {
            if cancelled {
                body = body.child(AlertBanner::new(
                    SharedString::from(format!("transcode-cancelled-{tab_id}")),
                    AlertTone::Info,
                    self.host.t("transcode.status.cancelled", cx),
                    "",
                    theme,
                ));
            }
            if result.is_ok() {
                body = body.child(progress_bar(
                    &tab_id,
                    processed,
                    total,
                    false,
                    self.host.t("transcode.title", cx),
                    theme,
                    cx,
                ));
            }
            body = body.child(progress_count(&tab_id, processed, total));
            match result {
                Ok(result) => {
                    body = body.child(self.render_result(&tab_id, worklist_id, &result, theme, cx))
                }
                Err(error) => {
                    body = body.child(AlertBanner::new(
                        SharedString::from(format!("transcode-error-{tab_id}")),
                        AlertTone::Err,
                        self.host.t("transcode.error", cx),
                        error,
                        theme,
                    ))
                }
            }
        }
        pane_shell(
            SharedString::from(format!("transcode-scroll-{tab_id}")),
            theme,
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap_1()
                .child(Icon::new(IconName::RefreshCw).size(metrics::ICON_SIZE_SM))
                .child(self.host.t("transcode.title", cx)),
            actions,
            body,
            cx,
        )
        .id(SharedString::from(format!("transcode-pane-{tab_id}")))
        .test_support()
    }
}

fn progress_bar(
    tab: &str,
    processed: usize,
    total: usize,
    _active: bool,
    label: String,
    theme: MonoTheme,
    _cx: &gpui_kit::App,
) -> impl IntoElement {
    let percent = if total == 0 {
        0.
    } else {
        100. * processed as f32 / total as f32
    };
    MonoProgress::new(
        SharedString::from(format!("transcode-progress-{tab}")),
        theme,
    )
    .value(percent)
    .accessibility_label(label)
    .color(theme.accent)
    .w_full()
    .size(MonoProgressSize::Xs)
}

fn progress_count(tab: &str, processed: usize, total: usize) -> impl IntoElement {
    let count = format!("{processed} / {total}");
    div()
        .id(SharedString::from(format!("transcode-count-{tab}")))
        .test_support()
        .aria_label(count.clone())
        .font_features(tabular_font_features())
        .child(observed_text(count))
}

fn format_preset_specs(preset: &TranscodePreset, host: &PluginHost, cx: &gpui_kit::App) -> String {
    let codec = preset.codec.to_uppercase();
    if preset.lossless {
        host.t_args("transcode.presetLossless", &[("codec", &codec)], cx)
    } else if preset.variable_bitrate && preset.bitrate_kbps.is_none() {
        host.t_args("transcode.presetVbr", &[("codec", &codec)], cx)
    } else if preset.variable_bitrate {
        host.t_args(
            "transcode.presetBitrateVbr",
            &[
                ("codec", &codec),
                (
                    "bitrate",
                    &preset.bitrate_kbps.unwrap_or_default().to_string(),
                ),
            ],
            cx,
        )
    } else {
        host.t_args(
            "transcode.presetBitrate",
            &[
                ("codec", &codec),
                (
                    "bitrate",
                    &preset.bitrate_kbps.unwrap_or_default().to_string(),
                ),
            ],
            cx,
        )
    }
}

fn preset_grid_cols(width: f32) -> u16 {
    match width {
        width if width >= 540. => 3,
        width if width >= 320. => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_grid_uses_compact_breakpoints() {
        for (width, columns) in [(319., 1), (320., 2), (539., 2), (540., 3)] {
            assert_eq!(preset_grid_cols(width), columns);
        }
    }
}
