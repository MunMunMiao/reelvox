//! Async persisted-settings sync for [`LyricsView`].
//!
//! Keeps SQLite reads and writes off the GPUI thread while coordinating optimistic UI state,
//! generation-guarded reads, and single-flight coalesced writes through [`LyricsSettingsSync`].

use gpui_kit::Context;
use rv_core::RpcErrorPayload;
use rv_media::lyrics::{LyricsPluginSettings, LyricsReadSource, LyricsSaveTarget};
use rv_plugin_api::tasks::spawn_blocking;
use rv_ui_kit::components::ToastTone;

use super::LyricsView;
use crate::state::{LYRICS_PLUGIN, LyricsConfig, LyricsMode};

impl LyricsView {
    pub(super) fn load_plugin_settings(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.settings_sync.begin_read() else {
            return;
        };
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || app.get_lyrics_settings(),
            move |view, result, cx| view.finish_plugin_settings_load(generation, result, cx),
        );
    }

    fn finish_plugin_settings_load(
        &mut self,
        generation: u64,
        result: Result<LyricsPluginSettings, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        let Ok(settings) = result else {
            return;
        };
        if !self.settings_sync.finish_read(generation, settings) {
            return;
        }
        self.rebuild_groups();
        if self.state.mode == LyricsMode::Edit
            && self.draft.as_ref().is_none_or(|draft| !draft.is_dirty())
        {
            self.draft = Some(self.fresh_draft());
        }
        cx.notify();
    }

    pub(super) fn apply_read_source(&mut self, source: LyricsReadSource, cx: &mut Context<Self>) {
        let mut next = self.plugin_settings();
        if next.read_source == source {
            return;
        }
        next.read_source = source;
        self.enqueue_plugin_settings(next, cx);
        self.rebuild_groups();
        cx.notify();
    }

    pub(super) fn apply_save_target(&mut self, target: LyricsSaveTarget, cx: &mut Context<Self>) {
        let mut next = self.plugin_settings();
        if next.save_target == target {
            return;
        }
        next.save_target = target;
        self.enqueue_plugin_settings(next, cx);
        cx.notify();
    }

    pub(super) fn reset_defaults(&mut self, cx: &mut Context<Self>) {
        self.state.config = LyricsConfig::default();
        self.persist_state(cx);
        self.enqueue_plugin_settings(LyricsPluginSettings::default(), cx);
        self.rebuild_groups();
        cx.notify();
    }

    fn enqueue_plugin_settings(&mut self, next: LyricsPluginSettings, cx: &mut Context<Self>) {
        if let Some((generation, settings)) = self.settings_sync.enqueue_write(next) {
            self.flush_plugin_settings_write(generation, settings, cx);
        }
    }

    fn flush_plugin_settings_write(
        &mut self,
        generation: u64,
        settings: LyricsPluginSettings,
        cx: &mut Context<Self>,
    ) {
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || app.set_lyrics_settings(settings),
            move |view, result, cx| view.finish_plugin_settings_write(generation, result, cx),
        );
    }

    fn finish_plugin_settings_write(
        &mut self,
        generation: u64,
        result: Result<LyricsPluginSettings, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(persisted) => {
                let outcome = self.settings_sync.finish_write_ok(generation, persisted);
                if outcome.broadcast {
                    self.host
                        .services()
                        .notify_plugin_settings_changed(LYRICS_PLUGIN, cx);
                }
                if let Some((next_gen, next_settings)) = outcome.next_write {
                    self.flush_plugin_settings_write(next_gen, next_settings, cx);
                } else if outcome.changed {
                    self.rebuild_groups();
                    cx.notify();
                }
            }
            Err(error) => {
                let outcome = self.settings_sync.finish_write_err(generation);
                if let Some((next_gen, next_settings)) = outcome.next_write {
                    self.flush_plugin_settings_write(next_gen, next_settings, cx);
                    return;
                }
                if outcome.rolled_back {
                    let message = self.host.t_args(
                        "lyrics.error.saveFailed",
                        &[("reason", error.message.as_str())],
                        cx,
                    );
                    self.host.services().push_toast(message, ToastTone::Err, cx);
                    if outcome.changed {
                        self.rebuild_groups();
                    }
                    cx.notify();
                }
            }
        }
    }
}
