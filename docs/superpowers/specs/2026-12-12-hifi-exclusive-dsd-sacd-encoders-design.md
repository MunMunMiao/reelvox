# Hi-Fi 音频架构重构（项目 2/3）：桌面三端硬件独占直通、DoP/Native DSD、纯 Rust SACD 原盘引擎与可切换母带编码器

- **日期**：2026-12-12
- **状态**：已批准（Approved 2026-12-12）
- **前置基线**：建立在已落地并通过全量门禁的项目 1/3（[2026-12-12-hifi-codec-decoupling-design.md](2026-12-12-hifi-codec-decoupling-design.md)）之上——`crates/rv-codec`（Tier 1）、`crates/rv-dsp`（Tier 1）、`crates/rv-audio`（端到端 `f64` 信号链、设备切换、断连保护、True Gapless、实时 Signal Path）及内嵌 `CUESHEET` 已就位。
- **范围**：
  1. **`crates/rv-core`（Tier 0）**：新增双轨采样格式（`AudioSampleFormat::Dsd1`）、输出访问模式（`OutputAccessMode`）、DSD 传输策略（`DsdTransportMode`）、多声道路由策略（`MultichannelOutputPolicy`）、SACD 音区导入偏好（`SacdAreaPreference`）、虚拟子曲目定位器（`VirtualSubtrackLocator`）、内置可切换编码器偏好（`EncoderPreferences`）、母带转码参数（`TranscodeMasteringOptions`）、新增归档转码预设（`WavPack`、`Dsf`、`Aiff`、`W64`）及升级版 `SignalPathSnapshot`（含 Bit-Perfect 锁定原因、MQA 状态、独占/DoP/Native DSD 传输徽章）。
  2. **`crates/rv-codec`（Tier 1）**：双轨采样缓冲（`SampleBuffer::Dsd` MSB-first 字节交错 1-bit 流）、纯安全 Rust **SACD `.iso`（Scarlet Book + 纯 Rust DST 无损解压）**、纯安全 Rust **`.dsf` / `.dff`（含 DST 与多轨 `MARK` 章节分轨）** 与 **WavPack v5 1-bit DSD（`.wv` `WV_DSD_FLAG` 三种模式）** 解码器、只读 **MQA / MQA Studio** 同步字与标签识别器、以及内置纯安全 Rust 编码器模块（`flacenc` 带 8 KB `PADDING`、`WAV/RF64 auto`、`AIFF`、`Sony Wave64`、`Sony DSF`、`WavPack v5 1-bit DSD`）。
  3. **`crates/rv-dsp`（Tier 1）**：零堆分配 **DoP v1.1 封装器（`DopPacker`）**（含 `0x05/0xFA` 帧标记与 `0x056969/0xFA6969` 零直流 DSD 静音填充）、64-bit 多级查表 + 半带 FIR **DSD→PCM 抽取滤波器（`DsdFirDecimator`）**（含可配置 `+6 dB` SACD 基准电平对齐）、以及支持直通/ITU-R BS.775 下混切换的多声道策略增强。
  4. **`crates/rv-audio`（Tier 2）**：抽象 `AudioOutputDriver` 并实现桌面三端**纯安全 Rust 硬件独占驱动**（macOS `CoreAudioExclusiveDriver` Hog + Integer + 自动切硬件采样率；Windows `WasapiExclusiveDriver` Event/Push 自适应回退；Linux `AlsaDirectDriver` `hw:` 原生 USB Raw DSD `DSD_U32_BE/LE` + DoP + 整数 PCM）、DAC 切频锁相静音缓冲（`0–500 ms`，默认 `150 ms`）、源码直通 `0 dBFS` 音量安全联锁，以及 `spectrogram.rs` 原生支持 SACD/DSF/DFF 频谱分析。
  5. **`crates/rv-db`（Tier 1）与 `crates/rv-media`（Tier 2）**：扩展 `sacd:*` 与 `dff:*` 虚拟子曲目键及路径重拼写（无需破坏现有 SQLite 表结构），支持 SACD `.iso` 按音区偏好扫描入库与光盘镜像只读保护（`writable = false`），开启 FFmpeg LGPL 2.1+ 蓝光/DVD-A 无损多声道（`mlp,truehd`）与可切换编码组件（`wavpack`、macOS `aac_at`、Windows `aac_mf`、`aiff`、`w64`），并将 `transcoder.rs` 升级为 **`rv-codec` 解码喂流 + `rv-dsp` 母带重采样/抖动 + 可切换编码注册表** 的统一母带转码管线。
  6. **应用与 UI 层（`rv-app`、`rv-ui`、`rv-plugin-player`、`rv-plugin-transcode`、`rv-i18n`）**：设置页新增独占/DSD/切频静音/多声道/SACD 音区/默认编码引擎控件；播放器新增 Bit-Perfect 音量锁提示与原盘/MQA/DSD Signal Path 展示；转码窗口新增 `WavPack / DSF / AIFF / Wave64` 预设与默认折叠的「母带采样率与位深选项」面板；10 语种目录全量对齐。
- **后续项目（独立设计）**：
  - **项目 3/3**：满配 64-bit 8 级发烧 DSP 工作站（全类型搁架/高切/陷波 PEQ + AutoEQ 导入、FIR 分区快速卷积器 Convolver、耳机 Crossfeed `bs2b`、HDCD 20-bit 扩展与 CD 去加重、后台 EBU R128/DR 扫描）与 AI 音频鉴伪体检（假无损 / 伪 Hi-Res / 假 24-bit 补零）及智能调音副驾。

---

## 1. 为什么做（Intent & Why）

项目 1/3 完成了 `rv-codec`、`rv-dsp` 与 `rv-audio` 的三层解耦和 64-bit `f64` 内部信号链，但距离「在桌面三端开箱即用彻底取代 foobar2000」仍差四个原盘级核心能力：

1. **所有输出仍经过操作系统共享混音器（Shared Mixer）**：
   - macOS CoreAudio 共享混音器、Windows WASAPI Shared（KMixer）和 Linux PipeWire/PulseAudio 默认都会把音频强制重采样到系统固定采样率（如 `48 kHz`）并与系统通知音混音，外置 Hi-Fi USB DAC 无法随曲目自动在 `44.1 / 88.2 / 96 / 176.4 / 192 / 352.8 / 384 / 705.6 kHz` 间切换真实物理时钟，也无法实现真正的整数源码直通（Bit-Perfect）或 DoP / Native DSD 硬件直出。
2. **缺少纯内置 SACD `.iso` 原盘与原生 1-bit DSD 信号通路**：
   - 发烧友收藏大量未拆轨的 **SACD `.iso`（Scarlet Book 光盘镜像，常含 DST 无损压缩以及 2.0 立体声 / 5.1 多声道双音区）** 与多轨 **`.dff`（DSDIFF）** 母带。FFmpeg 9 既没有 SACD `.iso` 解复用器，也没有 `.dff` 解复用器；即便对单曲 `.dsf`，通过 FFmpeg Sidecar 转成 PCM 也会丢失 1-bit DSD 比特流，导致无法做 DoP / Native DSD 直通，也无法无损提取为 `.dsf` 或 `WavPack DSD`。
3. **缺少蓝光 / DVD-Audio 多声道无损直通策略与 MQA 源码识别**：
   - `FFmpeg Sidecar` 尚未启用纯 LGPL 2.1+ 的 `mlp`（DVD-Audio Meridian Lossless Packing）与 `truehd`（Blu-ray Dolby TrueHD）组件；多声道曲目缺少「接立体声 DAC 时自动 ITU 下混、接 5.1/7.1 HDMI 功放时源码多声道直出」的显式策略。
   - MQA / MQA Studio 封装在 24-bit FLAC/WAV 内时，若未经识别就经过软件音量或 Dither，会悄悄破坏低位 MQA 签名导致外置 MQA 硬解 DAC 无法点亮展开。
4. **转码器架构与解码引擎脱节，且编码器不可切换**：
   - 现有 `crates/rv-media/src/transcoder.rs` 直接把磁盘文件路径交给 `ffmpeg -i <path>`，不仅无法将 **SACD `.iso` 子音轨** 或 **`.dff` 章节** 直接转码导出，无法复用 `rv-dsp` 的 64-bit `rubato` 多相 Sinc 重采样与 TPDF/Shibata 抖动，也不支持切换更高质量的平台原生/纯 Rust 编码器（如 Apple `AudioToolbox aac_at`、纯 Rust `flacenc` 带预留 `PADDING`、归档级 `WavPack` / `DSF` / `AIFF` / `Wave64`）。

项目 2/3 在不打破任何仓库隔离红线与 `#![forbid(unsafe_code)]` 铁律的前提下，一次性打通**「原盘直读 → 1-bit DSD / 多声道 / MQA 双轨信号链 → 三端硬件独占与 DoP/Native DSD 驱动 → 解码喂流可切换母带编码器」**的完整闭环。

---

## 2. 目标、非目标与反目标（Goals, Non-Goals & Anti-Goals）

