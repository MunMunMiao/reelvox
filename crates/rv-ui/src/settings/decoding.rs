//! Decoding tab: 4 format-group decoder preferences (all defaulting to Auto), SACD area preference,
//! FFmpeg auto-fallback, and CD mastering restoration (HDCD 20-bit + CD de-emphasis).

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Entity, px};
use rv_components::{
    ControlSize, FieldRow, MonoDropdownSelect, MonoSwitch, RadioListCard, RadioListOption,
    SectionHeader, SelectOption, SettingsCard,
};
use rv_core::{DecoderEnginePreference, DsdDecoderPreference, SacdAreaPreference, SettingsPatch};
use rv_ui_kit::theme::MonoTheme;

use crate::state::WorkbenchState;

use super::playback_control::patch_playback;
use super::{SettingsDialogView, settings_bottom_spacer, settings_inset_x};

const DECODER_SELECT_W: gpui_kit::Pixels = px(224.);

pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    dialog_width: f32,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let state = view.state.clone();
    let (theme, locale, playback, sacd_area, ffmpeg_present) = {
        let snapshot = state.read(cx);
        let caps = snapshot.app().app_capabilities();
        (
            snapshot.mono_theme(),
            snapshot.locale(),
            snapshot.settings().playback.clone(),
            snapshot.settings().library.sacd_area_preference,
            caps.media_codecs.ffmpeg_present,
        )
    };
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let prefs = playback.decoder_preferences;
    let mut rows = Vec::new();

    let inset_x = settings_inset_x(dialog_width);
    view.reveal_row(&view.scroll, "decoders", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-decoding-header",
            text("settings.nav.decoding"),
            theme,
        )
        .highlighted(mark("decoders"))
        .into_any_element(),
    );

    let fallback_state = state.clone();
    let fallback_row = FieldRow::new(
        "decoder-auto-fallback",
        text("settings.playback.decoderAutoFallback"),
        theme,
    )
    .highlighted(mark("decoder-auto-fallback"))
    .control(
        MonoSwitch::new("settings-decoder-auto-fallback", theme)
            .checked(prefs.auto_fallback)
            .disabled(!ffmpeg_present)
            .accessibility_label(text("settings.playback.decoderAutoFallback"))
            .on_click(move |checked, _window, cx| {
                let mut next = fallback_state.read(cx).settings().playback.clone();
                next.decoder_preferences.auto_fallback = *checked;
                patch_playback(&fallback_state, next, cx);
            }),
    );

    let decoder_rows = [
        decoder_row(
            "decoder-lossless",
            "settings-decoder-lossless",
            "settings.playback.decoderLossless",
            prefs.lossless_pcm,
            ffmpeg_present,
            mark("decoder-lossless"),
            locale,
            theme,
            state.clone(),
            |p, val| p.lossless_pcm = val,
        ),
        decoder_row(
            "decoder-uncompressed",
            "settings-decoder-uncompressed",
            "settings.playback.decoderUncompressed",
            prefs.uncompressed_pcm,
            ffmpeg_present,
            mark("decoder-uncompressed"),
            locale,
            theme,
            state.clone(),
            |p, val| p.uncompressed_pcm = val,
        ),
        decoder_row(
            "decoder-lossy",
            "settings-decoder-lossy",
            "settings.playback.decoderLossy",
            prefs.lossy_audio,
            ffmpeg_present,
            mark("decoder-lossy"),
            locale,
            theme,
            state.clone(),
            |p, val| p.lossy_audio = val,
        ),
        dsd_decoder_row(
            prefs.dsd_audio,
            ffmpeg_present,
            mark("decoder-dsd"),
            locale,
            theme,
            state.clone(),
        ),
        fallback_row,
    ];

    for item in [
        "decoder-lossless",
        "decoder-uncompressed",
        "decoder-lossy",
        "decoder-dsd",
        "decoder-auto-fallback",
    ] {
        view.reveal_row(&view.scroll, item, rows.len());
    }
    rows.push(
        SettingsCard::new("settings-decoding-engines-card", theme)
            .inset_x(inset_x)
            .field_rows(decoder_rows)
            .into_any_element(),
    );

    view.reveal_row(&view.scroll, "sacd-area-preference", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-decoding-sacd-area",
            text("settings.general.sacdArea"),
            theme,
        )
        .highlighted(mark("sacd-area-preference"))
        .into_any_element(),
    );

    let sacd_state = state.clone();
    let sacd_options = [
        ("prefer-stereo", SacdAreaPreference::PreferStereo),
        (
            "prefer-multichannel",
            SacdAreaPreference::PreferMultichannel,
        ),
        ("import-both", SacdAreaPreference::ImportBoth),
    ]
    .into_iter()
    .map(|(suffix, value)| {
        RadioListOption::new(
            format!("settings-sacd-area-option-{suffix}"),
            sacd_area_label(locale, value),
            value,
            value == sacd_area,
        )
    })
    .collect();
    rows.push(
        RadioListCard::new(
            "settings-sacd-area-card",
            "settings-sacd-area-select",
            text("settings.general.sacdArea"),
            sacd_options,
            theme,
        )
        .inset_x(inset_x)
        .on_select(move |selected, _, cx| {
            sacd_state.update(cx, |state, cx| {
                let mut library = state.settings().library.clone();
                library.sacd_area_preference = selected;
                state.patch_settings(
                    SettingsPatch {
                        library: Some(Some(library)),
                        ..SettingsPatch::default()
                    },
                    cx,
                );
            });
        })
        .into_any_element(),
    );

    rows.push(
        SectionHeader::new(
            "settings-decoding-cd-mastering",
            text("settings.decoding.cdMasteringGroup"),
            theme,
        )
        .into_any_element(),
    );

    let hdcd_state = state.clone();
    let hdcd_row = FieldRow::new("auto-hdcd", text("settings.decoding.autoHdcd"), theme)
        .highlighted(mark("auto-hdcd"))
        .control(
            MonoSwitch::new("settings-decoder-auto-hdcd", theme)
                .checked(prefs.auto_hdcd_expand)
                .accessibility_label(text("settings.decoding.autoHdcd"))
                .on_click(move |checked, _window, cx| {
                    let mut next = hdcd_state.read(cx).settings().playback.clone();
                    next.decoder_preferences.auto_hdcd_expand = *checked;
                    patch_playback(&hdcd_state, next, cx);
                }),
        );

    let deemph_state = state;
    let deemph_row = FieldRow::new(
        "auto-deemphasis",
        text("settings.decoding.autoDeemphasis"),
        theme,
    )
    .highlighted(mark("auto-deemphasis"))
    .control(
        MonoSwitch::new("settings-decoder-auto-deemphasis", theme)
            .checked(prefs.auto_cd_deemphasis)
            .accessibility_label(text("settings.decoding.autoDeemphasis"))
            .on_click(move |checked, _window, cx| {
                let mut next = deemph_state.read(cx).settings().playback.clone();
                next.decoder_preferences.auto_cd_deemphasis = *checked;
                patch_playback(&deemph_state, next, cx);
            }),
    );

    view.reveal_row(&view.scroll, "auto-hdcd", rows.len());
    view.reveal_row(&view.scroll, "auto-deemphasis", rows.len());
    rows.push(
        SettingsCard::new("settings-decoding-mastering-card", theme)
            .inset_x(inset_x)
            .field_rows([hdcd_row, deemph_row])
            .into_any_element(),
    );
    rows.push(settings_bottom_spacer());

    rows
}

