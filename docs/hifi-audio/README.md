# Reelvox Hi-Fi 音频技术调研、选型矩阵与三期架构知识库

本目录永久归档 Reelvox **Hi-Fi 音频解码、母带编码、桌面三端硬件独占直通、64-bit 发烧 DSP 工作站与 AI 音频鉴伪引擎**从早期行业调研、候选库选型对比、顶层解耦蓝图到三期工程落地的全套技术文献，供未来迭代、问题排查与架构审计随时查阅。

---

## 一、技术调研与选型专题文章（`docs/hifi-audio/`）

| 序号 | 文档 | 核心收录内容 |
| :--- | :--- | :--- |
| **01** | [01-players-and-audio-formats-landscape.md](01-players-and-audio-formats-landscape.md)<br>**市面知名 Hi-Fi 播放器架构与音乐格式全图谱** | `Roon`、`HQPlayer`、`Audirvāna`、`foobar2000`、`JRiver`、`Swinsian/Pine`、`MPD/DeaDBeeF`、`XLD/dBpoweramp` 底层架构拆解；5 大编解码工程路线对比；流行主流 / 小众发烧（APE、WavPack、TAK、TTA、SHN、MPC、MQA、HDCD、DTS-in-WAV）/ 原盘母带级（SACD `.iso` Scarlet Book、DSF、DSDIFF `.dff`、DXD、RF64/W64、DVD-A MLP、蓝光 TrueHD/DTS-HD MA、外挂/内嵌 CUE）全格式百科与旧基线诊断。 |
| **02** | [02-codec-driver-and-dsp-selection-matrix.md](02-codec-driver-and-dsp-selection-matrix.md)<br>**全格式编解码器、三端独占驱动与 DSP 选型优劣大矩阵** | 5 条工程选型硬标尺；逐格式**解码器**候选对比（`Symphonia` vs `claxon` vs `libFLAC` vs `libsndfile` vs `FFmpeg`、`scarletbook` vs GPL `libsacd`、纯 Rust `WavPackDsdDecoder`、`DtsWavGuard`）；逐格式**编码器**候选对比（`flacenc` + 8 KB `PADDING`、macOS `AudioToolbox aac_at` / Win `MediaFoundation aac_mf` vs `libfdk-aac` 红线、FFmpeg `wavpackenc.c` 不支持 DSD 的实测避坑与纯 Rust `WavPackDsdEncoder`）；**桌面三端声卡独占驱动**选型（`coreaudio-rs` Hog/Integer、`wasapi` Exclusive Event/Push vs Steinberg ASIO GPLv3 红线、Linux `alsa` `hw:` 原生 USB DSD）。 |
| **03** | [03-switchable-architecture-blueprint.md](03-switchable-architecture-blueprint.md)<br>**内置多后端可切换架构总蓝图** | 为什么「编译期内置多套互补引擎 + 运行期设置页切换」优于开放第三方 `.dll/.dylib/.so` 动态插件；统一帧契约与防爆音硬件互锁三铁律；Tier 0 → Tier 6 完整解耦拓扑图；`VoiceFeeder` / `RtOutput` 双级零分配实时流水线与 `BitPerfectRaw` 物理短路通道原理。 |
| **04** | [04-dsp-and-forensics-industry-benchmark.md](04-dsp-and-forensics-industry-benchmark.md)<br>**专业 DSP 工作站与音频鉴伪软件横向对比** | 对标 `Roon MUSE`、`foobar2000`、`HQPlayer`、`Equalizer APO + Peace`、`CamillaDSP`、`FabFilter Pro-Q` 的 DSP 能力矩阵；对标 `Spek / iZotope RX`、`Lossless Audio Checker (LAC)`、`auCDtect`、`Fakin' The Funk?`、`XiVero MusicScope`、`MAAT DROffline / foo_dr_meter / foo_verifier` 的鉴伪体检矩阵；防误杀老模拟录音的三维复合判据、`Bit-Monitor`、Pre/Post RTA 频谱底图与防破音自动 `Preamp` 护栏。 |

---

## 二、三期工程设计规范（Approved Specs）与实施计划（Plans）