### Goals
1. **桌面三端纯安全 Rust 硬件独占输出驱动（`AudioOutputDriver`）**：
   - 支持用户在设置页将输出访问模式切换为：`Shared 共享混音（默认）`、`Exclusive 硬件独占（自动跟切采样率）`、`ExclusiveBitPerfect 独占纯源码锁定`。
   - **macOS**：基于 `coreaudio-rs 0.14.2` 安全接口实现 `CoreAudioExclusiveDriver`，开启 `Hog Mode` 独占声卡、随曲目自动切换 `NominalSampleRate` 与最佳物理整型流格式（Integer Mode），退出/停止/异常 Drop 时 100% 释放 Hog 锁并恢复原采样率。
   - **Windows**：引入 MIT 纯安全封装 `wasapi 0.28` 实现 `WasapiExclusiveDriver`（优先 `EventsExclusive` 低抖动事件驱动，对老旧 USB 声卡自动回退 `PollingExclusive`），绕过 Windows KMixer 实现原采样率整数 PCM 与 DoP 直通（最高 DSD256 / PCM 768 kHz）。
   - **Linux**：基于 `alsa 0.11` 安全 `HwParams` 实现 `AlsaDirectDriver` 直连 `hw:CARD,DEV` 物理设备，支持 **Linux 内核原生 USB Raw DSD（`DSD_U32_BE/LE`、`DSD_U16_BE/LE`，最高 DSD512）**、DoP v1.1 与整数 PCM；共享模式下兼容 PipeWire 动态采样率。
   - 提供可调 **`dac_rate_switch_delay_ms`（`0–500 ms`，默认 `150 ms`）** DAC 锁相静音缓冲，在硬件物理时钟切换瞬间发送无损静音（PCM 零或 DoP `0x056969/0xFA6969`），消除 USB 界面与继电器切频爆音；同规格相邻曲目在独占模式下继续保持 **0 ms 采样级 True Gapless**，不重复切时钟。
2. **原生 1-bit DSD 双轨通路：Native DSD / DoP v1.1 直通 + 64-bit FIR PCM 回退**：
   - `rv-codec` 解码 DSD 源时保留未损毁的 1-bit MSB-first 字节流（`SampleBuffer::Dsd`）。
   - 当处于独占模式且声卡支持时，自动优先走 **Linux Native DSD** 或三端通用 **DoP v1.1（`0x05/0xFA` 24-bit 封装）** 硬件直出；当处于共享模式或声卡不支持 DSD（如内置扬声器、AirPods、普通办公声卡）时，自动无缝回退至 `rv-dsp::DsdFirDecimator`（64-bit 查表 + 多级线性相位半带 FIR 低通抽取为 `88.2 / 176.4 kHz` `f64` PCM，滤除 `> 30 kHz` 调制噪声并补偿 `+6 dB` SACD 基准电平）。
   - **源码直通音量安全联锁**：当实际处于 `Native DSD`、`DoP` 或 `MQA 源码直通`（以及用户开启 `ExclusiveBitPerfect`）时，自动强制锁定 `0 dBFS (100%)` 输出并物理旁路全部软件音量、EQ、重采样与 Dither，UI 明确展示 `Bit-Perfect 锁定` 徽章与锁定原因。
3. **纯安全 Rust SACD `.iso` 与 `.dsf` / `.dff` 原盘引擎**：
   - 集成纯安全 Rust `scarletbook 1.3.2`（MIT/Apache-2.0，零 C FFI，内置多线程纯 Rust DST 无损解压），直接扫描并回放未拆轨的 SACD `.iso` 光盘镜像，提取专辑/曲目/艺人/ISRC/年份等 Scarlet Book TOC 文本。
   - **SACD 双音区策略**：提供 `SacdAreaPreference` 设置（默认 **`PreferStereo 优先 2.0 立体声`**，光盘无立体声区时自动回退多声道；可切换 `PreferMultichannel 优先多声道` 或 `ImportBoth 同时导入双区`，双区并存时多声道专辑名与分组键自动附加 `[5.1]` 避免曲目交错重复）。
   - 纯安全 Rust 原生解析 `.dsf`（含 LSB→MSB 规范化与末尾填充裁剪）与 `.dff`（含 `DST ` 帧解压及 `DIIN/MARK` 多曲章节分轨）。
   - **光盘镜像只读保护**：SACD `.iso` 与多轨合并型 `.dff` 入库标记为 `writable = false`，防止对不可原地扩容的光盘扇区镜像误写标签；单曲 `.dsf` 正常支持 TagLib ID3v2 原地标签与封面读写。
   - 离线频谱图（`rv-audio::spectrogram`）复用 `DsdFirDecimator`，使 SACD `.iso`、`.dsf`、`.dff` 曲目可直接渲染高分辨率频谱图。
4. **蓝光 / DVD-Audio 无损多声道与 MQA 源码识别**：
   - 在 LGPL 2.1+ FFmpeg Sidecar 白名单中开启 `mlp` 与 `truehd` 解复用器/解码器/解析器（连同已有的 `dca` / `eac3` / `matroska`），支持 `.mlp`、`.thd`、`.truehd`、`.dts`、`.dtshd`、`.mka`、`.w64`、`.rf64`、`.caf` 扫描入库与回放。
   - 提供 `MultichannelOutputPolicy`（默认 `AutoDownmixToDevice`：接 2 声道设备自动执行 ITU-R BS.775 下混，接 ≥6 声道设备在独占/多声道模式下源码声道直出；另可选 `AlwaysStereoDownmix` / `MultichannelPassthrough`）。
   - 内置纯 Rust 只读 **MQA / MQA Studio 识别器**（容器标签 + 24-bit LSB 36-bit 同步字嗅探），独占模式下默认自动触发 Bit-Perfect 锁定以保留硬解 DAC 展开能力，并在 `Signal Path` 中亮起 `MQA` / `MQA Studio` 原始母带采样率标识。
5. **内置可切换编码器注册表与统一母带转码管线**：
   - 将 `rv-media::transcoder` 升级为**由 `rv-codec` 统一解码喂流 + 可选 `rv-dsp` 母带重采样/抖动 + 可切换编码后端**的双通道架构：包括 **SACD `.iso` 子曲目**、`.dff` 章节、内嵌/外挂 CUE 分轨、>4GB RF64/W64 在内的任意曲库曲目均可直接批量转码，并完整继承源标签（或 Scarlet Book 元数据）与封面。
   - 新增 4 个归档/母带转码预设：**`WavPack (.wv)`**、**`DSF (.dsf)`**、**`AIFF (.aiff)`**、**`Wave64 (.w64)`**（连同原有 `FLAC / ALAC / WAV / AAC 256 / MP3 320 / MP3 V0 / Opus 160` 共 11 个预设）。
   - 支持在 **设置 → 播放与编解码** 切换内置默认编码引擎：
     - **FLAC**：`PureRustFlacenc`（默认，纯 Rust `flacenc` + 预留 8 KB `PADDING` 块 + MD5 校验；遇 >24-bit 源自动无缝回退 FFmpeg） vs `Ffmpeg`。
     - **AAC**：macOS 默认 `AppleAudioToolbox`（`aac_at` 系统母带级编码，运行时探测不可用则自动回退 FFmpeg 原生 `aac`）、Windows 默认 `WindowsMediaFoundation`（`aac_mf`，不可用自动回退 `aac`）、Linux/通用可选 `FfmpegNative`。
     - **未压缩 PCM（WAV/RF64、AIFF、Wave64）**：`PureRustPcm`（默认，纯安全 Rust 原生写入器，WAV 超 4 GiB 自动原地升级 `RF64 + ds64`） vs `Ffmpeg`。
     - **WavPack（`.wv`）**：1-bit DSD 源默认走纯安全 Rust **`WavPackDsdEncoder`**（WavPack v5 `WV_DSD_FLAG` 原生 1-bit DSD 无损块压缩 + MD5 校验，体积缩小约 45%–55% 且无需转 PCM）；PCM/浮点源走 `FFmpeg wavpack` 无损编码。
   - **转码窗口折叠母带选项**：在 `rv-plugin-transcode` 新增默认折叠的 `Disclosure`「母带采样率与位深选项」（目标采样率：`保持源规格 / 44.1k / 48k / 88.2k / 96k / 176.4k / 192k`；目标位深：`保持源规格 / 16-bit / 24-bit / 32-bit Float`；量化抖动：`跟随全局 / TPDF / Shibata / Off`）。

### Non-Goals（明确不做）
- **Windows Steinberg ASIO 原生驱动**：Steinberg ASIO SDK 采用 GPLv3 / 商业专有双许可，静态集成违反本仓 MIT 许可证与 `deny.toml`，Windows 独占与 DoP 统一由 MIT 纯净的 **WASAPI Exclusive** 承载。
- **MQA 软件第一层（Core 88.2/96kHz）商业专利软展开**：仅做只读比特流/标签识别与源码直通保护（供外置 MQA 硬解 DAC 全展开），不在软件内复现闭源 MQA 折叠滤波器。
- **PCM → 1-bit DSD Sigma-Delta 升频调制编码**：`DSF (.dsf)` 预设专用于 1-bit DSD 源（SACD `.iso` / `.dff` / `.dsf` / WavPack-DSD）的无损拆轨与重封装；不把普通 MP3/FLAC PCM 伪造升频成 `.dsf`。
- **全类型 PEQ / FIR 卷积器 / Crossfeed / HDCD 20-bit 软解 / AI 假无损鉴伪**：属于**项目 3/3**。
- **任何第三方运行时动态插件加载（`.dll/.dylib/.so`）或移动端适配**。