fn sacd_area_label(locale: rv_core::Locale, pref: SacdAreaPreference) -> String {
    let key = match pref {
        SacdAreaPreference::PreferStereo => "settings.general.sacdAreaOption.preferStereo",
        SacdAreaPreference::PreferMultichannel => {
            "settings.general.sacdAreaOption.preferMultichannel"
        }
        SacdAreaPreference::ImportBoth => "settings.general.sacdAreaOption.importBoth",
    };
    rv_i18n::t(locale, key).to_owned()
}

fn decoder_pref_label(
    locale: rv_core::Locale,
    pref: DecoderEnginePreference,
    ffmpeg_present: bool,
) -> String {
    let base = match pref {
        DecoderEnginePreference::Auto => rv_i18n::t(locale, "settings.playback.decoderOption.auto"),
        DecoderEnginePreference::Symphonia => {
            rv_i18n::t(locale, "settings.playback.decoderOption.symphonia")
        }
        DecoderEnginePreference::FfmpegSidecar => {
            rv_i18n::t(locale, "settings.playback.decoderOption.ffmpeg")
        }
    };
    if pref == DecoderEnginePreference::FfmpegSidecar && !ffmpeg_present {
        format!(
            "{base} ({})",
            rv_i18n::t(locale, "settings.playback.encoderCapabilityUnavailable")
        )
    } else {
        base.to_owned()
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared single-line decoder family row helper"
)]
fn decoder_row(
    row_id: &'static str,
    select_id: &'static str,
    title_key: &'static str,
    current: DecoderEnginePreference,
    ffmpeg_present: bool,
    highlighted: bool,
    locale: rv_core::Locale,
    theme: MonoTheme,
    state: Entity<WorkbenchState>,
    update: fn(&mut rv_core::DecoderPreferences, DecoderEnginePreference),
) -> FieldRow {
    let options = [
        ("auto", DecoderEnginePreference::Auto),
        ("symphonia", DecoderEnginePreference::Symphonia),
        ("ffmpeg", DecoderEnginePreference::FfmpegSidecar),
    ]
    .into_iter()
    .map(|(suffix, value)| {
        SelectOption::new(
            format!("{select_id}-{suffix}"),
            decoder_pref_label(locale, value, ffmpeg_present),
            value,
            value == current,
        )
        .disabled(value == DecoderEnginePreference::FfmpegSidecar && !ffmpeg_present)
    })
    .collect();

    let picker = MonoDropdownSelect::new(
        select_id,
        decoder_pref_label(locale, current, ffmpeg_present),
        options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(DECODER_SELECT_W)
    .min_menu_width(DECODER_SELECT_W)
    .align_end()
    .on_select(move |selected, _, cx| {
        if selected == DecoderEnginePreference::FfmpegSidecar && !ffmpeg_present {
            return;
        }
        let mut next = state.read(cx).settings().playback.clone();
        update(&mut next.decoder_preferences, selected);
        patch_playback(&state, next, cx);
    });

    FieldRow::new(row_id, rv_i18n::t(locale, title_key), theme)
        .highlighted(highlighted)
        .control(picker)
}

fn dsd_decoder_pref_label(
    locale: rv_core::Locale,
    pref: DsdDecoderPreference,
    ffmpeg_present: bool,
) -> String {
    let base = match pref {
        DsdDecoderPreference::Auto => rv_i18n::t(locale, "settings.playback.decoderOption.auto"),
        DsdDecoderPreference::PureRustDsd => {
            rv_i18n::t(locale, "settings.playback.decoderOption.pureRustDsd")
        }
        DsdDecoderPreference::FfmpegSidecar => {
            rv_i18n::t(locale, "settings.playback.decoderOption.ffmpeg")
        }
    };
    if pref == DsdDecoderPreference::FfmpegSidecar && !ffmpeg_present {
        format!(
            "{base} ({})",
            rv_i18n::t(locale, "settings.playback.encoderCapabilityUnavailable")
        )
    } else {
        base.to_owned()
    }
}

fn dsd_decoder_row(
    current: DsdDecoderPreference,
    ffmpeg_present: bool,
    highlighted: bool,
    locale: rv_core::Locale,
    theme: MonoTheme,
    state: Entity<WorkbenchState>,
) -> FieldRow {
    let options = [
        ("auto", DsdDecoderPreference::Auto),
        ("pure-rust", DsdDecoderPreference::PureRustDsd),
        ("ffmpeg", DsdDecoderPreference::FfmpegSidecar),
    ]
    .into_iter()
    .map(|(suffix, value)| {
        SelectOption::new(
            format!("settings-decoder-dsd-{suffix}"),
            dsd_decoder_pref_label(locale, value, ffmpeg_present),
            value,
            value == current,
        )
        .disabled(value == DsdDecoderPreference::FfmpegSidecar && !ffmpeg_present)
    })
    .collect();

    let picker = MonoDropdownSelect::new(
        "settings-decoder-dsd-select",
        dsd_decoder_pref_label(locale, current, ffmpeg_present),
        options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(DECODER_SELECT_W)
    .min_menu_width(DECODER_SELECT_W)
    .align_end()
    .on_select(move |selected, _, cx| {
        if selected == DsdDecoderPreference::FfmpegSidecar && !ffmpeg_present {
            return;
        }
        let mut next = state.read(cx).settings().playback.clone();
        next.decoder_preferences.dsd_audio = selected;
        patch_playback(&state, next, cx);
    });

    FieldRow::new(
        "decoder-dsd",
        rv_i18n::t(locale, "settings.playback.decoderDsd"),
        theme,
    )
    .highlighted(highlighted)
    .control(picker)
}