| 阶段 | 已批准设计规范（Design Spec） | 分步实施计划（Implementation Plan） | 核心里程碑 |
| :--- | :--- | :--- | :--- |
| **项目 1/3** | [2026-12-12-hifi-codec-decoupling-design.md](../superpowers/specs/2026-12-12-hifi-codec-decoupling-design.md) | [2026-12-12-hifi-codec-decoupling.md](../superpowers/plans/2026-12-12-hifi-codec-decoupling.md) | 拆出 Tier-1 `rv-codec` 与 `rv-dsp`、移除 `rodio`、内置可切换原位深解码器、`RF64/W64`、`DtsWavGuard`、内嵌 `CUESHEET` 展开与原位编辑撤销、64-bit `rubato` Sinc 重采样、TPDF/Shibata Dither、声卡切换、拔出暂停、True Gapless、Signal Path v1。 |
| **项目 2/3** | [2026-12-12-hifi-exclusive-dsd-sacd-encoders-design.md](../superpowers/specs/2026-12-12-hifi-exclusive-dsd-sacd-encoders-design.md) | [2026-12-12-hifi-exclusive-dsd-sacd-encoders.md](../superpowers/plans/2026-12-12-hifi-exclusive-dsd-sacd-encoders.md) | 三端纯安全 Rust 硬件独占驱动（CoreAudio Hog+Integer / WASAPI Exclusive / ALSA `hw:` Native DSD）、DoP v1.1 + 64-bit FIR DSD→PCM、`0 dBFS` 音量安全联锁与切频静音缓冲、`scarletbook` SACD `.iso` & `.dsf/.dff/WavPack-DSD` 引擎、蓝光 `mlp/truehd` 多声道、只读 MQA 直通识别、11 预设统一解码喂流母带转码器。 |
| **项目 3/3** | [2026-12-12-hifi-dsp-workstation-and-ai-forensics-design.md](../superpowers/specs/2026-12-12-hifi-dsp-workstation-and-ai-forensics-design.md) | [2026-12-13-hifi-dsp-workstation-and-ai-forensics.md](../superpowers/plans/2026-12-13-hifi-dsp-workstation-and-ai-forensics.md) | 24 段 8 类 RBJ PEQ + AutoEQ 导入、`realfft` 均匀分区快速 FFT 卷积器、`bs2b` Crossfeed、HDCD 20-bit & CD 去加重、BS.1770-4 `LUFS/4x dBTP` + `Official DR14`、三维假无损 & 24/32-bit `Bit-Monitor` 鉴伪与 SQLite `track_forensics` 缓存、转码 DSP 烘焙、`rv-plugin-dsp`、`rv-plugin-forensics` 及 18 工具 / 9 技能 AI 协同。 |

---

## 三、落地代码模块快速导航（Codebase Map）

- **Tier 0 共享契约（`crates/rv-core`）**：
  - [audio.rs](../../crates/rv-core/src/audio.rs) — 采样格式（含 `Dsd1`）、解码/编码偏好、独占与 DSD/多声道/SACD 策略、`VirtualSubtrackLocator`、`SignalPathSnapshot`。
  - [dsp.rs](../../crates/rv-core/src/dsp.rs) — 24 段 8 类 `PeqBandConfig`、`ConvolverConfig`、`CrossfeedPreset`、`HdcdMode`、`ActiveUpsampleMode`、`DspWorkspaceSettings`（`Slot A / Slot B / Bypass`）。
  - [forensics.rs](../../crates/rv-core/src/forensics.rs) — `ForensicsVerdict`、`ForensicsReasonCode`、`TrackForensicsReport`、`WorklistForensicsOverview`。
- **Tier 1 编解码引擎（`crates/rv-codec`）**：
  - [registry.rs](../../crates/rv-codec/src/registry.rs) — 内置可切换解码注册表与异常自动回退。
  - [symphonia_dec.rs](../../crates/rv-codec/src/symphonia_dec.rs)、[rf64_w64.rs](../../crates/rv-codec/src/rf64_w64.rs)、[dts_guard.rs](../../crates/rv-codec/src/dts_guard.rs)、[ffmpeg.rs](../../crates/rv-codec/src/ffmpeg.rs) — 原位深 PCM/有损解码与 DTS-in-WAV 防白噪守卫。
  - [sacd.rs](../../crates/rv-codec/src/sacd.rs)、[dsf.rs](../../crates/rv-codec/src/dsf.rs)、[dff.rs](../../crates/rv-codec/src/dff.rs)、[wavpack_dsd.rs](../../crates/rv-codec/src/wavpack_dsd.rs)、[mqa.rs](../../crates/rv-codec/src/mqa.rs)、[integrity.rs](../../crates/rv-codec/src/integrity.rs) — SACD/DSD 原盘解码、MQA 只读嗅探与 FLAC/WavPack 原始流 MD5 校验。
  - [encoder/mod.rs](../../crates/rv-codec/src/encoder/mod.rs) — 纯安全 Rust 内置编码器（`flacenc` + 8 KB `PADDING`、`WAV/RF64`、`AIFF/AIFC`、`Wave64`、`DSF`、`WavPackDsd`）。
