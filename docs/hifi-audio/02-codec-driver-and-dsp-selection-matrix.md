# 02. 全格式编解码器、桌面三端独占驱动与 64-bit DSP 选型优劣大矩阵

> **文档定位**：本文档系统保存 Reelvox 在技术选型阶段针对每一类音频格式的**解码器候选方案**、**编码器候选方案**、**SRC/Dither 与桌面三端独占输出驱动方案**、**许可证合规红线（MIT / LGPL 进程隔离 / ASIO GPLv3 避坑）**的完整对比矩阵，并标注最终落地的技术定案。
> **关联总索引**：[docs/hifi-audio/README.md](README.md)

---

## 一、选型评估的五条工程硬标尺

1. **全内置开箱即用**：用户无需像 foobar2000 一样自行搜寻 `.fb2k-component` 动态插件或手动配置外部 `flac.exe` / `qaac.exe` 路径。
2. **许可证绝对合规（MIT 主仓 + LGPL 2.1+ 进程边界）**：主工作区所有 crate 均为 **MIT**（见 [../project-decisions.md](../project-decisions.md) Decision #11 与 [../../deny.toml](../../deny.toml)）；**严禁静态链入任何 GPL / Non-free 代码**（如社区 GPL 版 `libsacd`、Steinberg GPLv3 版 `ASIO SDK`、`libfdk-aac`）；FFmpeg 严格保持 `--disable-gpl --disable-version3` 的外部 LGPL 2.1+ Sidecar 子进程（Decision #7）。
3. **内存安全与唯一 FFI 边界**：全仓除 `crates/rv-taglib` 外严格执行 `#![forbid(unsafe_code)]`（Decision #8，由 `xtask` Rule 2 强校验）。主进程编解码、DSP 与三端声卡独占驱动 **100% 采用安全公共 Rust API**；复杂破损老抓轨格式（如 `.ape`）隔离在 Sidecar 子进程中，单文件异常绝不拖垮主 UI 或实时音频线程。
4. **Hi-Fi 声学无损度**：保留原始采样格式（`S16` / `S24` / `S32` / `F32` / `F64` / 1-bit `Dsd1`），拒绝解码期隐式强转 `f32` 或低精度重采样；支持 Encoder Delay/Padding 采样级 **真无缝回放（True Gapless）**。
5. **一次解码、全栈复用**：Tier-1 `rv-codec` 与 `rv-dsp` 同时服务于**实时播放（`rv-audio`）**、**离线频谱图（`spectrogram`）**、**母带批量转码（`rv-media::transcoder`）** 与 **真假无损 / 响度动态体检（`rv-media::forensics_runner` + `rv-ai`）**。

---

## 二、全格式「解码器（Decoder & Demuxer）」候选方案优劣矩阵

### 1. 主流无损与未压缩母带格式

