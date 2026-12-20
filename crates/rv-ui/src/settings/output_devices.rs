//! Output & Devices tab: Scheme A native audio output (CoreAudio / WASAPI / PipeWire·ALSA Direct),
//! split into 3 archival cards and dynamically pruned by `AppCapabilities` and selected device
//! hardware capabilities. Zero DSP chain controls.

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, Styled, div, px};
use rv_components::badges::{BadgeVariant, StatusBadge};
use rv_components::{
    ControlSize, FieldRow, MonoButton, MonoButtonVariant, MonoDropdownSelect, MonoSegmentedTab,
    MonoSegmentedTabs, MonoSwitch, SectionHeader, SelectOption, SettingsCard,
};
use rv_core::{
    AudioOutputDeviceInfo, DitherMode, DsdToPcmGainDb, DsdTransportMode, ExclusiveReleasePolicy,
    HardwareBufferDuration, Locale, MaxHardwareBitDepth, MaxHardwareSampleRate,
    MultichannelOutputPolicy, OutputAccessMode, VolumeControlMode, WasapiExclusiveTransport,
};
use rv_plugin_api::settings::segmented_tabs_control;
use rv_ui_kit::theme::metrics;

use crate::state::WorkbenchState;

use super::playback_control::patch_playback;
use super::{SettingsDialogView, settings_bottom_spacer, settings_inset_x};

const OUTPUT_SELECT_W: gpui_kit::Pixels = px(224.);

const DAC_SWITCH_DELAYS_MS: [(u16, &str, &str); 5] = [
    (
        0,
        "settings-dac-delay-option-0",
        "settings.playback.dacSwitchDelayOption.ms0",
    ),
    (
        100,
        "settings-dac-delay-option-100",
        "settings.playback.dacSwitchDelayOption.ms100",
    ),
    (
        150,
        "settings-dac-delay-option-150",
        "settings.playback.dacSwitchDelayOption.ms150",
    ),
    (
        250,
        "settings-dac-delay-option-250",
        "settings.playback.dacSwitchDelayOption.ms250",
    ),
    (
        500,
        "settings-dac-delay-option-500",
        "settings.playback.dacSwitchDelayOption.ms500",
    ),
];

pub(super) struct OutputDevicesPane {
    pub output_devices: Vec<AudioOutputDeviceInfo>,
    pub devices_loaded: bool,
    #[cfg(test)]
    pub test_output_devices: Option<Vec<AudioOutputDeviceInfo>>,
}

impl OutputDevicesPane {
    pub(super) fn new() -> Self {
        Self {
            output_devices: Vec::new(),
            devices_loaded: false,
            #[cfg(test)]
            test_output_devices: None,
        }
    }

    pub(super) fn ensure_devices_loaded(&mut self, state: &Entity<WorkbenchState>, cx: &App) {
        if !self.devices_loaded {
            self.reload_devices(state, cx);
        }
    }

    pub(super) fn reload_devices(&mut self, state: &Entity<WorkbenchState>, cx: &App) {
        #[cfg(test)]
        if let Some(devices) = &self.test_output_devices {
            self.output_devices = devices.clone();
            self.devices_loaded = true;
            return;
        }
        self.output_devices = state.read(cx).app().list_audio_output_devices();
        self.devices_loaded = true;
    }
}

pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    dialog_width: f32,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    view.output_devices.ensure_devices_loaded(&view.state, cx);
    let state = view.state.clone();
    let (theme, locale, playback, caps) = {
        let snapshot = state.read(cx);
        (
            snapshot.mono_theme(),
            snapshot.locale(),
            snapshot.settings().playback.clone(),
            snapshot.app().app_capabilities(),
        )
    };
    let inset_x = settings_inset_x(dialog_width);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let mut rows = Vec::new();

    let active_device_id = playback.output_device_id.as_deref();
    let matched_device = active_device_id.and_then(|id| {
        view.output_devices
            .output_devices
            .iter()
            .find(|dev| dev.id == id)
    });
    let default_device = view
        .output_devices
        .output_devices
        .iter()
        .find(|dev| dev.is_system_default);
    let effective_device = matched_device.or(default_device);
    let device_supports_exclusive = effective_device.is_none_or(|dev| dev.supports_exclusive);
    let device_supports_native_dsd = caps.audio_output.supports_native_dsd_platform
        && effective_device.is_some_and(|dev| dev.supports_native_dsd);
    let device_supports_hw_volume = effective_device.is_none_or(|dev| dev.supports_hardware_volume);
    let device_supports_multichannel = effective_device.is_none_or(|dev| {
        dev.max_channels
            .or(dev.default_channels)
            .is_none_or(|ch| ch > 2)
    });
    let is_shared = playback.output_access_mode == OutputAccessMode::Shared;
    let is_bit_perfect = playback.output_access_mode == OutputAccessMode::ExclusiveBitPerfect;

    // -------------------------------------------------------------------------
    // Card 1: Output Device & Exclusive Driver
    // -------------------------------------------------------------------------
    rows.push(
        SectionHeader::new(
            "settings-output-devices-header",
            text("settings.nav.outputDevices"),
            theme,
        )
        .into_any_element(),
    );

    let is_disconnected = active_device_id.is_some() && matched_device.is_none();
    let trigger_label = match (active_device_id, matched_device) {
        (None, _) => text("settings.playback.outputDeviceSystemDefault"),
        (Some(_), Some(device)) => device.name.clone(),
        (Some(id), None) => state.read(cx).t_args(
            "settings.playback.outputDeviceDisconnected",
            &[("name", id)],
        ),
    };

    let mut device_options = vec![SelectOption::new(
        "settings-output-device-option-default",
        text("settings.playback.outputDeviceSystemDefault"),
        0usize,
        active_device_id.is_none(),
    )];
    let mut device_ids: Vec<Option<String>> = vec![None];
    for (index, device) in view.output_devices.output_devices.iter().enumerate() {
        let opt_id = format!("settings-output-device-option-{index}");
        let mut opt = SelectOption::new(
            opt_id.clone(),
            device.name.clone(),
            index + 1,
            active_device_id == Some(device.id.as_str()),
        );
        if device.id.starts_with("hw:") {
            opt = opt.badge(format!("{opt_id}-badge"), "hw:", BadgeVariant::Cue, true);
        }
        device_options.push(opt);
        device_ids.push(Some(device.id.clone()));
    }

    let device_state = state.clone();
    let device_select = MonoDropdownSelect::new(
        "settings-output-device-select",
        trigger_label,
        device_options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(OUTPUT_SELECT_W)
    .min_menu_width(OUTPUT_SELECT_W)
    .align_end()
    .on_select(move |choice, _, cx| {
        let mut next = device_state.read(cx).settings().playback.clone();
        next.output_device_id = device_ids.get(choice).cloned().flatten();
        patch_playback(&device_state, next, cx);
    });

    let refresh_btn = MonoButton::icon_only(
        "settings-output-device-refresh",
        IconName::RefreshCw,
        text("settings.playback.outputDeviceRefresh"),
    )
    .variant(MonoButtonVariant::Secondary)
    .size(ControlSize::Default)
    .tooltip(true)
    .focus_ring()
    .build(&theme, cx)
    .on_click(cx.listener(|this, _event, _window, cx| {
        this.output_devices.reload_devices(&this.state, cx);
        cx.notify();
    }));

    let disconnected_badge = active_device_id.filter(|_| is_disconnected).map(|id| {
        let badge_label = state.read(cx).t_args(
            "settings.playback.outputDeviceDisconnected",
            &[("name", id)],
        );
        StatusBadge::new(
            "settings-output-device-disconnected-badge",
            badge_label,
            BadgeVariant::Warn,
            theme,
        )
        .dot(true)
    });

    let device_control = div()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8)
        .child(device_select)
        .children(disconnected_badge)
        .child(refresh_btn);

    let access_state = state.clone();
    let access_idx = match playback.output_access_mode {
        OutputAccessMode::Shared => 0,
        OutputAccessMode::Exclusive => 1,
        OutputAccessMode::ExclusiveBitPerfect => 2,
    };
    let access_control = MonoSegmentedTabs::new("settings-output-access-options", theme)
        .size(ControlSize::Default)
        .selected_index(access_idx)
        .tabs([
            MonoSegmentedTab::new(text("settings.playback.outputAccessOption.shared"))
                .id("settings-output-access-shared"),
            MonoSegmentedTab::new(text("settings.playback.outputAccessOption.exclusive"))
                .id("settings-output-access-exclusive")
                .disabled(!device_supports_exclusive),
            MonoSegmentedTab::new(text("settings.playback.outputAccessOption.bitPerfect"))
                .id("settings-output-access-bit-perfect")
                .disabled(!device_supports_exclusive),
        ])
        .on_select(move |idx, _, cx| {
            let mode = match idx {
                1 if device_supports_exclusive => OutputAccessMode::Exclusive,
                2 if device_supports_exclusive => OutputAccessMode::ExclusiveBitPerfect,
                _ => OutputAccessMode::Shared,
            };
            let mut next = access_state.read(cx).settings().playback.clone();
            next.output_access_mode = mode;
            patch_playback(&access_state, next, cx);
        });

    let buffer_state = state.clone();
    let buffer_options = [
        ("auto", HardwareBufferDuration::Auto),
        ("25ms", HardwareBufferDuration::Ms25),
        ("50ms", HardwareBufferDuration::Ms50),
        ("100ms", HardwareBufferDuration::Ms100),
        ("200ms", HardwareBufferDuration::Ms200),
        ("500ms", HardwareBufferDuration::Ms500),
    ]
    .into_iter()
    .map(|(suffix, val)| {
        SelectOption::new(
            format!("settings-buffer-duration-{suffix}"),
            buffer_duration_label(locale, val),
            val,
            val == playback.hardware_buffer_duration,
        )
    })
    .collect();
    let buffer_select = MonoDropdownSelect::new(
        "settings-buffer-duration-select",
        buffer_duration_label(locale, playback.hardware_buffer_duration),
        buffer_options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(OUTPUT_SELECT_W)
    .min_menu_width(OUTPUT_SELECT_W)
    .align_end()
    .on_select(move |val, _, cx| {
        let mut next = buffer_state.read(cx).settings().playback.clone();
        next.hardware_buffer_duration = val;
        patch_playback(&buffer_state, next, cx);
    });

    let release_state = state.clone();
    let release_options = [
        ("immediate", ExclusiveReleasePolicy::Immediate),
        ("after-2s", ExclusiveReleasePolicy::After2s),
        ("after-10s", ExclusiveReleasePolicy::After10s),
        ("keep-held", ExclusiveReleasePolicy::KeepHeld),
    ]
    .into_iter()
    .map(|(suffix, val)| {
        SelectOption::new(
            format!("settings-release-policy-{suffix}"),
            release_policy_label(locale, val),
            val,
            val == playback.exclusive_release_policy,
        )
    })
    .collect();
    let release_select = MonoDropdownSelect::new(
        "settings-release-policy-select",
        release_policy_label(locale, playback.exclusive_release_policy),
        release_options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(OUTPUT_SELECT_W)
    .min_menu_width(OUTPUT_SELECT_W)
    .align_end()
    .disabled(is_shared)
    .on_select(move |val, _, cx| {
        if is_shared {
            return;
        }
        let mut next = release_state.read(cx).settings().playback.clone();
        next.exclusive_release_policy = val;
        patch_playback(&release_state, next, cx);
    });

    let delay_ms = playback.dac_rate_switch_delay_ms;
    let delay_options = DAC_SWITCH_DELAYS_MS
        .into_iter()
        .map(|(ms, id, key)| SelectOption::new(id, text(key), ms, ms == delay_ms))
        .collect();
    let delay_state = state.clone();
    let delay_select = MonoDropdownSelect::new(
        "settings-dac-delay-select",
        dac_delay_label(locale, delay_ms),
        delay_options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(OUTPUT_SELECT_W)
    .min_menu_width(OUTPUT_SELECT_W)
    .align_end()
    .disabled(is_shared)
    .on_select(move |ms, _, cx| {
        if is_shared {
            return;
        }
        let mut next = delay_state.read(cx).settings().playback.clone();
        next.dac_rate_switch_delay_ms = ms;
        patch_playback(&delay_state, next, cx);
    });

    let mut card1_rows = vec![
        FieldRow::new(
            "output-device",
            text("settings.playback.outputDevice"),
            theme,
        )
        .highlighted(mark("output-device"))
        .control(device_control),
        FieldRow::new(
            "output-access-mode",
            text("settings.playback.outputAccessMode"),
            theme,
        )
        .highlighted(mark("output-access-mode"))
        .control(access_control),
        FieldRow::new(
            "buffer-duration",
            text("settings.output.bufferDuration"),
            theme,
        )
        .highlighted(mark("buffer-duration"))
        .control(buffer_select),
        FieldRow::new(
            "release-policy",
            text("settings.output.releasePolicy"),
            theme,
        )
        .highlighted(mark("release-policy"))
        .control(release_select),
        FieldRow::new(
            "dac-switch-delay",
            text("settings.playback.dacSwitchDelay"),
            theme,
        )
        .highlighted(mark("dac-switch-delay"))
        .control(delay_select),
    ];

    if caps.audio_output.supports_wasapi_transport_choice {
        let wasapi_state = state.clone();
        let wasapi_idx = match playback.wasapi_exclusive_transport {
            WasapiExclusiveTransport::Auto => 0,
            WasapiExclusiveTransport::EventDriven => 1,
            WasapiExclusiveTransport::PushPolling => 2,
        };
        let wasapi_control = MonoSegmentedTabs::new("settings-wasapi-transport-options", theme)
            .size(ControlSize::Default)
            .selected_index(wasapi_idx)
            .tabs([
                MonoSegmentedTab::new(wasapi_transport_label(
                    locale,
                    WasapiExclusiveTransport::Auto,
                ))
                .id("settings-wasapi-transport-auto")
                .disabled(is_shared),
                MonoSegmentedTab::new(wasapi_transport_label(
                    locale,
                    WasapiExclusiveTransport::EventDriven,
                ))
                .id("settings-wasapi-transport-event")
                .disabled(is_shared),
                MonoSegmentedTab::new(wasapi_transport_label(
                    locale,
                    WasapiExclusiveTransport::PushPolling,
                ))
                .id("settings-wasapi-transport-push")
                .disabled(is_shared),
            ])
            .on_select(move |idx, _, cx| {
                let transport = match idx {
                    1 => WasapiExclusiveTransport::EventDriven,
                    2 => WasapiExclusiveTransport::PushPolling,
                    _ => WasapiExclusiveTransport::Auto,
                };
                let mut next = wasapi_state.read(cx).settings().playback.clone();
                next.wasapi_exclusive_transport = transport;
                patch_playback(&wasapi_state, next, cx);
            });
        card1_rows.push(
            FieldRow::new(
                "wasapi-transport",
                text("settings.output.wasapiTransport"),
                theme,
            )
            .highlighted(mark("wasapi-transport"))
            .control(wasapi_control),
        );
    }

    for item in [
        "output-device",
        "output-access-mode",
        "buffer-duration",
        "release-policy",
        "dac-switch-delay",
        "wasapi-transport",
    ] {
        view.reveal_row(&view.scroll, item, rows.len());
    }
    rows.push(
        SettingsCard::new("settings-output-driver-card", theme)
            .inset_x(inset_x)
            .field_rows(card1_rows)
            .into_any_element(),
    );

    // -------------------------------------------------------------------------
    // Card 2: Hardware Capability Limits & Volume Control
    // -------------------------------------------------------------------------
    rows.push(
        SectionHeader::new(
            "settings-output-limits-volume-header",
            text("settings.output.sectionLimitsAndVolume"),
            theme,
        )
        .into_any_element(),
    );

    let rate_state = state.clone();
    let rate_options = [
        ("auto", MaxHardwareSampleRate::AutoDetect),
        ("48k", MaxHardwareSampleRate::Hz48000),
        ("96k", MaxHardwareSampleRate::Hz96000),
        ("192k", MaxHardwareSampleRate::Hz192000),
        ("384k", MaxHardwareSampleRate::Hz384000),
        ("768k", MaxHardwareSampleRate::Hz768000),
    ]
    .into_iter()
    .map(|(suffix, val)| {
        SelectOption::new(
            format!("settings-max-sample-rate-{suffix}"),
            max_sample_rate_label(locale, val),
            val,
            val == playback.max_hardware_sample_rate,
        )
    })
    .collect();
    let rate_select = MonoDropdownSelect::new(
        "settings-max-sample-rate-select",
        max_sample_rate_label(locale, playback.max_hardware_sample_rate),
        rate_options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(OUTPUT_SELECT_W)
    .min_menu_width(OUTPUT_SELECT_W)
    .align_end()
    .on_select(move |val, _, cx| {
        let mut next = rate_state.read(cx).settings().playback.clone();
        next.max_hardware_sample_rate = val;
        patch_playback(&rate_state, next, cx);
    });

    let depth_state = state.clone();
    let depth_control = segmented_tabs_control(
        (
            "settings-max-bit-depth-options",
            text("settings.output.maxBitDepth"),
        ),
        [
            (
                "settings-max-bit-depth-auto",
                max_bit_depth_label(locale, MaxHardwareBitDepth::AutoDetect),
                MaxHardwareBitDepth::AutoDetect,
            ),
            (
                "settings-max-bit-depth-16",
                max_bit_depth_label(locale, MaxHardwareBitDepth::Bit16),
                MaxHardwareBitDepth::Bit16,
            ),
            (
                "settings-max-bit-depth-24",
                max_bit_depth_label(locale, MaxHardwareBitDepth::Bit24),
                MaxHardwareBitDepth::Bit24,
            ),
            (
                "settings-max-bit-depth-32",
                max_bit_depth_label(locale, MaxHardwareBitDepth::Bit32),
                MaxHardwareBitDepth::Bit32,
            ),
        ],
        playback.max_hardware_bit_depth,
        &theme,
        move |val, cx| {
            let mut next = depth_state.read(cx).settings().playback.clone();
            next.max_hardware_bit_depth = val;
            patch_playback(&depth_state, next, cx);
        },
    );

    let vol_state = state.clone();
    let vol_options = [
        ("software", VolumeControlMode::Software64Bit, is_bit_perfect),
        (
            "hardware",
            VolumeControlMode::HardwareDevice,
            !device_supports_hw_volume,
        ),
        ("fixed-zero", VolumeControlMode::FixedZeroDbfs, false),
    ]
    .into_iter()
    .map(|(suffix, val, disabled)| {
        SelectOption::new(
            format!("settings-volume-mode-{suffix}"),
            volume_mode_label(locale, val),
            val,
            val == playback.volume_control_mode,
        )
        .disabled(disabled)
    })
    .collect();
    let vol_select = MonoDropdownSelect::new(
        "settings-volume-mode-select",
        volume_mode_label(locale, playback.volume_control_mode),
        vol_options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(OUTPUT_SELECT_W)
    .min_menu_width(OUTPUT_SELECT_W)
    .align_end()
    .on_select(move |val, _, cx| {
        if val == VolumeControlMode::Software64Bit && is_bit_perfect {
            return;
        }
        if val == VolumeControlMode::HardwareDevice && !device_supports_hw_volume {
            return;
        }
        let mut next = vol_state.read(cx).settings().playback.clone();
        next.volume_control_mode = val;
        patch_playback(&vol_state, next, cx);
    });

    for item in ["max-sample-rate", "max-bit-depth", "volume-mode"] {
        view.reveal_row(&view.scroll, item, rows.len());
    }
    rows.push(
        SettingsCard::new("settings-output-limits-volume-card", theme)
            .inset_x(inset_x)
            .field_rows([
                FieldRow::new(
                    "max-sample-rate",
                    text("settings.output.maxSampleRate"),
                    theme,
                )
                .highlighted(mark("max-sample-rate"))
                .control(rate_select),
                FieldRow::new("max-bit-depth", text("settings.output.maxBitDepth"), theme)
                    .highlighted(mark("max-bit-depth"))
                    .control(depth_control),
                FieldRow::new("volume-mode", text("settings.output.volumeMode"), theme)
                    .highlighted(mark("volume-mode"))
                    .control(vol_select),
            ])
            .into_any_element(),
    );

    // -------------------------------------------------------------------------
    // Card 3: DSD, MQA Passthrough, Multichannel & Output Quantization
    // -------------------------------------------------------------------------
    rows.push(
        SectionHeader::new(
            "settings-playback-exclusive-dsd",
            text("settings.playback.exclusiveDsdGroup"),
            theme,
        )
        .into_any_element(),
    );

    let dsd_state = state.clone();
    let dsd_control: AnyElement = if device_supports_native_dsd {
        let selected_idx = match playback.dsd_transport_mode {
            DsdTransportMode::Auto => 0,
            DsdTransportMode::DopOnly => 1,
            DsdTransportMode::PcmConvert => 2,
        };
        MonoSegmentedTabs::new("settings-dsd-transport-options", theme)
            .size(ControlSize::Default)
            .selected_index(selected_idx)
            .tabs([
                MonoSegmentedTab::new(text("settings.playback.dsdTransportOption.auto"))
                    .id("settings-dsd-transport-auto")
                    .disabled(is_shared),
                MonoSegmentedTab::new(text("settings.playback.dsdTransportOption.dopOnly"))
                    .id("settings-dsd-transport-dop")
                    .disabled(is_shared),
                MonoSegmentedTab::new(text("settings.playback.dsdTransportOption.pcmConvert"))
                    .id("settings-dsd-transport-pcm")
                    .disabled(is_shared),
            ])
            .on_select(move |idx, _, cx| {
                let mode = match idx {
                    0 => DsdTransportMode::Auto,
                    1 => DsdTransportMode::DopOnly,
                    _ => DsdTransportMode::PcmConvert,
                };
                let mut next = dsd_state.read(cx).settings().playback.clone();
                next.dsd_transport_mode = mode;
                patch_playback(&dsd_state, next, cx);
            })
            .into_any_element()
    } else {
        let selected_idx = match playback.dsd_transport_mode {
            DsdTransportMode::PcmConvert => 1,
            DsdTransportMode::Auto | DsdTransportMode::DopOnly => 0,
        };
        MonoSegmentedTabs::new("settings-dsd-transport-options", theme)
            .size(ControlSize::Default)
            .selected_index(selected_idx)
            .tabs([
                MonoSegmentedTab::new(text("settings.playback.dsdTransportOption.dopOnly"))
                    .id("settings-dsd-transport-dop")
                    .disabled(is_shared),
                MonoSegmentedTab::new(text("settings.playback.dsdTransportOption.pcmConvert"))
                    .id("settings-dsd-transport-pcm")
                    .disabled(is_shared),
            ])
            .on_select(move |idx, _, cx| {
                let mode = if idx == 1 {
                    DsdTransportMode::PcmConvert
                } else {
                    DsdTransportMode::DopOnly
                };
                let mut next = dsd_state.read(cx).settings().playback.clone();
                next.dsd_transport_mode = mode;
                patch_playback(&dsd_state, next, cx);
            })
            .into_any_element()
    };

    let gain_state = state.clone();
    let gain_control = segmented_tabs_control(
        (
            "settings-dsd-pcm-gain-options",
            text("settings.output.dsdPcmGain"),
        ),
        [
            (
                "settings-dsd-pcm-gain-0db",
                "0 dB".to_owned(),
                DsdToPcmGainDb::ZeroDb,
            ),
            (
                "settings-dsd-pcm-gain-3db",
                "+3 dB".to_owned(),
                DsdToPcmGainDb::Plus3Db,
            ),
            (
                "settings-dsd-pcm-gain-6db",
                "+6 dB".to_owned(),
                DsdToPcmGainDb::Plus6Db,
            ),
        ],
        playback.dsd_to_pcm_gain_db,
        &theme,
        move |gain, cx| {
            let mut next = gain_state.read(cx).settings().playback.clone();
            next.dsd_to_pcm_gain_db = gain;
            patch_playback(&gain_state, next, cx);
        },
    );

    let mqa_state = state.clone();
    let mqa_switch = MonoSwitch::new("settings-mqa-mode", theme)
        .checked(playback.mqa_passthrough && !is_shared)
        .disabled(is_shared)
        .accessibility_label(text("settings.playback.mqaPassthrough"))
        .on_click(move |checked, _window, cx| {
            if is_shared {
                return;
            }
            let mut next = mqa_state.read(cx).settings().playback.clone();
            next.mqa_passthrough = *checked;
            patch_playback(&mqa_state, next, cx);
        });

    let multichannel_policy = playback.multichannel_policy;
    let multichannel_options = [
        ("auto", MultichannelOutputPolicy::AutoDownmixToDevice, false),
        (
            "always-stereo",
            MultichannelOutputPolicy::AlwaysStereoDownmix,
            false,
        ),
        (
            "passthrough",
            MultichannelOutputPolicy::MultichannelPassthrough,
            !device_supports_multichannel,
        ),
    ]
    .into_iter()
    .map(|(suffix, value, disabled)| {
        SelectOption::new(
            format!("settings-multichannel-policy-option-{suffix}"),
            multichannel_label(locale, value),
            value,
            value == multichannel_policy,
        )
        .disabled(disabled)
    })
    .collect();
    let multichannel_state = state.clone();
    let multichannel_select = MonoDropdownSelect::new(
        "settings-multichannel-policy-select",
        multichannel_label(locale, multichannel_policy),
        multichannel_options,
        theme,
    )
    .size(ControlSize::Default)
    .trigger_width(OUTPUT_SELECT_W)
    .min_menu_width(OUTPUT_SELECT_W)
    .align_end()
    .on_select(move |policy, _, cx| {
        if policy == MultichannelOutputPolicy::MultichannelPassthrough
            && !device_supports_multichannel
        {
            return;
        }
        let mut next = multichannel_state.read(cx).settings().playback.clone();
        next.multichannel_policy = policy;
        patch_playback(&multichannel_state, next, cx);
    });

    let dither_state = state;
    let dither_idx = match playback.dither_mode {
        DitherMode::Off => 0,
        DitherMode::Tpdf => 1,
        DitherMode::Shibata => 2,
    };
    let dither_control = MonoSegmentedTabs::new("settings-dither-options", theme)
        .selected_index(dither_idx)
        .tabs([
            MonoSegmentedTab::new(text("settings.playback.ditherOption.off"))
                .id("settings-dither-off")
                .disabled(is_bit_perfect),
            MonoSegmentedTab::new(text("settings.playback.ditherOption.tpdf"))
                .id("settings-dither-tpdf")
                .disabled(is_bit_perfect),
            MonoSegmentedTab::new(text("settings.playback.ditherOption.shibata"))
                .id("settings-dither-shibata")
                .disabled(is_bit_perfect),
        ])
        .on_select(move |idx, _, cx| {
            let mode = match idx {
                1 => DitherMode::Tpdf,
                2 => DitherMode::Shibata,
                _ => DitherMode::Off,
            };
            let mut next = dither_state.read(cx).settings().playback.clone();
            next.dither_mode = mode;
            patch_playback(&dither_state, next, cx);
        });

    for item in [
        "dsd-transport-mode",
        "dsd-pcm-gain",
        "multichannel-policy",
        "mqa-passthrough",
        "dither",
    ] {
        view.reveal_row(&view.scroll, item, rows.len());
    }
    rows.push(
        SettingsCard::new("settings-output-dsd-quant-card", theme)
            .inset_x(inset_x)
            .field_rows([
                FieldRow::new(
                    "dsd-transport-mode",
                    text("settings.playback.dsdTransportMode"),
                    theme,
                )
                .highlighted(mark("dsd-transport-mode"))
                .control(dsd_control),
                FieldRow::new("dsd-pcm-gain", text("settings.output.dsdPcmGain"), theme)
                    .highlighted(mark("dsd-pcm-gain"))
                    .control(gain_control),
                FieldRow::new(
                    "multichannel-policy",
                    text("settings.playback.multichannelPolicy"),
                    theme,
                )
                .highlighted(mark("multichannel-policy"))
                .control(multichannel_select),
                FieldRow::new(
                    "mqa-passthrough",
                    text("settings.playback.mqaPassthrough"),
                    theme,
                )
                .highlighted(mark("mqa-passthrough"))
                .control(mqa_switch),
                FieldRow::new("dither", text("settings.playback.dither"), theme)
                    .highlighted(mark("dither"))
                    .control(dither_control),
            ])
            .into_any_element(),
    );
    rows.push(settings_bottom_spacer());

    rows
}

fn buffer_duration_label(locale: Locale, val: HardwareBufferDuration) -> String {
    match val {
        HardwareBufferDuration::Auto => {
            rv_i18n::t(locale, "settings.playback.decoderOption.auto").to_owned()
        }
        HardwareBufferDuration::Ms25 => "25 ms".to_owned(),
        HardwareBufferDuration::Ms50 => "50 ms".to_owned(),
        HardwareBufferDuration::Ms100 => "100 ms".to_owned(),
        HardwareBufferDuration::Ms200 => "200 ms".to_owned(),
        HardwareBufferDuration::Ms500 => "500 ms".to_owned(),
    }
}

fn release_policy_label(locale: Locale, val: ExclusiveReleasePolicy) -> String {
    let key = match val {
        ExclusiveReleasePolicy::Immediate => "settings.output.release.immediate",
        ExclusiveReleasePolicy::After2s => "settings.output.release.after2s",
        ExclusiveReleasePolicy::After10s => "settings.output.release.after10s",
        ExclusiveReleasePolicy::KeepHeld => "settings.output.release.keepHeld",
    };
    rv_i18n::t(locale, key).to_owned()
}

fn wasapi_transport_label(locale: Locale, val: WasapiExclusiveTransport) -> String {
    match val {
        WasapiExclusiveTransport::Auto => {
            rv_i18n::t(locale, "settings.playback.decoderOption.auto").to_owned()
        }
        WasapiExclusiveTransport::EventDriven => "Event".to_owned(),
        WasapiExclusiveTransport::PushPolling => "Push".to_owned(),
    }
}

fn max_sample_rate_label(locale: Locale, val: MaxHardwareSampleRate) -> String {
    match val {
        MaxHardwareSampleRate::AutoDetect => {
            rv_i18n::t(locale, "settings.playback.decoderOption.auto").to_owned()
        }
        MaxHardwareSampleRate::Hz48000 => "48 kHz".to_owned(),
        MaxHardwareSampleRate::Hz96000 => "96 kHz".to_owned(),
        MaxHardwareSampleRate::Hz192000 => "192 kHz".to_owned(),
        MaxHardwareSampleRate::Hz384000 => "384 kHz".to_owned(),
        MaxHardwareSampleRate::Hz768000 => "768 kHz".to_owned(),
    }
}

fn max_bit_depth_label(locale: Locale, val: MaxHardwareBitDepth) -> String {
    match val {
        MaxHardwareBitDepth::AutoDetect => {
            rv_i18n::t(locale, "settings.playback.decoderOption.auto").to_owned()
        }
        MaxHardwareBitDepth::Bit16 => "16-bit".to_owned(),
        MaxHardwareBitDepth::Bit24 => "24-bit".to_owned(),
        MaxHardwareBitDepth::Bit32 => "32-bit".to_owned(),
    }
}

fn volume_mode_label(locale: Locale, val: VolumeControlMode) -> String {
    let key = match val {
        VolumeControlMode::Software64Bit => "settings.output.volumeMode.software64Bit",
        VolumeControlMode::HardwareDevice => "settings.output.volumeMode.hardwareDevice",
        VolumeControlMode::FixedZeroDbfs => "settings.output.volumeMode.fixedZeroDbfs",
    };
    rv_i18n::t(locale, key).to_owned()
}

fn dac_delay_label(locale: Locale, delay_ms: u16) -> String {
    if let Some((_, _, key)) = DAC_SWITCH_DELAYS_MS
        .iter()
        .find(|(ms, _, _)| *ms == delay_ms)
    {
        rv_i18n::t(locale, key).to_owned()
    } else {
        format!("{delay_ms} ms")
    }
}

fn multichannel_label(locale: Locale, policy: MultichannelOutputPolicy) -> String {
    let key = match policy {
        MultichannelOutputPolicy::AutoDownmixToDevice => {
            "settings.playback.multichannelOption.auto"
        }
        MultichannelOutputPolicy::AlwaysStereoDownmix => {
            "settings.playback.multichannelOption.alwaysStereo"
        }
        MultichannelOutputPolicy::MultichannelPassthrough => {
            "settings.playback.multichannelOption.passthrough"
        }
    };
    rv_i18n::t(locale, key).to_owned()
}