- **Tier 1 64-bit 信号处理与鉴伪核（`crates/rv-dsp`）**：
  - [resampler.rs](../../crates/rv-dsp/src/resampler.rs)、[dither.rs](../../crates/rv-dsp/src/dither.rs)、[channel_mixer.rs](../../crates/rv-dsp/src/channel_mixer.rs)、[dop.rs](../../crates/rv-dsp/src/dop.rs)、[dsd_pcm.rs](../../crates/rv-dsp/src/dsd_pcm.rs) — 多相 Sinc 重采样、抖动、ITU 多声道矩阵、DoP v1.1 与 64-bit DSD→PCM FIR 抽取。
  - [peq.rs](../../crates/rv-dsp/src/peq.rs)、[autoeq.rs](../../crates/rv-dsp/src/autoeq.rs)、[convolver.rs](../../crates/rv-dsp/src/convolver.rs)、[crossfeed.rs](../../crates/rv-dsp/src/crossfeed.rs)、[hdcd_deemph.rs](../../crates/rv-dsp/src/hdcd_deemph.rs)、[offline_chain.rs](../../crates/rv-dsp/src/offline_chain.rs) — 全功能 64-bit DSP 工作站算子。
  - [loudness.rs](../../crates/rv-dsp/src/loudness.rs)、[forensics.rs](../../crates/rv-dsp/src/forensics.rs) — ITU-R BS.1770-4 / DR14 与三维真假无损 / `Bit-Monitor` 鉴伪累加器。
- **Tier 1 数据库缓存（`crates/rv-db`）**：
  - [scan_state.rs](../../crates/rv-db/src/scan_state.rs)（`sacd:*` / `dff:*` 虚拟子曲目增量状态与路径重拼写）、[forensics_repo.rs](../../crates/rv-db/src/forensics_repo.rs)（`track_forensics` 持久化缓存表）。
- **Tier 2 回放驱动、媒体转码与 AI 技能（`crates/rv-audio`、`crates/rv-media`、`crates/rv-ai`、`assets/skills`）**：
  - [drivers/mod.rs](../../crates/rv-audio/src/player/drivers/mod.rs)（`cpal_shared`、`coreaudio_exclusive`、`wasapi_exclusive`、`alsa_direct`）、[dsp_chain.rs](../../crates/rv-audio/src/player/dsp_chain.rs)、[render.rs](../../crates/rv-audio/src/player/render.rs)、[tap.rs](../../crates/rv-audio/src/tap.rs)。
  - [flac_cuesheet.rs](../../crates/rv-media/src/flac_cuesheet.rs)、[transcoder/pipeline.rs](../../crates/rv-media/src/transcoder/pipeline.rs)、[forensics_runner.rs](../../crates/rv-media/src/forensics_runner.rs)。
  - [library_tools.rs](../../crates/rv-ai/src/library_tools.rs)、[audio-forensics/SKILL.md](../../assets/skills/audio-forensics/SKILL.md)、[headphone-eq-tuning/SKILL.md](../../assets/skills/headphone-eq-tuning/SKILL.md)。
- **Tier 6 & Tier 7 工作台插件与设置界面（`crates/plugins/*`、`crates/rv-ui`）**：
  - [crates/plugins/dsp/src/lib.rs](../../crates/plugins/dsp/src/lib.rs)（`DSP 调音台`）、[crates/plugins/forensics/src/lib.rs](../../crates/plugins/forensics/src/lib.rs)（`音频鉴伪与母带体检`）、[crates/plugins/player/src/signal_path.rs](../../crates/plugins/player/src/signal_path.rs)（`Signal Path v3`）、[crates/plugins/transcode/src/mastering_section.rs](../../crates/plugins/transcode/src/mastering_section.rs)、[crates/rv-ui/src/settings/playback/mod.rs](../../crates/rv-ui/src/settings/playback/mod.rs)。