### Anti-Goals（即使能跑也算失败）
- 在 `crates/rv-taglib` 之外引入任何 `unsafe` 代码块、新建 C/C++ FFI crate，或引入任何 GPL / LGPL 静态链接 Rust 依赖（违反 `AGENTS.md §2` 与 `deny.toml`）。
- 在 DoP / Native DSD / MQA 直通激活期间允许软件音量缩放、EQ 或 Dither 篡改哪怕 1 个比特（会把 DoP `0x05/0xFA` 标记破坏成高分贝白噪）。
- DoP 暂停或切频锁相期间输出全零 `0x000000` PCM（会导致 DAC 掉出 DoP 锁定产生继电器咔哒声，必须输出 `0x056969 / 0xFA6969` DoP 静音帧）。
- macOS 开启 `Hog Mode` 后在播放停止、切换回共享模式或对象销毁（`Drop`）时忘记释放 Hog 锁，导致用户系统其他软件永久没声音。
- 目录扫描遇到非 SACD 的普通数据/视频 `.iso` 文件时报错刷屏或误入库（非 `SACDMTOC` 魔数的 `.iso` 在目录扫描中必须静默跳过，仅在用户手动单文件导入该 `.iso` 时返回明确的不支持提示）。
- `RtOutput` 实时回调在 PCM、DoP 或 Native DSD 任一渲染路径中出现堆内存分配、锁阻塞或系统调用（`assert_no_alloc` 必须 100% 零分配通过）。
- 在 `AnchoredPopover`（如 `Signal Path` 浮层）内部嵌套 `compact_select` / `MonoSelect` / `DropdownMenu`（违反 `ui-component-primitives` 零套娃弹窗铁律），或任何 UI `.rs` 文件非测试代码超过 `1200` 行。

---

## 3. 仓库约束（Constraints）

1. **Crate Tier DAG 与零 `unsafe` 铁律（`AGENTS.md §2`, `xtask/src/rules/{dag,unsafe_attr}.rs`）**：
   - `rv-codec`（Tier 1）与 `rv-dsp`（Tier 1）继续仅依赖 Tier 0（`rv-core`）及纯安全第三方算法库，互不依赖，也不依赖 `rv-db` 或 `rv-taglib`。
   - 新增平台驱动依赖严格按目标操作系统条件编译隔离在 `crates/rv-audio/Cargo.toml`：
     - `[target.'cfg(target_os = "macos")'.dependencies]`：`coreaudio-rs = "0.14.2"`（已在 `Cargo.lock` 中）。
     - `[target.'cfg(target_os = "windows")'.dependencies]`：`wasapi = "0.28.0"`（MIT，纯安全公共 API）。
     - `[target.'cfg(target_os = "linux")'.dependencies]`：`alsa = "0.11"`（MIT/Apache-2.0，复用 `Cargo.lock` 现有 `0.11.0` 版本避免重复树）。
   - 新增编解码纯安全依赖隔离在 `crates/rv-codec/Cargo.toml`：
     - `scarletbook = { version = "1.3.2", default-features = false }`（MIT OR Apache-2.0，纯安全 Rust SACD `.iso` + DST 解码）。
     - `flacenc = { version = "0.5.1", default-features = false }`（Apache-2.0，关闭默认 features 以避免拉入 `mimalloc`/`nalgebra`/`nom`/`rand`）。
   - `deny.toml` 的 `[bans.build] allow-build-scripts` 同步登记新引入含 `build.rs` 的纯构建探针包（如 `"built"` / `"flacenc"` / `"num-integer"`，以 `cargo deny check` 实测为准），确保 `cargo machete` 与 `cargo deny check licenses bans advisories sources` 100% 零告警。
2. **FFmpeg Sidecar LGPL 2.1+ 跨平台与平台专属组件边界（`scripts/build-ffmpeg/`）**：
   - `scripts/build-ffmpeg/components.env` 被 `verify.sh` 在三端统一校验，**只能放三端通用的纯 LGPL 2.1+ 内置组件**：
     - `FFMPEG_DEMUXERS` 追加：`mlp,truehd`
     - `FFMPEG_DECODERS` 追加：`mlp,truehd`
     - `FFMPEG_PARSERS` 追加：`mlp`
     - `FFMPEG_ENCODERS` 追加：`wavpack,pcm_s16be,pcm_s24be,pcm_s32be,pcm_f32be,pcm_f64be`
     - `FFMPEG_MUXERS` 追加：`aiff,w64,wv`
   - 平台原生硬件/系统音频框架编码器在各自构建脚本追加，并在 `verify.sh` 按 `$PLATFORM` 分支校验：
     - `build-macos.sh`：`CONFIGURE_ARGS` 追加 `--enable-audiotoolbox` 并在 `--enable-encoder` 中附加 `,aac_at`（链接 `/System/Library/Frameworks/AudioToolbox.framework`，符合 `verify.sh` 系统库白名单）。
     - `build-windows.sh`：`CONFIGURE_ARGS` 追加 `--enable-mediafoundation` 并在 `--enable-encoder` 中附加 `,aac_mf`（若 PE 导入表增加 Windows 系统 `mfplat.dll` / `oleaut32.dll`，同步加入 `verify.sh` `check_pe_binary` 系统 DLL 白名单）。
   - **运行时能力探测兜底**：开发机或用户环境中的本地 `resources/binaries/ffmpeg-*` 可能是旧版构建；`rv-media` 在调用 `aac_at`、`aac_mf`、`wavpack`、`aiff`、`w64`、`mlp`、`truehd` 前必须通过缓存的进程级编码器/解复用器能力表（`ffmpeg -encoders` / `-muxers`）探测，若当前二进制未编译该组件，自动平滑回退到内置纯 Rust 写入器或通用 `aac` 编码器，绝不直接崩溃失败。
3. **零 SQLite 表结构破坏迁移**：
   - 复用 `tracks` 表既有的 `track_key`、`path`、`writable`、`container`、`codec`、`tags` 列承载 `sacd:*` 与 `dff:*` 虚拟子曲目，老数据库升级零 DDL 重建成本；同步扩展 `crates/rv-db/src/scan_state.rs` 的增量扫描状态查询与 `respell_stored_paths` 路径重拼写以覆盖 `sacd:` 和 `dff:` 前缀。
4. **虚拟时钟确定性测试（Decision #13）**：
   - 所有独占模式切换、采样率跟切静音延迟、DoP 锁定/解锁、设备占用回退（`DeviceBusy`）状态机必须支持在 `SimulatedOutput` + `ManualClock` 下无真实物理声卡确定性单测通过。

---

## 4. 方案比较（Approaches）

| 维度 | 候选方案 | 取舍权衡 | 结论 |
| :--- | :--- | :--- | :--- |
| **三端独占驱动、DSD 管线与母带转码整体架构** | **方案 A：双轨采样流（`Pcm` + `Dsd`）+ 三端纯安全 Rust 独占驱动（`coreaudio-rs` / `wasapi` / `alsa`）+ `rv-codec` 解码喂流统一母带转码** | 100% 遵守全仓除 `rv-taglib` 外零 `unsafe` 与 MIT 依赖树；回放（Native DSD / DoP / PCM 回退）、频谱图、转码三处直接复用同一套纯 Rust SACD/DSF/DFF 与 64-bit FIR 引擎；SACD `.iso` 单曲无需拆盘即可一键批量转码为 `.wv` / `.dsf` / `.flac` | **用户已确认选定** |
| | 方案 B：仅保留单一 `cpal` 后端 + 解码端提前将 DoP 伪装成 PCM 塞入 `f64` 环缓冲 | 改动最小，但 `cpal` 在 Windows 硬编码 `AUDCLNT_SHAREMODE_SHARED` 导致 Windows 完全无法实现独占或 DoP 直通，Linux 无法走原生 `DSD_U32_BE`，且伪装流极易误触音量/抖动产生白噪 | 放弃 |
| | 方案 C：新建 C/C++ FFI 桥接 crate 接入 Steinberg ASIO SDK / `libsacd` / `libFLAC` | Steinberg ASIO SDK（GPLv3/专有）与 `libsacd`（GPL）违反本仓 MIT 协议与 `deny.toml`，且打破唯一 FFI 安全边界 | 放弃 |

---

## 5. 用户已拍板的决策与设计裁量