| 格式 / 容器 | 候选方案 | 语言与许可证 | 精度 / Gapless / Seek | 优势 | 劣势与坑点 | Reelvox 最终定案 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **FLAC**<br>`.flac`, `.oga` | **A. 直接调用 `symphonia`**<br>*(彻底移除 `rodio`)* | 纯安全 Rust<br>`MPL-2.0` | 原生直出 `S16`/`S24`/`S32`；采样级精准 Seek & Gapless；配合 `rv-codec::integrity` 校验 `STREAMINFO` MD5 | 零 FFI/零子进程；通吃原生 FLAC/Ogg/MKA 容器；原生支持采样级 CUE 区间切片 | 对极个别早期违规编码器破损帧校验较严 | **默认主力（`SymphoniaDecoder`）** + 设置页可切/异常自动回退 `FfmpegSidecar` |
| | **B. `claxon` / `rusty_flac`** | 纯安全 Rust<br>`Apache-2.0` / `MIT` | 原生整型直出 | 单一格式实现精简 | 不覆盖 Ogg FLAC / MKA 容器，多格式抽象重复 | 淘汰（不重复引入） |
| | **C. 官方参考库 `libFLAC`** | C FFI<br>`BSD-3-Clause` | 100% 参考实现 | 解码极快、破损容错强 | 打破全仓唯一 `rv-taglib` FFI 边界（Decision #8） | 淘汰（由 `Symphonia` + `FFmpeg` 双内置互补替代） |
| | **D. `FfmpegSidecarDecoder`** | 外部子进程<br>`LGPL-2.1+` | 升级为按源位深输出 `s16le`/`s32le` 裸流 | 破损帧容错恢复能力极强 | 子进程启动开销高于进程内纯 Rust | **内置可切换备选 & 自动回退引擎** |
| **ALAC**<br>`.m4a`, `.caf` | **A. `symphonia` (`isomp4`/`caf` + `alac`)** | 纯安全 Rust<br>`MPL-2.0` | 原生直出 `S16`/`S24`/`S32`；精准 Seek & Gapless | 零专利风险（Apple 已 Apache-2.0 开源）；消除播 `.m4a` 无损拉起子进程的延迟 | 需显式启用 `isomp4`, `caf`, `alac` features | **默认主力（已上线）** + 可切 `FfmpegSidecar` |
| | **B. macOS `AudioToolbox` / `libalac`** | OS 框架 / C++ FFI | 原生支持 | Apple 官方实现 | 跨平台分裂或引入新 C++ FFI | 解码端无需引入 |
| **WAV / RF64 / BW64 / W64 / AIFF / CAF**<br>`.wav`, `.rf64`, `.bwf`, `.w64`, `.aiff`, `.caf` | **A. `Symphonia` (`wav`/`aiff`/`caf`) + 纯 Rust `Rf64W64PcmDecoder` + 前置 `DtsWavGuard`** | 纯安全 Rust<br>`MPL-2.0` + `MIT` | 原生零损耗直出 `S16`/`S24`/`S32`/`F32`/`F64` | DXD（352.8kHz）与 `>4 GiB` `RF64`/`W64` 母带零管道拷贝直读；前置嗅探 **DTS-in-WAV / IEC-61937 AC-3** 自动转交 `FFmpeg dca/ac3` 防白噪炸耳机 | 需自研 `RF64 (ds64)`、Sony 16-byte GUID `W64` 与跳过 256 KiB Pre-gap 的多帧同步字守卫 | **默认主力（`rf64_w64.rs` + `dts_guard.rs` + `symphonia_dec.rs`）** |
| | **B. `libsndfile`** | C FFI<br>`LGPL-2.1+` | 录音室传统覆盖 | 历史悠久 | LGPL 静态链接冲突 + C 解析器历史缓冲区溢出 CVE 较多 | **合规与安全双淘汰** |
| | **C. `FfmpegSidecarDecoder`** | 外部子进程<br>`LGPL-2.1+` | 原位深 `pcm_*` 裸流 | 兼容冷门电信/老游戏 ADPCM WAV 变体 | 大体积母带跨进程管道拷贝浪费带宽 | **内置可切换备选 & ADPCM/DTS-WAV 承接后端** |

### 2. 主流有损格式

