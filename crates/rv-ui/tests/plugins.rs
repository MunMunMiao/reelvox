#![forbid(unsafe_code)]

#[path = "plugins/chat.rs"]
mod chat;
#[path = "plugins/chat_scroller.rs"]
mod chat_scroller;
#[path = "plugins/chat_settings.rs"]
mod chat_settings;
#[path = "plugins/cover_viewer.rs"]
mod cover_viewer;
#[path = "plugins/dsp.rs"]
mod dsp;
#[path = "plugins/forensics.rs"]
mod forensics;
#[path = "plugins/library.rs"]
mod library;
#[path = "plugins/lyrics.rs"]
mod lyrics;
#[path = "plugins/oscilloscope.rs"]
mod oscilloscope;
#[path = "plugins/peak_meter.rs"]
mod peak_meter;
#[path = "plugins/playback.rs"]
mod playback;
#[path = "plugins/player.rs"]
mod player;
#[path = "plugins/properties.rs"]
mod properties;
#[path = "plugins/spectrogram.rs"]
mod spectrogram;
#[path = "plugins/spectrum.rs"]
mod spectrum;
#[path = "plugins/transcode.rs"]
mod transcode;