### 5.1 用户明确确认的事项
1. **总体架构采用方案 A**：双轨采样流 + 三端纯安全 Rust 独占驱动 + `rv-codec` 解码喂流统一母带转码。
2. **SACD `.iso` 双音区导入策略**：设置页提供 `SacdAreaPreference`，默认 **`PreferStereo`（优先导入 2.0 立体声区，光盘无立体声区时自动回退多声道）**；用户可切换为 `PreferMultichannel`（优先多声道）或 `ImportBoth`（同时导入双区并在多声道专辑标识上附加 `[5.1]`）。
3. **光盘镜像只读保护**：SACD `.iso` 与多轨合并型 `.dff` 镜像标记为 `writable = false`（只读查看元数据，禁用原地改标签）；独立单曲 `.dsf` 与转码导出的单曲文件正常支持读写标签。
4. **源码直通防爆音与音量安全联锁**：处于 `DoP / Native DSD / MQA` 源码直通时自动锁定 `0 dBFS (100%)` 并旁路全部 PCM DSP；独占 PCM 默认允许 `64-bit 软件音量 + Dither`，并支持开关锁死 `Bit-Perfect 纯源码 PCM`；硬件切换采样率时默认插入 `150 ms`（`0–500 ms` 可调）DAC 锁相静音缓冲。
5. **三端独占协议边界**：macOS 采用 `CoreAudio Hog + Integer + DoP`；Windows 采用 MIT 纯净的 `WASAPI Exclusive + DoP`（不引 GPLv3 ASIO SDK）；Linux 采用 `ALSA hw: Native DSD + DoP + PipeWire 动态时钟`。
6. **编码器切换与转码母带交互**：全局默认编码引擎偏好放在 **设置 → 播放与编解码**；**转码窗口**新增归档预设（`WavPack`、`DSF`、`AIFF`、`Wave64`）以及默认折叠的「母带采样率与位深选项」面板（默认 `保持源规格 / 自动适配`）。

### 5.2 设计裁量（Builder's Calls，显式标注 `[设计裁量]`）
1. **[设计裁量] DSD 时间轴与帧单位统一规范**：
   - 对 `AudioSampleFormat::Dsd1`，`AudioStreamSpec.sample_rate` 统一记录真实 1-bit 脉冲时钟频率（例如 DSD64 为 `2_822_400`，DSD128 为 `5_644_800`），`bits_per_sample` 为 `Some(1)`。
   - `SampleBuffer::Dsd(Vec<u8>)` 内部统一规范化为 **MSB-first、按字节声道交错（byte-interleaved）** 格式：每个字节声道帧（byte-frame）包含 `channels` 个字节，代表每声道连续 8 个 1-bit DSD 采样（即 `sample_rate / 8` 字节帧/秒，DSD64 为 `352_800` 字节帧/秒）。
   - `SampleBuffer::frames(channels)`、`AudioDecoder::total_frames()` 与 `seek_to_frame(target_frame)` 统一以 **1-bit 采样帧** 为单位（内部自动向下对齐到 `8` 的整数倍字节边界），从而保证全仓 `duration_ms = total_frames * 1000 / sample_rate` 与 `ms_to_frame` 公式对 PCM 与 DSD **100% 物理量纲一致**，零除 8 漏乘 bug。
2. **[设计裁量] 新增 `DSF (.dsf)` 独立归档预设并搭配纯 Rust `WavPackDsdEncoder`**：
   - FFmpeg 原生 `wavpackenc.c` 仅支持整数/浮点 PCM 编码，不支持 `AV_SAMPLE_FMT_DSD`。为兑现「SACD `.iso` 转 `WavPack` 默认保持 1-bit DSD 原生无损压缩」，我们在 `rv-codec::encoder::wavpack_dsd` 内置纯安全 Rust 的 **WavPack v5 1-bit DSD 编码器**（基于 WavPack 5 BSD-3 公开块规范，写入 `WV_DSD_FLAG = 0x80000000`、`ID_DSD_DATA` 快速概率表无损压缩子块、`ID_SAMPLE_RATE` 与 `ID_MD5_CHECKSUM`，可被 FFmpeg `wavpack` 解码器及官方 `wvunpack` 逐比特无损还原），同时额外提供纯 Rust **`DSF (.dsf)`** 预设方便需要 Sony DSF + ID3v2 格式的硬件数播用户。
3. **[设计裁量] 独占设备被其他程序占用或不支持目标采样率时的降级策略**：
   - 若用户开启 `Exclusive` / `ExclusiveBitPerfect`，但目标声卡已被其他进程 Hog 独占（返回 `DeviceOpenError::DeviceBusy`），或声卡硬件时钟不支持源曲目的极端采样率（例如 `352.8 kHz` / `DSD256`）：
     - 若仅是目标采样率超出声卡硬件上限（如声卡最高支持 `192 kHz` 整数 PCM，而曲目是 `352.8 kHz` 或 `DSD128` 且不支持 DoP），**保持独占硬件锁不退回共享混音器**，自动协商声卡支持的最高整数倍频（如 `176.4 kHz` 或 `192 kHz`）并通过 `rv-dsp`（`DsdFirDecimator` / `MasteringResampler`）做 64-bit 高精度降采样输出，同时在 `Signal Path` 中诚实显示重采样节点（`bit_perfect_integer = false`）。
     - 若声卡本身被其他软件独占锁死无法打开独占流，则自动回退到该声卡的 `Shared` 共享流以保证音乐不断播，同时在 `Signal Path` 标记 `fallback_engaged = true` 与降级原因。
4. **[设计裁量] 目录扫描对 `.iso` 扩展名的非 SACD 过滤**：
   - `crates/rv-media/src/walk.rs` 将 `"iso"` 纳入候选扩展名，但 `scanner.rs` 在解析 `.iso` 前先执行 `O(1)` 头部/扇区魔数探测（检查扇区 `510` 偏移处的 `"SACDMTOC"` 8 字节签名，兼容 `2048` 字节标准扇区与 `2064` 字节裸扇区）。
   - **根目录批量扫描（`scan_roots`）** 遇到非 `SACDMTOC` 的普通 `.iso`（如专辑附赠 DVD-Video / 数据光盘镜像）时**静默忽略**，不写入错误表也不记入失败计数；**显式单文件导入（`import_files`）** 传入非 SACD `.iso` 时返回明确的 `FileFailureCode::UnsupportedFormat`。
5. **[设计裁量] SACD 音区偏好变更后的增量重扫衔接**：
   - 在 `scanner.rs` 对已入库的 `.iso` 做增量比对时，除了核对 `(size, mtime)`，还比对当前生效的 `SacdAreaPreference` 与库内已存在的 `sacd:{path}#stereo:*` / `sacd:{path}#multi:*` 键集合是否吻合：一旦用户在设置页切换了 SACD 音区偏好并点击「扫描曲库」，无需勾选强制全量重扫即可自动补齐新音区并清理被取消音区的旧虚拟曲目行。
6. **[设计裁量] WavPack-DSD（`.wv` 含 `WV_DSD_FLAG`）双向一等 1-bit DSD 支持**：
   - 为确保 Reelvox 归档导出的（以及第三方 `wavpack` 工具生成的）WavPack-DSD `.wv` 文件在回放时能原汁原味走 **Native DSD / DoP / 64-bit `DsdFirDecimator`**，且支持 Fast-Path A 零损耗重封装为 `.dsf`，`rv-codec` 同步内置纯安全 Rust **`WavPackDsdDecoder`**（完整支持 WavPack v5 `ID_DSD_DATA` 三种子模式：`0x00` 裸 DSD、`0x01` 快速马尔可夫概率表、`0x03` 高压缩去相关历史表）；打开 `.wv` 时先嗅探首个 `wvpk` 块头 `WV_DSD_FLAG (0x8000_0000)`，命中且首选纯 Rust DSD 引擎时直接输出 1-bit `SampleBuffer::Dsd`，普通 PCM/浮点 `.wv` 则继续路由至 `FfmpegSidecarDecoder`。
   - 同步在 `crates/rv-taglib/native/rv_taglib.cpp` 检查 `TagLib::WavPack::Properties::isDsd()`：命中时将 TagLib 返回的字节采样率（如 `352,800 Hz`）乘以 `8` 还原为真实 1-bit 脉冲采样率（`2,822,400 Hz`）、`bits_per_sample = 1`、`codec = "dsd"`，保证曲库规格列准确显示 DSD64/128/256。
7. **[设计裁量] 同目录封面探测严格限定于无内嵌封面能力的原盘/母带容器（`SACD .iso` 与 `.dff`）**：
   - 现有曲库的 `LibraryView::NoCover`、`MissingCounts.cover` 与扫描基准测试明确要求常规可打标单曲（`.mp3 / .flac / .m4a / .dsf / .wv` 等）在缺少内嵌图片时保持 `has_cover = false`。因此，同目录外部封面文件探测（大小写不敏感匹配父目录下的 `{cover,folder,front,album}.{jpg,jpeg,png,webp}`）**严格仅对物理上不支持内嵌封面的 `sacd-iso` 与无内嵌图的 `dsdiff` 容器生效**，在 `rv-media::scanner`（计算 `has_cover` 与 `cover_hash`）、`rv-media::transcoder`（将外部封面自动嵌入转码导出的 `.dsf/.wv/.flac/.m4a/.mp3`）与 `rv-app` / `rv-audio::CoverCache`（UI 封面展示）三处共享同一解析辅助函数，零影响既有常规格式的 `NoCover` 语义。
8. **[设计裁量] `sacd-area-preference` 归入既有「设置 → 常规（`Settings → General`）」曲库目录分区**：
   - 现有设置弹窗采用固定的 4 页签结构（`General / Appearance / Playback / About`），所有 `AppSettings.library` 曲库管理项（`Managed Library Roots`、`Visible Columns`、`Auto-size Columns`）均位于 `crates/rv-ui/src/settings/general.rs`。因此将 **SACD 光盘镜像音区偏好** 直接放在 `Settings → General` 的 `Library Roots` 分区紧下方（并注册到 `SettingsTab::General` 搜索索引），既与目录扫描入口紧邻，又不破坏既有设置页签导航顺序。

---