| 格式 / 容器 | 候选方案 | 语言与许可证 | 精度 / Gapless / Seek | 优势 | 劣势与坑点 | Reelvox 最终定案 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **MP3**<br>`.mp3` | **A. `symphonia` (`mp3`)** | 纯安全 Rust<br>`MPL-2.0` | `F32` 直出；**原生解析 Xing/LAME Info Tag 实现真 Gapless** | 内存安全，连 MP3+CUE 分轨也在进程内帧级精确切片 | 极个别严重损坏帧需回退 | **默认主力** + 可切/回退 `FfmpegSidecar` |
| **AAC 全家族**<br>`AAC-LC`, `HE-AAC v1/v2`, `xHE-AAC` | **A. `symphonia` (`AAC-LC`) + `FfmpegSidecar` (`HE-AAC / xHE-AAC`) 智能双路由** | 纯安全 Rust + LGPL Sidecar | `AAC-LC` 享纯 Rust `iTunSMPB` 真 Gapless；带 SBR/PS/USAC 的电台/有声书自动回退 `FFmpeg` | 兼顾 95% 音乐文件零延迟与 100% AAC Profile 覆盖率，三端行为严格一致 | `symphonia` 单引擎暂不支持 SBR/PS/USAC | **默认 `Auto` 智能双路由（已上线）** |
| | **B. Fraunhofer `fdk-aac`** | C++ FFI<br>Non-free 自定义许可 | 全 Profile 支持 | 行业知名 | FFmpeg 标记 `--enable-nonfree`，**与 MIT 开源二进制分发冲突** | **合规红线淘汰** |
| **Opus**<br>`.opus`, `.ogg` | **FFmpeg Sidecar (`libopus`)** | 外部子进程<br>`BSD-3` inside `LGPL` | 48kHz `F32`，支持 RFC 7845 Pre-skip | 官方参考 `libopus` 已静态编译进内置 Sidecar，主进程保持零 FFI | 子进程启动开销微毫秒级 | **主力方案（由 `DecoderRegistry` 统一纳管）** |
| **Ogg Vorbis**<br>`.ogg`, `.oga` | **`symphonia` (`ogg` + `vorbis`)** | 纯安全 Rust<br>`MPL-2.0` | `F32` 直出，原生采样级 Gapless | 纯 Rust 成熟稳定 | 无短板 | **默认主力** |

### 3. 经典高压缩无损、原盘镜像、1-bit DSD 与高清多声道格式

| 格式 / 容器 | 候选方案 | 语言与许可证 | 核心能力与优劣权衡 | Reelvox 最终定案 |
| :--- | :--- | :--- | :--- | :--- |
| **SACD 原盘镜像**<br>`.iso` *(Scarlet Book)* | **A. 纯安全 Rust `scarletbook 1.3.2`** vs<br>**B. 传统 C 库 `libsacd` / `sacd_extract`** | `A`: 纯 Rust (`MIT OR Apache-2.0`)<br>`B`: C (`GPL-2.0+`) | FFmpeg 完全不支持 SACD `.iso`；传统 `libsacd` 为 **GPL** 无法合入 MIT 项目。`scarletbook 1.3.2` 是面向不可信输入防 Panic 的洁净室纯 Rust 实现，**自带纯 Rust DST 无损解压**，支持 `<50 µs` 扇区 510 `"SACDMTOC"` 探测与 2.0/5.1 双音区解析 | **采用 `scarletbook 1.3.2`（`crates/rv-codec/src/sacd.rs`）**，免插件彻底平替 `foo_input_sacd` |
| **DSF & DSDIFF**<br>`.dsf`, `.dff` *(含 DST 与 `MARK` 多轨)* | **A. 纯安全 Rust `DsfDecoder` + `DffDecoder`** vs<br>**B. FFmpeg Sidecar 转 PCM** | `A`: 纯 Rust (`MIT`)<br>`B`: LGPL Sidecar | FFmpeg 9 无 `.dff` demuxer，且经 FFmpeg 解 `.dsf` 会强转 PCM 导致**永远无法走 DoP / Native DSD 硬件直通或无损转 `.wv`/`.dsf`**。纯 Rust 原生解析直接吐出 MSB-first 字节交错 1-bit `SampleBuffer::Dsd`，并解析 `.dff` `DIIN/MARK` 多曲章节 | **默认纯 Rust `DsfDecoder` & `DffDecoder`（`dsf.rs`, `dff.rs`）**，保留 `.dsf` 切 `FfmpegSidecar` PCM 回退选项 |
| **WavPack（含 1-bit DSD 与 32-bit Float）**<br>`.wv` | **A. 纯 Rust `WavPackDsdDecoder`（`0x00/0x01/0x03` 三模式）+ `FfmpegSidecar`（PCM/Float `.wv`）** vs<br>**B. C FFI `libwavpack`** | 纯安全 Rust (`MIT`) + LGPL Sidecar | 在不引入任何新 C FFI 的前提下：嗅探 `wvpk` 块头 `WV_DSD_FLAG (0x8000_0000)`，命中 DSD 时由纯 Rust 解出原生 1-bit `SampleBuffer::Dsd`（支持 DoP/Native DSD 直通与无损互转 `.dsf`），同步在 `rv_taglib.cpp` 修正 `isDsd()` `sample_rate * 8`；普通 PCM/32-bit Float `.wv` 交由原位深 `FfmpegSidecar` | **纯 Rust `wavpack_dsd.rs` + `FfmpegSidecar` 协同定案** |
| **APE / TAK / TTA / Shorten / MPC / WMA Lossless** | **升级原位深裸流协议的 `FfmpegSidecarDecoder`** | 外部子进程<br>`LGPL-2.1+` | 废除旧版固定 `-ar 48000 -f f32le`，改为按源文件原始采样率与原始整型/双精度位深（`s16le`/`s32le`/`f32le`/`f64le`）输送裸流；既让 `.ape/.tak/.tta` 首次获得 **Bit-Perfect** 精度，又把高危破损老抓轨隔离在子进程内 | **内置标准方案（`crates/rv-codec/src/ffmpeg.rs`）** |
| **Blu-ray Pure Audio & DVD-Audio 无损多声道**<br>`.mlp`, `.thd`, `.truehd`, `.dtshd`, `.mka` | **扩充 `components.env` 纯 LGPL `mlp,truehd,dca` + `rv-dsp` ITU-R BS.775 64-bit 下混 / 多声道直通** | LGPL Sidecar + 纯安全 Rust `f64` | `mlp`、`truehd`、`dca`（含 DTS-HD MA XLL 无损扩展）均为 FFmpeg 9 自带纯 LGPL 2.1+ 代码；配合 `MultichannelOutputPolicy` 在双声道 DAC 自动 ITU 下混、在多声道 HDMI AVR 源码直出 | **已内置上线** |
| **MQA & HDCD** | **纯 Rust 只读 `MqaDetector` + 可开关 `HdcdDeemphasisStage`** | 纯安全 Rust (`MIT`) | MQA 只读嗅探 24-bit LSB 36-bit 同步字 `0xbe0498c88` 与标签，独占无 DSP 时自动锁 `0 dBFS` 直通硬件 MQA DAC（零专利风险）；HDCD 默认 `Off` 保 16-bit 直通，开启 `AutoExpand` 时解码 LFSR 包还原 20-bit 动态 | **已内置上线（`mqa.rs` + `hdcd_deemph.rs`）** |