## 6. 详细技术架构设计

### 6.1 模块拓扑与依赖边界

```text
                       ┌──────────────────────────────────────────┐
                       │             Tier 0: rv-core              │
                       │ AudioSampleFormat::Dsd1, OutputAccessMode│
                       │ DsdTransportMode, SacdAreaPreference,    │
                       │ VirtualSubtrackLocator, EncoderPrefs,    │
                       │ TranscodeMasteringOptions, SignalPath v2 │
                       └────────────────────┬─────────────────────┘
                    ┌───────────────────────┼───────────────────────┐
                    ▼                       ▼                       ▼
     ┌──────────────────────────┐ ┌───────────────────┐ ┌───────────────────────┐
     │     Tier 1: rv-codec     │ │    Tier 1: rv-db  │ │    Tier 1: rv-dsp     │
     │ + scarletbook (SACD/DST) │ │ scan_state.rs:    │ │ + DopPacker (v1.1)    │
     │ + DsfDecoder / DffDecoder│ │  sacd:* & dff:*   │ │ + DsdFirDecimator(f64)│
     │ + MqaDetector (read-only)│ │  incremental &    │ │ + MultichannelPolicy  │
     │ + encoder/{flac,pcm,dsf, │ │  respell support  │ │   (ITU / Passthrough) │
     │   wavpack_dsd} (flacenc) │ └─────────┬─────────┘ └───────────┬───────────┘
     └──────────────┬───────────┘           │                       │
                    ├───────────────────────┼───────────┐           │
                    ▼                       ▼           ▼           ▼
     ┌────────────────────────────────────────┐ ┌───────────────────────────────┐
     │            Tier 2: rv-media            │ │         Tier 2: rv-audio      │
     │ + SACD .iso & multi-track .dff scanner │ │ + drivers/ (AudioOutputDriver)│
     │ + Read-only guard (writable = false)   │ │   - CpalSharedDriver          │
     │ + Codec-fed Mastering Transcoder       │ │   - CoreAudioExclusive (macOS)│
     │   (rv-codec -> rv-dsp -> Rust/FFmpeg)  │ │   - WasapiExclusive (Windows) │
     │ + Runtime FFmpeg encoder/muxer prober  │ │   - AlsaDirectDriver (Linux)  │
     └──────────────────────┬─────────────────┘ │ + Bit-Perfect 0 dBFS Interlock│
                            │                   │ + DSD Spectrogram via FIR     │
                            ▼                   └───────────────┬───────────────┘
                       ┌────────────────────────────────────────┴─┐
                       │             Tier 3: rv-app               │
                       │ AppService, TrackResolver (subtracks),   │
                       │ TranscodeQueue (mastering params),       │
                       │ PlaybackController (volume lock state)   │
                       └────────────────────┬─────────────────────┘
                                            ▼
                       ┌──────────────────────────────────────────┐
                       │     Tiers 4–7: rv-ui-kit / plugins / ui  │
                       │ Settings -> Playback & Library           │
                       │ Player Footer (Volume Lock + SignalPath) │
                       │ Transcode Dispatch (11 Presets + Master) │
                       └──────────────────────────────────────────┘
```

### 6.2 `crates/rv-core` 共享契约演进