---

## 三、全格式「编码器（Encoder & Mastering Transcoder）」候选方案优劣矩阵

> **关键架构升级**：`rv-media::transcoder` 彻底告别“把文件路径直接塞给 `ffmpeg -i <path>`”，升级为**统一由 `rv-codec` 解码喂流 → 可选 `rv-dsp`（离线 64-bit DSP 烘焙 + `rubato` `f64` 重采样 + TPDF/Shibata Dither）→ 纯 Rust 内置编码器或 FFmpeg `pipe:0` 编码器**。因此连 FFmpeg 原生根本不认识的 **SACD `.iso` 子音轨**与 **`.dff` 章节**也能一键批量转码为全部 11 种目标格式！

| 目标预设格式 | 内置默认编码引擎 | 可切换备选引擎 / 协同策略 | 核心技术选型依据与避坑记录 |
| :--- | :--- | :--- | :--- |
| **FLAC (`.flac`)** | **纯安全 Rust `flacenc 0.5.1`**<br>*(关闭默认重型依赖 features)* | **`FFmpeg flac`**<br>*(遇 >24-bit 源或手动切换时启用)* | 纯 Rust 进程内直写 `STREAMINFO`（流式计算原始 PCM 16-byte MD5）并**预留 8192 字节 `PADDING` 元数据块**，随后 TagLib 写入标签与封面免重写整文件 |
| **AAC 256 (`.m4a`)** | **macOS：`Apple AudioToolbox (aac_at)`**<br>**Windows：`MediaFoundation (aac_mf)`**<br>**Linux：`FFmpeg Native AAC`** | **`FFmpeg Native AAC`**<br>*(运行时探测 `-encoders` 缺失时亦自动平滑回退)* | `build-macos.sh` 开启 `--enable-audiotoolbox` 仅链接 `/System/Library/Frameworks/AudioToolbox.framework`（与发烧界盲听第一的 `qaac` 完全同源，且 100% 通过 `verify.sh` 系统库审计），零专利风险解决开源 AAC 编码音质痛点 |
| **WavPack (`.wv`)** | **1-bit DSD 源：纯安全 Rust `WavPackDsdEncoder`**<br>**PCM / 32-bit Float 源：`FFmpeg wavpack`** | 母带面板若指定了目标 PCM 采样率，则 DSD 先经 64-bit FIR 转 PCM 再编码 | **重要实测避坑**：FFmpeg 原生 `libavcodec/wavpackenc.c` 仅支持整数/浮点 PCM（`U8P/S16P/S32P/FLTP`），**不支持 `AV_SAMPLE_FMT_DSD`**！因此我们在 `rv-codec::encoder::wavpack_dsd_enc` 自研了符合 WavPack v5 (`0x410`, `WV_DSD_FLAG`) 规范的纯 Rust 1-bit DSD 无损块压缩编码器（含 `ID_MD5_CHECKSUM`），让 SACD `.iso` 转 `.wv` 原生节省 ~50% 体积且零 PCM 转换 |
| **Sony DSF (`.dsf`)** | **纯安全 Rust `DsfEncoder`** | 仅接受 1-bit DSD 源（拒绝将 PCM 伪造升频为 `.dsf`） | 将 MSB-first 1-bit DSD 流经 `BIT_REVERSE_LUT` 封装为标准 4096-byte 块交错 Sony DSF v1，并由 TagLib 写入完整 ID3v2 标签与同目录光盘封面 |
| **WAV / 自动 RF64 (`.wav`)** | **纯安全 Rust `WavRf64Encoder`** | **`FFmpeg wav (-rf64 auto)`** | 文件头预留 36 字节 `JUNK` 块；`finalize` 时若总长 `< 4 GiB` 保持标准 `RIFF/WAVE`，若 `>= 4 GiB` 原地改写升级为 `RF64 + ds64` 64 位长度块，彻底消灭超 4GB 母带溢出损坏 |
| **AIFF / AIFC (`.aiff`)** & **Wave64 (`.w64`)** | **纯安全 Rust `AiffEncoder` / `Wave64Encoder`** | **`FFmpeg aiff` / `FFmpeg w64`** | 纯 Rust 精确生成 80-bit IEEE 754 扩展精度采样率大端 `FORM/AIFF`（浮点自动切 `AIFC`）与 Sony 16-byte GUID 8 字节对齐 `.w64` |
| **ALAC (`.m4a`) / Opus 160 (`.opus`) / MP3 320 & V0 (`.mp3`)** | **FFmpeg Sidecar (`alac` / `libopus 1.6.1` / `libmp3lame 3.100`)** | 统一由 `rv-codec` + `rv-dsp` 经 `pipe:0` 喂入高精度裸 PCM | `libopus` 与 `LAME` 本身即是全球开源编码天花板；前级接入 `rv-dsp` 后，连高采样率母带或 SACD 降转便携有损都能享受 `rubato f64` Sinc SRC + TPDF/Shibata Dither + 可选烘焙当前耳机 PEQ/Crossfeed |