#### 1. 音频流、独占输出与 DSD / 多声道设置（`crates/rv-core/src/audio.rs`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioSampleFormat {
    S16,
    S24,
    S32,
    F32,
    F64,
    /// 1-bit Direct Stream Digital (normalized to MSB-first byte-interleaved in SampleBuffer::Dsd).
    Dsd1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DsdRate {
    Dsd64,
    Dsd128,
    Dsd256,
    Dsd512,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MqaVariant {
    Mqa,
    MqaStudio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MqaStreamInfo {
    pub variant: MqaVariant,
    pub original_sample_rate: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecoderBackendId {
    Symphonia,
    FfmpegSidecar,
    PureRustDsd,
    ScarletBook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DsdDecoderPreference {
    #[default]
    Auto,
    PureRustDsd,
    FfmpegSidecar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputAccessMode {
    #[default]
    Shared,
    Exclusive,
    ExclusiveBitPerfect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DsdTransportMode {
    /// Exclusive: NativeDsd (Linux ALSA) -> DoP v1.1 -> 64-bit DSD-to-PCM; Shared: 64-bit DSD-to-PCM.
    #[default]
    Auto,
    DopOnly,
    PcmConvert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MultichannelOutputPolicy {
    #[default]
    AutoDownmixToDevice,
    AlwaysStereoDownmix,
    MultichannelPassthrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SacdAreaPreference {
    #[default]
    PreferStereo,
    PreferMultichannel,
    ImportBoth,
}
```

#### 2. 虚拟子曲目定位器（`VirtualSubtrackLocator`）
在 `rv-core::audio`（或 `rv-core::subtrack`）提供零 SQL 依赖的统一键解析与格式化函数：
- `sacd:<path>#stereo:<track_no>` ↔ `VirtualSubtrackLocator::Sacd { area: SacdAreaKind::Stereo, track_no }`
- `sacd:<path>#multi:<track_no>` ↔ `VirtualSubtrackLocator::Sacd { area: SacdAreaKind::Multichannel, track_no }`
- `dff:<path>#track:<track_no>` ↔ `VirtualSubtrackLocator::DffTrack { track_no }`
- 普通 `file:<path>` 与 `cue:<cue_path>#<track_no>` 返回 `None`（保持现有 CUE 逻辑 100% 不变）。

#### 3. 可切换编码器偏好与母带转码参数（`EncoderPreferences` & `TranscodeMasteringOptions`）
- `TranscodePresetId`（`crates/rv-core/src/ids.rs`）新增 4 个枚举变体：
  - `WavPack => "wavpack"`（`.wv`）
  - `Dsf => "dsf"`（`.dsf`）
  - `Aiff => "aiff"`（`.aiff`）
  - `W64 => "w64"`（`.w64`）
- `EncoderPreferences`（持久化于 `PlaybackSettings.encoder_preferences`）：
  - `flac_encoder: FlacEncoderPreference`（`Auto [PureRustFlacenc default] | PureRustFlacenc | Ffmpeg`）
  - `aac_encoder: AacEncoderPreference`（`Auto [OS hardware/framework default] | PlatformNative | Ffmpeg`）
  - `uncompressed_pcm_encoder: PcmEncoderPreference`（`Auto [PureRustPcm default] | PureRustPcm | Ffmpeg`）
- `TranscodeMasteringOptions`（可选挂载于 `TranscodeStartParams.mastering` 与 `TranscodeDispatchState.mastering`，`#[serde(default)]` 向后兼容现有 RPC）：
  - `target_sample_rate_hz: Option<u32>`（`None` 表示保持源规格/自动适配；可选 `44_100 / 48_000 / 88_200 / 96_000 / 176_400 / 192_000`）
  - `target_bit_depth: Option<TranscodeTargetBitDepth>`（`None` 表示保持源规格/自动适配；可选 `Int16 | Int24 | Float32`）
  - `dither_mode: Option<DitherMode>`（`None` 表示跟随全局 `PlaybackSettings.dither_mode`）
  - `dsd_pcm_gain_db: i8`（默认 `+6`，可选 `0` 或 `6`）

#### 4. `SignalPathSnapshot` 与播放器状态扩展
在 `SignalPathSnapshot`（带 `#[serde(default)]`）增量补充：
- `output_access_mode: OutputAccessMode`（实际生效的 `Shared / Exclusive / ExclusiveBitPerfect`）
- `active_transport: ActiveTransportKind`（`Pcm | Dop | NativeDsd`）
- `bit_perfect_lock_reason: Option<BitPerfectLockReason>`（`NativeDsd | DsdDop | MqaPassthrough | UserExclusiveBitPerfect`）
- `mqa_info: Option<MqaStreamInfo>`
- `dsd_to_pcm_active: Option<SignalPathDsdToPcm>`（`source_dsd_rate: DsdRate, target_pcm_hz: u32, gain_db: i8`）
`PlayerStateSnapshot` 同步暴露 `volume_locked: bool` 与 `volume_lock_reason: Option<BitPerfectLockReason>`，以便底部播放栏禁用软件音量滑块并展示提示。

---

### 6.3 `crates/rv-codec`（Tier 1）：SACD / DSD / MQA 解码与纯 Rust 编码引擎

1. **SACD `.iso` 解码与元数据读取（`crates/rv-codec/src/sacd.rs`）**：
   - 封装 `scarletbook::Disc`：
     - `is_sacd_iso_file(path: &Path) -> bool`：仅做 `pread` / `seek` 读取扇区 510（`1_044_480` 与裸扇区偏移）校验 `"SACDMTOC"`，耗时 `< 50 µs`，绝不把数 GB 的 `.iso` 读入内存。
     - `read_sacd_disc_toc(path: &Path) -> Result<SacdDiscMetadata, CodecError>`：返回双音区列表（`Stereo` / `Multichannel`）、每区曲目数、采样率（`2_822_400 Hz`）、声道数（`2` 或 `5/6`）、是否 `DST` 压缩、每轨精确起止帧/时长毫秒、以及专辑标题、艺人、曲目标题、作曲、年份、流派、ISRC 等 Scarlet Book 多字符集文本（自动解码 UTF-8 / ISO-8859-1 / Shift-JIS / GBK 文本页）。
     - `open_sacd_subtrack(source: &LogicalTrackSource, area: SacdAreaKind, track_no: u16) -> Result<Box<dyn AudioDecoder>, CodecError>`：流式按扇区/帧读取指定曲目；若音区为 `DST` 编码，调用 `scarletbook::dst` 纯 Rust 解压器逐帧还原为 MSB-first 字节交错 `SampleBuffer::Dsd`；支持 `seek_to_frame` 直接跳至对应 Scarlet Book 时间码扇区。
2. **纯安全 Rust `.dsf`、`.dff` 与 `WavPack-DSD (.wv)` 解码器（`crates/rv-codec/src/{dsf,dff,wavpack_dsd}.rs`）**：
   - `DsfDecoder`：严格校验 `DSD ` + `fmt ` + `data` 块边界与溢出防护；按 `block_size_per_channel`（标准 `4096` 字节）流式读取，通过 256 项编译期常量 `BIT_REVERSE_LUT` 将 LSB-first 转为统一的 MSB-first 字节交错输出，并按 `sample_count` 精确裁剪块尾填充零字节（保证相邻 DSF 曲目 True Gapless 零爆音！）。
   - `DffDecoder`：解析 `FRM8` (`DSD `) 容器，支持未压缩 `CMPR = "DSD "` 与压缩 `CMPR = "DST "`（复用 `scarletbook::dst` 解压），并解析 `DIIN` / `MARK` 曲目起点标记提取多轨章节列表（`read_dff_chapters`）与单章节切片解码。
   - `WavPackDsdDecoder`：嗅探 `wvpk` 块头 `WV_DSD_FLAG (0x8000_0000)`，纯安全 Rust 解码 WavPack v5 `ID_DSD_DATA` 的三种无损 DSD 子块模式（`0x00` 裸字节、`0x01` 快速概率查找表、`0x03` 高压缩去相关历史表），支持基于块采样索引的 `seek_to_frame` 与 CUE 区间切片；非 DSD 的常规 PCM/Float `.wv` 文件返回 `NotDsdWavPack` 由 `DecoderRegistry` 无缝交由 `FfmpegSidecarDecoder` 解码。
3. **只读 MQA / MQA Studio 探测器（`crates/rv-codec/src/mqa.rs`）**：
   - 在无损 `S24`（或高位对齐 `S32`）立体声流打开后的前 `8192` 帧内做流式无损旁路扫描（不消耗、不改动输出采样），提取左右声道特定位平面异或流匹配 36-bit MQA 同步头 `0xbe0498c88` 及母带原始采样率字段与 `MqaStudio` 蓝灯标志位；同时支持从容器元数据（`MQAENCODER` / `ORIGINALSAMPLERATE`）快速辅助判定。
4. **纯安全 Rust 内置编码器模块（`crates/rv-codec/src/encoder/`）**：
   - 定义纯流式写入 trait `AudioStreamEncoder`（`write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError>`、`finalize(self: Box<Self>) -> Result<EncodedStreamSummary, CodecError>`）：
     - `flac.rs`（`flacenc 0.5.1`）：支持 `16/24-bit`、`1..=8` 声道 PCM 流式分块编码（固定块大小 `4096`），文件头写入精确 `STREAMINFO`（在 `finalize` 时回填总采样数与流式计算的 16 字节原始 PCM MD5 签名）及 **8192 字节 `PADDING` 元数据块**。
     - `wav_rf64.rs`：写入 RIFF WAV 头并预留 36 字节 `JUNK` 块；若写入总字节 `< 4 GiB` 则作为标准 `RIFF/WAVE` 完成，若 `>= 4 GiB` 则在 `finalize` 时原地将魔数改写为 `RF64` 并将 `JUNK` 升级为 `ds64` 64 位长度块（零临时拷贝支持任意超大母带）。
     - `aiff.rs`：纯安全 Rust 大端序 `FORM/AIFF`（整数 `16/24/32-bit`）与 `FORM/AIFC`（`fl32`/`fl64`）写入器，精确编码 80-bit IEEE 754 扩展精度采样率字段。
     - `w64.rs`：纯安全 Rust Sony Wave64 16-byte GUID（`riff` / `wave` / `fmt ` / `data`）8 字节对齐 64 位长度写入器。
     - `dsf_enc.rs`：将 MSB-first 字节交错 `SampleBuffer::Dsd` 经 `BIT_REVERSE_LUT` 转换为 Sony DSF v1 标准 `4096` 字节每声道块并精确填充末尾块。
     - `wavpack_dsd.rs`：纯安全 Rust WavPack v5（version `0x410`）1-bit DSD 块写入器，设置 `WV_DSD_FLAG (0x8000_0000)`，按每块 `32_768` DSD 字节帧写入 `ID_DSD_DATA` 无损压缩子块、`ID_SAMPLE_RATE` 非标采样率子块及末尾块 `ID_MD5_CHECKSUM` 原始 DSD MD5 校验和。

---

### 6.4 `crates/rv-dsp`（Tier 1）：DoP v1.1 封装与 64-bit DSD→PCM FIR 抽取

1. **`DopPacker`（`crates/rv-dsp/src/dop.rs`）**：
   - 输入：MSB-first 字节交错 DSD 切片 `&[u8]`（每帧每声道消耗 2 个 DSD 字节 = 16 个 1-bit 采样，因此 DoP PCM 载波采样率恒为 `dsd_bit_rate / 16`：DSD64 → `176.4 kHz`，DSD128 → `352.8 kHz`，DSD256 → `705.6 kHz`）。
   - 输出格式精确适配硬件缓冲位宽：
     - `pack_to_i32_s24_lsb`（24-bit 低位对齐，用于 packed `I24`）：`((marker as i32) << 16) | ((b0 as i32) << 8) | (b1 as i32)`（带符号扩展至 `i32`）。
     - `pack_to_i32_msb`（32-bit 高位对齐，用于 CoreAudio / WASAPI / ALSA `S32LE` 24-in-32 硬件槽位）：`(((marker as u32) << 24) | ((b0 as u32) << 16) | ((b1 as u32) << 8)) as i32`。
   - 帧翻转状态 `marker_toggle: bool` 跨回调严格连续（偶帧 `0x05`，奇帧 `0xFA`，同一帧内所有声道共享相同标记）；`fill_dop_silence` 用 `0x69`（`0b0110_1001`）双字节构造零直流静音帧并同样保持 `0x05/0xFA` 连续翻转。
2. **`DsdFirDecimator`（`crates/rv-dsp/src/dsd_pcm.rs`）**：
   - 第一级（`8:1` 字节级 FIR 抽取，如 DSD64 `2.8224 MHz → 352.8 kHz`）：采用 128-tap 凯泽窗（Kaiser Window, $\beta = 10.5$, 阻带衰减 `> 110 dB`）对称低通滤波器，按 16 个字节相位预计算 `16 × 256` 的 `f64` 卷积查找表（总表大小仅 `32 KB`，常驻 L1d Cache），内层循环每次直接查表累加 1 个字节（8 个 1-bit 脉冲映射为 `{-1.0, +1.0}`），无分支、零堆分配。
   - 后续级联半带 FIR 抽取级（`2:1` Halfband FIR × 1..3 级）：
     - DSD64 默认 `÷32` 输出 **`88.2 kHz`**（可选 `÷16` 输出 **`176.4 kHz`**）；
     - DSD128 默认 `÷32` 输出 **`176.4 kHz`**；
     - DSD256 默认 `÷64` 输出 **`176.4 kHz`**（或独占高采样率下 `÷32` 输出 **`352.8 kHz`**）；
     - DSD512 默认 `÷128` 输出 **`176.4 kHz`**（或 `÷64` 输出 **`352.8 kHz`**）。
   - 增益对齐：默认乘以 `+6.0 dB`（线性系数 `1.9952623149688795`）对齐 Scarlet Book `-6 dBFS` 标称调制上限，并在极端超调瞬态配备无失真峰值保护。

---

### 6.5 `crates/rv-audio`（Tier 2）：三端安全独占驱动、原生传输环与硬件安全联锁

#### 1. 双形态实时传输通道（保持零分配回调）
为杜绝把 DoP 或 Native DSD 塞进浮点 `f64` 环缓冲造成任何比特污染，`Voice` 实时环缓冲支持两种强类型负载：
- **`VoicePayload::Float64Pcm`**（现有 64-bit `f64` SPSC 环，承载所有共享模式及独占 PCM 模式下的浮点 DSP/音量/Dither 渲染）。
- **`VoicePayload::BitPerfectRaw`**（预分配 `u32` SPSC 环 `rtrb::Consumer<u32>`，承载 `Native DSD` 32-bit/16-bit 原始字、**DoP v1.1** 预打包 24/32-bit 帧、以及 **ExclusiveBitPerfect / MQA 锁定整数 PCM** 原始帧）：
  - 在 `RtOutput` 回调中，`BitPerfectRaw` 路径**彻底绕过** `BiquadEqBank`、`SmoothedGainF64` 与 `DitherQuantizer`，逐字直接拷贝进声卡 DMA 整型缓冲区；同时为音频可视化插件（峰值表/示波器/频谱仪）旁路提供一份只读的轻量级 `f32` 降采样监听快照（`TapWriter`），既让电平表/频谱仪在播放 DSD 直通时依然灵动跳动，又绝不触碰送往 DAC 的任何 1 个比特！
  - 当环缓冲欠载或处于暂停/切频静音期时，`BitPerfectRaw` 按当前传输协议自动填充 `0`（PCM / Native DSD `0x69696969`）或连续翻转的 `0x056969 / 0xFA6969`（DoP）。

#### 2. `AudioOutputDriver` 抽象与三端实现（`crates/rv-audio/src/player/drivers/`）
```rust
pub(crate) struct DriverOpenRequest {
    pub device_id: Option<String>,
    pub access_mode: OutputAccessMode,
    pub desired_transport: DesiredHardwareTransport, // NativeDsd / Dop / IntegerPcm / FloatPcm
    pub desired_sample_rate: u32,
    pub desired_channels: u16,
    pub desired_bits: u8,
}
```
- **`CpalSharedDriver`（全平台默认）**：保持现有 `cpal` 共享流逻辑。
- **`CoreAudioExclusiveDriver`（macOS）**：
  1. 通过 `cpal` + `coreaudio-rs` 定位目标 `AudioDeviceID`（未选定具体声卡时取当前系统默认输出设备 ID）。
  2. 检查 `get_hogging_pid(device_id)`：若已被其他进程（`pid != -1 && pid != std::process::id() as i32`）独占，返回 `DeviceOpenError::DeviceBusy`；否则调用 `toggle_hog_mode(device_id)` 获取独占锁并记录 `HogLease` RAII 守卫。
  3. 记录设备原始 `NominalSampleRate`，查询设备支持的物理采样率范围与物理流格式（`find_matching_physical_format`），切换到最匹配源曲目（或 DoP 载波 `176.4k / 352.8k / 705.6k`）的采样率与整数位深（优先 `24-bit / 32-bit Int`），等待 CoreAudio 属性生效确认（最多 `300 ms` 超时保护）后启动渲染流，并在流首注入 `dac_rate_switch_delay_ms` 静音帧。
  4. `HogLease::drop` 保证幂等恢复原采样率并释放 `Hog Mode`。
- **`WasapiExclusiveDriver`（Windows）**：
  1. 在专属高优先级渲染线程初始化 `wasapi::initialize_mta()`，按 `device_id`（或系统默认 Render 端点）获取 `IMMDevice` 与 `AudioClient`。
  2. 构造候选 `WaveFormat` 列表（DoP 时优先 `32-bit container / 24 valid bits` 与 packed `24-bit` @ `176.4k/352.8k/705.6k`；PCM 时按源采样率与 `24/32/16-bit Int` 精确匹配，不支持时试探 `2x` 整数倍频或最高可用硬件采样率），调用 `audio_client.is_supported(&fmt, &ShareMode::Exclusive)` 选定硬件原生格式。
  3. 读取 `get_device_period()`，优先以 `StreamMode::EventsExclusive { period_hns }` 初始化并绑定 `Event` 句柄运行零轮询事件循环；若驱动返回 `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` 或拒绝 Event 模式，按对齐帧数重试或自动降级为 `StreamMode::PollingExclusive`。
- **`AlsaDirectDriver`（Linux）**：
  1. 枚举设备时同时暴露常规会话设备与物理直通设备（`hw:CARD=...,DEV=...`，在 `AudioOutputDeviceInfo` 中标注支持直通能力）。
  2. 独占模式下打开 `alsa::PCM::new(&hw_name, Direction::Playback, false)`，通过 `HwParams::any(&pcm)` 探测：
     - 若源为 DSD 且 `DsdTransportMode::Auto`：依次探测 `Format::DSDU32BE`、`Format::DSDU32LE`、`Format::DSDU16BE`、`Format::DSDU16LE`（速率设为 `dsd_bit_rate / 32` 或 `/ 16` 字帧率）→ 命中即激活 **Raw Native USB DSD**！
     - 否则探测 DoP（`Format::S32LE` / `Format::S243LE` @ `dsd_bit_rate / 16`）或整数 PCM（`S32LE / S243LE / S24LE / S16LE` @ `source_hz`）。

---

### 6.6 `crates/rv-db` 与 `crates/rv-media`：SACD 曲库扫描与统一母带转码

#### 1. SACD `.iso` 与多轨 `.dff` 扫描入库（`crates/rv-media/src/scanner.rs`）
- `walk.rs` 的 `SUPPORTED_AUDIO_EXTENSIONS` 扩展为支持：
  - 新增原盘与母带后缀：`"iso"`, `"w64"`, `"rf64"`, `"bwf"`, `"caf"`, `"mka"`, `"mlp"`, `"thd"`, `"truehd"`, `"dts"`, `"dtshd"`。
- 扫描 `.iso` 流程：
  1. `rv_codec::sacd::is_sacd_iso_file(&path)` 为 `false` → 目录扫描静默跳过，显式单文件导入记 `UnsupportedFormat`。
  2. 调用 `read_sacd_disc_toc(&path)`，根据当前 `AppSettings.library.sacd_area_preference` 选择目标音区（`PreferStereo` / `PreferMultichannel` / `ImportBoth`）。
  3. 为选中音区的每首曲目生成一条 `NewTrack`：
     - `path` = `.iso` 绝对路径
     - `track_key` = `sacd:{path}#stereo:{n}` 或 `sacd:{path}#multi:{n}`
     - `container` = `"sacd-iso"`，`codec` = `"dst"` 或 `"dsd"`
     - `sample_rate` = `Some(2_822_400)`，`bit_depth` = `Some(1)`，`channels` = `Some(area_channels)`
     - `writable` = `false`
     - 通过专用于无内嵌图原盘容器（`sacd-iso` / `dsdiff`）的 `find_disc_folder_artwork(&parent_dir)` 探测同目录 `{cover,folder,front,album}.{jpg,jpeg,png,webp}` 外部封面，命中时计算 `cover_hash` 并置 `has_cover = true`（`rv-audio::CoverCache` 与 `transcoder.rs` 同步接入该回退，不影响常规单曲 `NoCover` 视图语义）。
     - `ImportBoth` 双区同时导入时，多声道音区的 `album` 显示值与 `album_key` 附加 `" [5.1]"`（或对应声道如 `" [5.0]"` / `" [Multichannel]"`），保证专辑视图干净分成两张独立专辑。
- `crates/rv-media/src/editor.rs` 写入守卫：对任何 `writable == false` 或 `track_key` 以 `sacd:` / `dff:` 开头的虚拟镜像子曲目，拒绝原地标签修改并返回清晰的只读镜像错误码。

#### 2. 统一解码喂流母带转码管线（`crates/rv-media/src/transcoder.rs`）
所有转码任务（单文件 `transcode_file` 与批量 `transcode_tracks`）统一走以下确定性流水线：

```text
Source Track (File / CUE slice / SACD .iso subtrack / .dff chapter)
   │
   ▼  1. Open via rv_codec::DecoderRegistry (preserving native S16/S24/S32/F32/F64 or 1-bit Dsd1)
   │
   ├─► [Fast-Path A: 1-bit DSD Source -> DSF or WavPack (Auto/Native DSD mode)]
   │     └─► Pure-Rust DsfEncoder (.dsf) OR Pure-Rust WavPackDsdEncoder (.wv)
   │         (Zero PCM conversion! Bit-exact 1-bit DSD archival!)
   │
   └─► [Path B: PCM Source OR DSD-to-PCM Target]
         ├─► If source is Dsd1: rv_dsp::DsdFirDecimator -> 64-bit f64 PCM (default 88.2kHz, +6dB)
         ├─► If target_sample_rate != current_rate (or codec max rate e.g. Opus 48k / MP3 48k):
         │     rv_dsp::MasteringResampler (rubato 64-bit f64 Sinc)
         ├─► Quantize to target bit depth via rv_dsp::DitherQuantizer (TPDF / Shibata / Off;
         │     bypassed automatically when bit-exact integer pass-through applies)
         └─► Dispatch to selected Encoder Backend:
               • Pure-Rust In-Process Encoders:
                   - FLAC (`PureRustFlacenc`, 8KB PADDING + MD5)
                   - WAV / Automatic RF64 (`PureRustPcm`)
                   - AIFF / AIFC (`PureRustPcm`)
                   - Sony Wave64 (`PureRustPcm`)
               • FFmpeg Sidecar Stdin Pipe Encoders (`-f s16le/s24le/s32le/f32le -ar <hz> -ac <ch> -i pipe:0`):
                   - AAC (`aac_at` on macOS / `aac_mf` on Windows / `aac` fallback, `-movflags +faststart`)
                   - ALAC (`alac`, `-movflags +faststart`)
                   - WavPack PCM/Float (`wavpack`)
                   - Opus (`libopus` 160k VBR)
                   - MP3 (`libmp3lame` CBR 320 / VBR V0)
                   - Optional FFmpeg overrides for FLAC / WAV / AIFF / W64
   │
   ▼  3. Atomic temp-file fsync + TagLib metadata & cover art carry-over + atomic rename
```
- **核心收益**：因为 FFmpeg Sidecar 编码时统一从 `pipe:0` 接收 `rv-codec` + `rv-dsp` 已经精准切好并做完母带级重采样/抖动的裸 PCM 流，所以 **SACD `.iso` 单曲转 `AAC (aac_at)` / `ALAC` / `Opus` / `MP3` / `FLAC` 全部天然打通**，再也不会因为 FFmpeg 不认识 `.iso` 或 `.dff` 而转码失败！
- 标签与封面继承：若源为 SACD `.iso` 子曲目（TagLib 无法直接读 `.iso`），直接从 SQLite `TrackDetail`（Scarlet Book 已解析入库的 `title/artist/album/album_artist/genre/year/track_no/disc_no/tags`）及曲目关联封面写入目标输出文件（`.dsf`、`.wv`、`.flac`、`.m4a`、`.mp3`、`.opus`、`.aiff`、`.wav`）。

---

### 6.7 UI 与交互设计（100% 遵循 `ui-component-primitives`）

所有 UI 改动严格复用 `rv-ui-kit` 既有组件，使用 `Rems` 缩放令牌（`metrics::*`），保持 `.test_support()` 在 `.track_focus()` 之前，且单文件非测试代码严格 `<= 1200` 行（按职责拆分子模块）：

1. **设置 → 播放（`crates/rv-ui/src/settings/playback/`）**：
   - 将现有模块清晰拆分为 `output_section.rs`、`exclusive_dsd_section.rs`、`dsp_codec_section.rs`、`encoder_section.rs`、`cache_section.rs`：
     - **输出访问模式（`output-access-mode`）**：`segmented_tabs_control`（`共享混音` / `硬件独占` / `独占纯源码`），附带说明文案（独占模式绕过系统混音器自动跟切硬件采样率，占用声卡期间系统其他应用静音）。
     - **DSD 输出方式（`dsd-transport-mode`）**：`segmented_tabs_control`（`自动 Native/DoP` / `仅 DoP` / `转为 PCM`）。
     - **DAC 切频静音缓冲（`dac-switch-delay`）**：`compact_select`（`关闭 0 ms` / `100 ms` / `150 ms（推荐）` / `250 ms` / `500 ms`）。
     - **多声道输出策略（`multichannel-policy`）**：`compact_select`（`按声卡自动下混（推荐）` / `始终立体声 ITU 下混` / `多声道源码直通`）。
     - **解码引擎折叠面板（`settings-decoders-disclosure`）**：新增第四行「DSD / 原盘音频」（`自动（纯 Rust 原生 1-bit）` / `纯 Rust DSD` / `FFmpeg PCM 回退`）。
     - **编码引擎折叠面板（`settings-encoders-disclosure`）**：`Disclosure` 折叠展示 `FLAC 编码器`（`自动 / 纯 Rust flacenc / FFmpeg`）、`AAC 编码器`（`自动 / 系统原生 AudioToolbox·MediaFoundation / FFmpeg`）、`未压缩母带编码器`（`自动 / 纯 Rust 原生 / FFmpeg`）。
2. **设置 → 常规（`crates/rv-ui/src/settings/general.rs`）**：
   - 在现有 `Managed Library Roots`（曲库目录）分区紧下方新增 **SACD 光盘镜像音区偏好（`sacd-area-preference`）**：`FieldRow` + `compact_select`（`优先 2.0 立体声（默认）` / `优先多声道` / `同时导入双音区`），并同步登记到 `SettingsTab::General` 搜索跳转表。
3. **底部播放栏与 Signal Path 浮层（`crates/plugins/player/src/`）**：
   - 当 `player_state.volume_locked == true` 时，音量滑块置为禁用只读态并显示 `100% (0 dBFS)` 与锁形状态提示（悬停/无障碍标签说明当前因 DoP / Native DSD / MQA / 独占 Bit-Perfect 锁定源码音量）。
   - `signal_path.rs`（只读 `AnchoredPopover`，内部**零下拉菜单嵌套**）：
     - 顶部徽章支持显示 `Bit-Perfect`（绿灯 `BadgeVariant::Ok`）、`Native DSD` / `DoP v1.1`、`MQA` / `MQA Studio`（`BadgeVariant::Cue`），以及独占降级告警（黄灯 `BadgeVariant::Warn`）。
     - 节点列表完整展示：`SACD Scarlet Book / Pure-Rust DSD 解码` → `DSD→PCM 64-bit FIR（若激活）` 或 `DoP v1.1 封装（若激活）` → `输出驱动（CoreAudio Exclusive Hog / WASAPI Exclusive / ALSA hw: Native DSD）`。
4. **转码派发窗口（`crates/plugins/transcode/src/`）**：
   - 预设网格（`RadioGroup` + `SelectableCard`）新增 `WavPack (.wv)`、`DSF (.dsf)`、`AIFF (.aiff)`、`Wave64 (.w64)` 卡片。
   - 在预设网格下方、输出目录上方新增 `Disclosure`（ID `transcode-mastering-disclosure`，默认折叠）：展开后通过 `FieldRow` + `compact_select` 配置本次任务的 **目标采样率**、**目标位深** 与 **量化抖动模式**（默认全部为 `保持源规格 / 自动`）。

---

## 7. 验证与测试门禁（Verification & Guardrails）

1. **纯 Rust 单元测试（`rv-codec` & `rv-dsp`）**：
   - 内存合成真实 **Scarlet Book SACD `.iso` 最小合法镜像**（含 `SACDMTOC`、2.0 Stereo + 5.1 Multichannel 双 Area TOC、未压缩 DSD 与 DST 帧）以及 `.dsf`、多轨 `MARK` `.dff` 夹具：验证双区过滤、`ImportBoth` `[5.1]` 命名、帧级 `seek_to_frame`、LSB→MSB 翻转与块尾精确裁剪。
   - 验证非 SACD `.iso`（如 ISO-9660 数据镜像）在 `scan_roots` 下静默跳过、在 `import_files` 下返回 `UnsupportedFormat`。
   - `DopPacker` 单测：验证 `0x05/0xFA` 跨块连续翻转、`24-bit` 与 `32-bit MSB` 两种打包位布局、`0x056969 / 0xFA6969` 静音填充无跳变。
   - `DsdFirDecimator` 单测：输入 1 kHz 正弦 Sigma-Delta 1-bit 调制测试流，验证抽取出的 `88.2 kHz` `f64` PCM 基波失真 `< -100 dB`、`> 50 kHz` 超声量化噪声抑制 `> 100 dB`、`+6 dB` 增益准确且 `assert_no_alloc` 零分配。
   - 纯 Rust 编码器往返（Round-trip）单测：
     - `flacenc` 编码 16/24-bit 多声道 PCM → 验证含 8 KB `PADDING` 块、MD5 一致、`Symphonia` 解码逐采样 100% 相等；
     - `WAV/RF64`（含 >4 GiB 64 位长度模拟头升级校验）、`AIFF`、`W64` 往返逐采样相等；
     - `DsfEncoder` 与 `WavPackDsdEncoder` 编码 1-bit DSD 流 → 分别经纯 Rust `DsfDecoder` 与 `WavPackDsdDecoder`（含 `0x00 / 0x01 / 0x03` 模式覆盖及外部 FFmpeg `wavpack` 交叉校验）验证逐比特 100% 还原、`rv-taglib` `WavPack::Properties::isDsd()` 正确识别 `2.8224 MHz / 1-bit / dsd`、标签与封面完整保留。
2. **输出状态机与实时零分配单测（`rv-audio`）**：
   - `assert_no_alloc` 覆盖 `VoicePayload::BitPerfectRaw`（Native DSD / DoP / 锁定整数 PCM）在播放、暂停静音填充、同规格 Gapless 跨曲无缝拼接下的 `RtOutput` 回调。
   - `SimulatedOutput` + `ManualClock` 测试：独占模式同采样率曲目 `0 ms` Gapless 不切时钟；跨采样率（`44.1k PCM → 176.4k DoP`）排空后切时钟并精确注入 `150 ms` 锁相静音；激活 DoP / Native DSD / MQA 时软件音量强制锁死 `1.0 (0 dBFS)` 且切回普通 PCM 曲目后自动恢复用户设定音量；模拟 `DeviceBusy` 时平滑回退 `Shared` 并置 `fallback_engaged = true`。
3. **端到端转码、UI 与全仓护栏（`rv-media`、`rv-ui`、`guardrails.sh`）**：
   - `rv-media` 集成测试：从合成 SACD `.iso` 子曲目直接批量转码至 `WavPack`（1-bit DSD）、`DSF`（1-bit DSD）、`FLAC`（24-bit / 88.2 kHz PCM）与 `AAC`，断言输出音频可解码、时长准确且 Scarlet Book 曲目标签全部写入目标文件。
   - GPUI UI 测试（`crates/rv-ui/tests/`）：覆盖 `en-US`、`zh-Hans`、RTL `ar` 三语种下设置页独占/DSD/SACD 音区/编码器折叠面板交互、播放器音量锁徽章与 `Signal Path` 浮层渲染、转码窗口新增预设与母带折叠面板无文字重叠/裁切。
   - 全量门禁：`CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full`（含 `xtask` 9 大规则、5-target Clippy 含 Windows MinGW 交叉检查、`cargo machete`、`cargo deny`、FFmpeg 构建脚本测试、全工作区 `nextest`、插件 UI `nextest`、离屏 GPU `rendering` 与 `rustdoc`）必须 `exit 0`。