---

## 四、桌面三端声卡输出驱动与许可证合规矩阵

> **平台范围边界**：Reelvox 严格聚焦 **macOS、Windows、Linux 桌面三端**（Non-Goal：移动端 iOS/Android），充分享受桌面多核 SIMD（AVX2/FMA、Apple Silicon NEON）、大内存容量与外部 LGPL Sidecar 隔离红利；同时由于 Linux 发行版不打包内置 FFmpeg，把核心解码（`Symphonia` + 纯 Rust DSD/SACD）与全部 64-bit DSP / 鉴伪核纯 Rust 编译进主二进制，确保了 Linux 环境即使无外部 `ffmpeg` 依然拥有 90%+ 满血能力。

| 平台与模式 | 底层采用技术（100% 安全 Rust 封装） | 许可证 | 采样率跟随 / 位深 / DSD 直通能力 | 关键安全与防爆音机制 |
| :--- | :--- | :--- | :--- | :--- |
| **全平台默认：`Shared` 共享混音** | `CpalSharedDriver` (`cpal 0.18.2` + Linux `PIPEWIRE_RATE` 提示) | `Apache-2.0` | 不独占声卡（与浏览器/会议软件共存）；采样率不一致时自动启用 `rubato 5.1.1` `f64` 多相 Sinc 重采样 + 末端 Dither | 默认开启 **`pause_on_device_disconnect`**（拔出外置 USB DAC / 耳机立即暂停，严防深夜突然切回内置扬声器外放） |
| **macOS 独占：`CoreAudioExclusiveDriver`** | `coreaudio-rs 0.14.2` 安全公共 API (`toggle_hog_mode`, `set_device_sample_rate`, `find_matching_physical_format`) + CoreAudio HAL | `MIT / Apache-2.0` | 开启 `Hog Mode` 独占物理声卡 PID，自动跟切 `44.1 ~ 768 kHz` 物理时钟与 `Integer Mode` 整型流；支持 **DoP v1.1**（macOS 内核最高 DSD 直通规范） | **`HogLease` RAII 守卫**：停止、切换设备或异常 Drop 时 100% 幂等释放 Hog 锁并恢复原采样率；若设备已被其他进程 Hog，返回 `DeviceBusy` 平滑回退 `Shared` 不断播 |
| **Windows 独占：`WasapiExclusiveDriver`** | `wasapi 0.28.0`（CamillaDSP / `rubato` 同作者 Henrik Enquist 编写的纯安全封装，底层 `windows 0.62.2`） | `MIT` | `ShareMode::Exclusive` 100% 绕过 Windows `audiodg.exe` 混音器与 `CAudioLimiter`；优先 **`EventsExclusive`（DAC 时钟事件拉流低抖动）**，老旧 USB 驱动自动回退 `PollingExclusive`；支持原生整型 PCM（至 768kHz）与 **DoP v1.1（至 DSD256）** | **为什么不静态集成 Steinberg ASIO SDK？** Steinberg 自 2025 年 10 月起将 ASIO SDK 设为 **GPLv3 / 商业专有双许可**，静态链入 MIT 主程序违反 MIT 与 `deny.toml`；WASAPI Exclusive + DoP 已零风险免驱覆盖 95%+ Hi-Fi USB DAC |
| **Linux 独占：`AlsaDirectDriver`** | `alsa 0.11` 安全 `PCM` & `HwParams` 直连 `hw:CARD,DEV` | `Apache-2.0 / MIT` | **桌面端最强 DSD 硬件通路**：优先探测主线内核 **Raw Native USB DSD（`DSD_U32_BE/LE`、`DSD_U16_BE/LE`，最高支持至 DSD512+）** → 次选 **DoP v1.1** → 整数 PCM（`S32LE / S243LE / S16LE`） | 枚举声卡时显式区分常规会话端点与 `hw:` 硬件直通端点 |
| **跨平台硬件安全联锁（Interlock）** | `VoicePayload::BitPerfectRaw`（无锁 `rtrb::RingBuffer<u32>`）+ `dac_rate_switch_delay_ms`（`0..=500 ms`，默认 `150 ms`） | `MIT` | ① 同物理规格相邻曲目在独占/DoP 下保持单回调周期 **0 ms True Gapless** 不重切时钟；② 跨采样率切歌自动注入 `150 ms` 协议匹配静音供 DAC 晶振/继电器锁相 | **防白噪铁律**：激活 `NativeDsd` / `Dop` / `MqaPassthrough` / `ExclusiveBitPerfect` 时强制锁定 `0 dBFS (100%)` 旁路全部 PCM DSP；DoP 静音与奇数字节尾部一律填充零直流 **`0x69` (`0x056969 / 0xFA6969`)**，切回普通 PCM 第 0 帧前立即恢复用户保存的软件音量（如 `25%`）防炸耳 |
