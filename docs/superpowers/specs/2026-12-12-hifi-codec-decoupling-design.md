# Hi-Fi 音频架构重构（项目 1/3）：三层解耦、内置可切换解码器、64-bit DSP 地基、声卡切换与真无缝回放

- **日期**：2026-12-12
- **状态**：已批准（Approved 2026-12-12）
- **范围**：新增 `crates/rv-codec`（Tier 1）与 `crates/rv-dsp`（Tier 1），重构 `crates/rv-audio`（移除 `rodio`、端到端 `f64` 信号链、设备切换、断连自动暂停、True Gapless、实时 Signal Path），增强 `crates/rv-media`（内嵌 `CUESHEET` 自动展开、复用 `rv-codec`），更新 `rv-core`、`rv-app`、`rv-ui` 设置页、`rv-plugin-player` 信号路径浮层、10 语种文案及 `xtask` 门禁。
- **后续项目（各自独立设计）**：
  - **项目 2/3**：桌面三端硬件独占直通驱动（CoreAudio Hog+Integer+自动切采样率 / WASAPI Exclusive Event & Push / PipeWire 动态时钟 & ALSA `hw:`）、DoP v1.1 & Native DSD 直通、纯 Rust SACD `.iso` / `.dsf` / `.dff` 原盘引擎、蓝光多声道无损（`mlp/truehd/dca` + ITU 下混）与内置可切换编码器矩阵（`aac_at` / WavPack DSD / RF64 / AIFF）。
  - **项目 3/3**：满配 64-bit 8 级发烧 DSP 工作站（全类型 PEQ + AutoEQ、FIR 分区快速卷积器 Convolver、耳机 Crossfeed、HDCD/去加重、后台 EBU R128/DR 扫描）与 AI 音频鉴伪体检（假无损 / 伪 Hi-Res / 假 24-bit 补零）及智能调音副驾。

---

## 1. 为什么做（Intent & Why）

Reelvox 的长期音频目标是**在纯桌面三端（macOS / Windows / Linux）内置取代 foobar2000，不依赖用户自行拼装外部动态插件，同时为未来的原盘硬件直通与 AI 音频鉴伪提供坚实底座**。

审视当前音频链路（`crates/rv-audio` 与 `crates/rv-media`），存在 5 个结构性瓶颈阻碍这一目标：

1. **编解码与播放声卡严重耦合**：
   - `crates/rv-audio/src/player/sources.rs` 通过 `rodio::Decoder` 包装 `symphonia`，在解码出口强制将所有采样压成 `Iterator<Item = f32>`，直接丢失了 `16/24/32-bit` 原始整型位深（既无法做整型直通，也使项目 3/3 的“24-bit 低位补零鉴伪”无从谈起），且未启用 `symphonia` 原生支持的 `ALAC / AIFF / CAF / MKV` 解码。
   - `crates/rv-audio/src/decoder/ffmpeg.rs` 在解码子进程中硬编码 `-ar <device_sr> -ac <device_ch> -c:a pcm_f32le`，将「容器解复用 + 解码 + 采样率转换 + 声道混音」绑死在一次性管道里。
   - `crates/rv-audio/src/spectrogram.rs` 为离线频谱图又重复写了一套“先试 `rodio` 再回退 FFmpeg”的解码逻辑；而同属 Tier 2 的 `rv-media` 因平级隔离规则（`AGENTS.md §2`）完全无法复用 `rv-audio` 的解码能力。
2. **重采样与位深量化存在明显 Hi-Fi 短板**：
   - 当曲目采样率（如 `44.1 kHz` CD 或 `96/192 kHz` Hi-Res）与系统声卡默认采样率（常为 `48 kHz`）不一致时，`sources.rs` 使用 **2 点线性插值 (`LinearResampleSource`, `f32`)**，产生高频滚降与镜像混叠失真。
   - 输出至整型硬件缓冲（`I16` / `I24`）时直接截断（Truncation），无 TPDF 或心理声学噪声整形抖动（Dither）。
3. **缺少内置可切换机制与透明信号路径**：
   - 用户无法在设置页按需切换同一格式背后的内置解码引擎（如纯 Rust `Symphonia` vs 容错更宽的 `FFmpeg Sidecar`），也无法像 Roon / 发烧播放器那样查看当前实时生效的「解码器 → DSP → 输出设备」信号路径（Signal Path）。
4. **回放输出缺声卡选择、拔出防外放与真无缝（Gapless）**：
   - `output.rs` 只能打开 OS 默认输出设备，外置 USB DAC 用户无法指定声卡，拔掉耳机/DAC 时也不会自动暂停防外放。
   - 切歌依赖 `OutputEngine` 每 `20 ms` 轮询检测到 `ended()` 后再重新加载下一首，曲目间存在明显缝隙；即便是同一整轨的相邻 CUE 子轨，每次切轨也会杀掉并重起 `ffmpeg` 子进程。
5. **整轨分轨与高危伪装流缺口**：
   - 仅支持外挂 `.cue` 文件，不支持发烧抓轨极常见的单文件**内嵌 `CUESHEET` 标签/元数据块**（FLAC / WavPack / APE）。
   - 未拦截伪装在 `44.1kHz/16-bit WAV` 头里的 **DTS-CD / AC-3 比特流**，直接当普通 LPCM 播放会输出 `0 dBFS` 全幅刺耳白噪声。

本项目（项目 1/3）一次性解开上述架构死结，建立**「Tier-1 `rv-codec`（可切换无损原位深解码）+ Tier-1 `rv-dsp`（端到端 64-bit `f64` 多相 Sinc 重采样与 Dither）+ Tier-2 `rv-audio`（可切换声卡、断连保护、采样级 True Gapless、实时 Signal Path）」**的完整地基。

---

## 2. 目标、非目标与反目标（Goals, Non-Goals & Anti-Goals）

### Goals
1. **三层彻底解耦并移除 `rodio`**：
   - 新增 Tier-1 crate `crates/rv-codec`（纯解复用与解码注册表，零声卡/设备概念）与 Tier-1 crate `crates/rv-dsp`（纯确定性 64-bit `f64` 信号处理算子，零文件/进程 I/O）。
   - 从根 `Cargo.toml` 与全工作区彻底移除 `rodio` 依赖。
   - `rv-audio`（实时播放与离线频谱图 `spectrogram.rs`）与 `rv-media`（探测兜底/未来转码与体检）统一消费 `rv-codec` 与 `rv-dsp`。
2. **内置多后端可切换解码器（`DecoderRegistry`）**：
   - 内置两套互补主力引擎并支持用户在设置页按格式族（`无损 PCM`、`未压缩母带`、`有损音频`）自由切换首选引擎（`Auto` / `Symphonia` / `FfmpegSidecar`）及「解码异常自动回退」开关：
     - **`Symphonia` 纯安全 Rust 原生引擎**：覆盖 `FLAC`、**`ALAC`**、`WAV`、**`AIFF/AIFC`**、**`CAF`**、`MP3`、`Vorbis`、`AAC-LC` 及 `MKV/MKA` 封装内的上述编码；直接吐出**未篡改的原始采样格式（`S16` / `S24` / `S32` / `F32` / `F64`）**，支持 Xing/LAME/`iTunSMPB`/Vorbis Gapless 帧级精确裁剪，并**原生支持采样级精确 CUE 区间切片**（FLAC/WAV/AIFF/ALAC/MP3 等 CUE 子轨彻底告别拉起 FFmpeg 子进程）。
     - **纯 Rust 超 4GB 母带解复用与防爆音守卫**：纯 Rust 原生支持 **`RF64 / BW64` (`ds64` chunk)** 与 **Sony `Wave64` (`.w64`)** 未压缩 PCM 直读；在 WAV/RF64 解复用入口内置 **`DtsWavGuard`**（嗅探 14/16-bit LE/BE DTS 同步字与 IEC-61937 AC-3 前导码，命中后禁止当 PCM 直出，自动路由至开启了 `dca/ac3` 解码器的 FFmpeg Sidecar）。
     - **升级原位深裸流协议的 `FfmpegSidecar` 引擎**：承载长尾格式（`Opus`、`APE`、`WavPack`、`TAK`、`TTA`、`Shorten`、`Musepack`、`WMA/WMA Lossless`、`HE-AAC v1/v2`、`xHE-AAC`、`.dsf`/`.dff` 基础 PCM 回退及 `DTS-in-WAV`），**废除固定 `-ar 48000 -f f32le`**，改为按源文件原始采样率、原始声道数与最匹配的原始位深（`s16le` / `s24le`→`s32le` / `f32le` / `f64le`）向 `rv-codec` 输送裸采样帧。
3. **单文件内嵌 `CUESHEET` 自动展开与原位标签编辑**：
   - `rv-media` 扫描与导入时检测音频文件内嵌的 `CUESHEET` 元数据（FLAC/Vorbis/APEv2/ID3v2 文本 `CUESHEET` 标签，以及 FLAC RFC 9639 二进制 Block 5），复用 `cue.rs` 解析生成虚拟分轨（当同目录存在关联同一音频文件的外挂 `.cue` 时，以外挂 `.cue` 为准以避免重复入库）。
   - 支持在属性面板、批量编辑与 AI 助手中直接修改内嵌 CUE 子轨标签与母文件封面：底层复用 `cue.rs` 无损文本补丁改写母文件内的 `CUESHEET` 标签，刷新兄弟子轨并完整接入 `undo_edit` 撤销日志。
4. **端到端 64-bit `f64` 信号链、多相 Sinc 重采样与 Dither（`rv-dsp`）**：
   - 播放器内部采样环缓冲与 DSP 通路从 `f32` 全面升级为 **`f64`**（音频可视化 `AudioTap` 保持向下采样拷贝 `f32` 快照，零破坏现有 4 个分析器插件）。
   - 用纯 Rust **`rubato` (`f64` 多相 Sinc 重采样)** 彻底替换 `LinearResampleSource`；当源采样率等于输出设备采样率时**物理旁路零计算**；需要重采样时支持用户在设置页切换三种数字滤波器听感特性（`LinearPhase 线性相位`、`MinimumPhase 最小相位`、`GentleRollOff 慢滚降`）。
   - 内置纯 Rust **`DitherStage`**（`Off`、`Tpdf`、`ShibataNoiseShaping`）：当输出设备采用整型缓冲（`I16` / `I24` / `U16`）或经软件 DSP/音量处理后量化时消除截断谐波失真；当源为整型、无任何 DSP/重采样、音量 `100%` 且设备采样格式位深 ≥ 源位深时自动无损对齐旁路。
5. **可切换声卡、拔出自动暂停与采样级真无缝播放（True Gapless）**：
   - 支持枚举桌面三端所有可用输出声卡（含 `"System Default"` 与指定物理设备），支持播放中途热切换声卡（保留帧级播放进度平滑续播）。
   - 默认开启 **`pause_on_device_disconnect`（设备断开自动暂停）**：拔出正在使用的外置 USB DAC 或耳机时立即暂停，防止切回内置扬声器突然外放。
   - **采样级 True Gapless**：当前曲目解码到尾部（环缓冲尚有余量播放时），后台提前预打开并预填队列下一首（`VoiceHandoff::GaplessAfterCurrent`）；硬件回调在同一音频周期内耗尽上一首最后一帧后，紧接着在同一缓冲区拼接下一首第 0 帧，实现跨曲目及同文件相邻 CUE 子轨 **0 毫秒间隙、0 咔哒声** 衔接。
6. **透明 Signal Path（实时信号路径浮层）与设置页升级**：
   - `PlayerStateSnapshot` 新增结构化 `SignalPathSnapshot`；点击 `rv-plugin-player` 的音频规格徽章（或专用信号路径胶囊）弹出 `AnchoredPopover` 展示完整实时信号节点链。
   - `Settings → Playback` 升级声卡选择、拔出自动暂停、无缝播放、重采样滤波器相位、Dither 模式，以及 `Disclosure` 折叠的「高级：内置解码引擎切换」面板，彻底移除旧 `transcode_fallback` 布尔开关。

### Non-Goals（明确留给后续项目，本项目不做）
- 操作系统硬件独占模式（CoreAudio Hog/Integer + 自动改硬件采样率、WASAPI Exclusive、ALSA `hw:` 直通）与 DoP / Native DSD 硬件直通（**项目 2/3**；本项目所有声卡走 `cpal` 共享流，为 `AudioOutputDriver` 预留清晰 trait 边界）。
- SACD `.iso` Scarlet Book 解析、原生 1-bit DSD 直通管线、蓝光无损多声道（`mlp/truehd/dca` 5.1/7.1 ITU 下混）以及可切换编码器矩阵（`aac_at` / WavPack / RF64 转码输出）（**项目 2/3**）。
- 全类型搁架/高切/陷波 PEQ UI、AutoEQ 导入、FIR 脉冲卷积器、耳机 Crossfeed、HDCD 解码与 AI 假无损鉴伪（**项目 3/3**；本项目保持现有 Peaking `BiquadEqBank` 与 `ReplayGain` 功能不变并迁入 `rv-dsp`）。
- 移动端（iOS / Android）或任何第三方运行时动态插件加载。

### Anti-Goals（即使能跑也算失败）
- 工作区任何 `Cargo.toml` 仍保留 `rodio` 依赖，或代码库仍残留 `LinearResampleSource`、`is_native_rodio_format`、`transcode_fallback` 字段/文案。
- `RtOutput::render` 硬件回调出现任何堆分配/释放、锁竞争或系统调用（`assert_no_alloc` 实时单测在 EQ 更新、Dither、Seek 与 Gapless 跨曲拼接期间必须 100% 零分配通过）。
- 把包含 DTS 或 AC-3 同步字的 `.wav` 文件当作普通 PCM 播出白噪声。
- 同一首正常音频在切换 `Symphonia` 与 `FfmpegSidecar` 解码器后，报告的采样率、声道数或解码出的有效时间轴发生肉眼可察觉的漂移（误差须控制在编码器帧对齐容差之内，无损格式 PCM 采样数必须逐帧相等）。
- 违反任何仓库既有门禁（`xtask` Rules 1–9、`#![forbid(unsafe_code)]`、10 语种键值与占位符对齐、UI 模块非测试代码 `<= 1200` 行、`.test_support()` 在 `.track_focus()` 之前）。

---

## 3. 仓库约束（Constraints）

1. **严格向下 DAG 与平行层隔离（`AGENTS.md §2`, `xtask/src/rules/dag.rs`）**：
   - `rv-codec`（Tier 1）与 `rv-dsp`（Tier 1）仅允许依赖 Tier 0（`rv-core`；`rv-codec` 不依赖 `rv-taglib`、`rv-db`、`rv-dsp`；`rv-dsp` 不依赖 `rv-codec`、`rv-db`）。Tier 1 内部各 crate（`rv-i18n`, `rv-db`, `rv-secrets`, `rv-codec`, `rv-dsp`）互不依赖。
   - 全新 crate 必须声明 `#![forbid(unsafe_code)]`、`[lints] workspace = true`、`license.workspace = true`，并在 `deny.toml` 零违规通过 `cargo deny check`。
2. **二进制解析职责不越界（`AGENTS.md §6`）**：
   - `rv-codec` 与 `rv-audio` 绝不自行搜索文件系统或环境变量查找 `ffmpeg`；继续由 `rv-media::binaries` 解析并通过 `PathBuf` 注入配置。
3. **FFmpeg LGPL 2.1+ 白名单一致性（`scripts/build-ffmpeg/components.env`）**：
   - 为支持 `DtsWavGuard` 拦截后的 DTS-CD / IEC-61937 AC-3 WAV 正常解码回放，在 `components.env` 纯 LGPL 白名单中增量开启：
     - `FFMPEG_DEMUXERS` 增加：`ac3,dts,eac3,spdif`（`libavformat/spdifdec.c` 为纯 LGPL 2.1+，用于解包 IEC-61937 封装的 AC-3/DTS WAV 流）
     - `FFMPEG_DECODERS` 增加：`ac3,dca,eac3`
     - `FFMPEG_PARSERS` 增加：`ac3,dca`
     - `FFMPEG_ENCODERS` 增加：`pcm_s32le,pcm_f64le`（`pcm_s16le,pcm_s24le,pcm_f32le` 已在列）
     - `FFMPEG_MUXERS` 增加：`pcm_s16le,pcm_s24le,pcm_s32le,pcm_f64le`（`pcm_f32le` 已在列），使 Sidecar 能按源文件原始整型/双精度浮点位深无损输出裸流！
   - 所有新增组件均为 FFmpeg 9 原生内置纯 LGPL 2.1+ 代码，保持 `--disable-gpl --disable-version3` 及 `scripts/build-ffmpeg/tests/test-build-scripts.sh`、`test-configure-stamp.sh` 100% 通过。
4. **虚拟时钟可测试性（Decision #13）**：
   - `OutputEngine` 的 Gapless 衔接、设备热切换与设备掉线自动暂停状态机必须继续通过 `SimulatedOutput` + `ManualClock` 在无物理声卡的 CI 上做确定性断言测试。
5. **破坏性清理与持久化平滑读取**：
   - 代码层面不留 `rodio`、旧解码路由、旧 `transcode_fallback` RPC 参数或废弃 i18n 键。
   - SQLite `settings` 表已存储的 `playback` JSON 通过 `#[serde(default)]` 自动赋予新字段默认值（忽略已废弃的未知旧键 `transcodeFallback`），确保老用户升级启动不报错。

---

## 4. 方案比较（Approaches）

| 维度 | 候选方案 | 取舍权衡 | 结论 |
| :--- | :--- | :--- | :--- |
| **编解码与回放解耦架构** | **方案 A：Tier-1 纯安全 Rust `rv-codec` + `rv-dsp` + 升级版原位深 LGPL FFmpeg Sidecar** | 完整守住「除 `rv-taglib` 外零 `unsafe`」（Decision #8）与 MIT 依赖树；90% 主流格式与全部 CUE 切片在主进程纯 Rust 零拷贝直出原生整型/浮点，长尾格式由 Sidecar 进程安全隔离并吐出原位深裸流 | **已选定** |
| | 方案 B：新增 Tier-0 原生 C FFI crate 静态编译 `libopus` / `libwavpack` | Opus / `.wv+.wvc` 也可进程内直解，但打破唯一 FFI 安全边界并增加三端/MinGW 交叉构建负担 | 不在本项目采用（后续可在 Sidecar 编译中增强） |
| | 方案 C：常驻独立编解码守护进程 + 跨进程共享内存 | 消除子进程启动开销，但三端共享内存同步与守护进程自愈工程复杂度过高，对纯 Rust 本可直解的 FLAC/WAV/MP3 属过度设计 | 放弃 |
| **多解码器可扩展形态** | **内置注册表 + 设置页切换（Built-in Switchable Registry）** | 零动态库 ABI 与崩溃风险，CI 可全矩阵覆盖，同时满足用户排查异常流、对比引擎及未来原盘直通/软解切换需求 | **用户选定** |
| | 开放外部 `.dll/.dylib/.so` 或外部 CLI 路径插件 | 违背「内置开箱即用平替 foobar2000」初衷与 Decision #8 / #33 | 放弃 |
| **内部实时信号链精度** | **端到端 `f64` 环缓冲与 DSP + 末端 Dither（及纯整型直通快捷通道）** | 桌面端 `0.5s` `f64` 环缓冲仅约 `384 KB`（48kHz 立体声），彻底避免 `24/32-bit` 无损源文件在经过 `f32`（仅 24-bit 尾数精度）时损失低位精度，直连现有 `f64` `BiquadEqBank` | **已选定** |
| | 维持 `f32` 环缓冲，仅在 EQ 内部升 `f64` | 省几百 KB 内存，但 `24/32-bit` 整型源在进环瞬间就被压成 `f32`，无法支撑真 24/32-bit 母带管线与末级 Dither | 放弃 |

---

## 5. 用户已决定的事项与设计裁量

### 5.1 用户明确拍板的事项
1. **纯桌面定位**：仅面向 macOS、Windows、Linux 桌面端，不考虑移动端。
2. **全内置免外部插件 + 用户可在设置页切换**：内部集成多套编解码与输出方案，提供省心通用默认值，同时允许用户在设置页切换内置编解码引擎、切换输出声卡及切换输出/直通模式。
3. **编解码与播放从架构层面彻底解耦**：互不绑死，为后续原盘直通与 AI 假无损鉴伪铺平道路。
4. **分三期递进实施**：认可 Phase 1（解耦 + 可切换解码 + 高精度 SRC/Dither + 声卡切换与 Gapless + Signal Path）→ Phase 2（三端独占直通 + 原盘 SACD/DSD/多声道 + 可切换编码器）→ Phase 3（满配 8 级 DSP 卷积工作站 + AI 鉴伪调音）的推进节奏。
5. **内嵌 CUE 子轨标签完整可编辑**：单文件内嵌 `CUESHEET` 拆出的虚拟子轨与外挂 `.cue` 一样支持标签修改与撤销（底层复用 `cue.rs` 无损改写 CUE 文本并通过 TagLib 原位写回母文件 `CUESHEET` 标签）。

### 5.2 架构师技术裁量（Builder's Calls，供审阅确认）
1. **[设计裁量 #1] 按“3 大格式族”提供解码引擎切换，而非 24 种扩展名逐一罗列下拉框**：
   设置页「高级：内置解码引擎」按 **无损压缩 PCM（FLAC / ALAC）**、**未压缩母带（WAV / RF64 / W64 / AIFF / CAF）**、**主流有损（MP3 / AAC / Vorbis）** 三个清晰分组提供 `自动推荐（默认） / Symphonia 原生 / FFmpeg Sidecar` 切换，外加一个全局 **「主引擎解码失败时自动回退备用引擎」** 开关（默认开启）。*理由*：既覆盖全部有双实现差异的格式，又避免 24 行冗长下拉框淹没用户（仅单后端支持的长尾格式如 APE/TAK/Opus 自动走内置 FFmpeg Sidecar 并在说明中标明）。
2. **[设计裁量 #2] 外置声卡拔出/掉线时默认“立即暂停”，而非静默切回电脑扬声器**：
   新增 `pause_on_device_disconnect: bool`（默认 `true`）；当用户选定的声卡离线，或系统默认输出设备发生热拔出掉线时立即暂停，若用户关闭该开关才自动无缝切回新默认设备续播。*理由*：防止深夜耳机脱落突然外放是桌面 Hi-Fi 播放器的核心体验细节。
3. **[设计裁量 #3] 外挂 `.cue` 与内嵌 `CUESHEET` 同时存在时，外挂 `.cue` 优先**：
   若 `Album.flac` 内嵌了 `CUESHEET` 块，同时同目录下又有指向 `Album.flac` 的 `Album.cue`，扫描器沿用外挂 `Album.cue`（并继续抑制独立 `Album.flac` 行）。*理由*：不少用户会用外挂 `.cue` 修正乱码曲目名而不改几个 GB 的音频母文件，优先外挂 `.cue` 兼容所有既有曲库。
4. **[设计裁量 #4] 废除并清理基于 FFmpeg `f32le` 落盘/内存缓存的旧 `PlaybackCache` 解码耦合**：
   现有 `crates/rv-audio/src/cache/playback.rs` 缓存的是**绑定了当时声卡采样率、声道数与 ReplayGain 烘焙后**的 `f32` 数组（一旦用户切声卡、改重采样相位、切解码器或改 ReplayGain 就失效或串味）。项目 1/3 将主力格式与全部主流 CUE 切片迁回纯 Rust 微秒级原地 Seek 后，绝大多数曲目根本不再需要缓存整首重采样后的 `f32` PCM；`PlaybackCache` 改造为仅缓存 `rv-codec` Sidecar 解出的**源格式原始帧块（按 `(track_id, file_stamp, cue_range, backend_id)` 键控，与声卡采样率和 DSP 完全解耦）**，保留现有设置页缓存容量上限控件与清理接口不变！
5. **[设计裁量 #5] Signal Path 浮层触发器响应式策略与废弃 `is_transcoded` 清理**：
   - **彻底移除 `PlayerStateSnapshot.is_transcoded` 与 `"player.transcodingPreview"` 徽章**（过去将无损 ALAC/APE/WV 或 FLAC+CUE 走 FFmpeg 解码标为“转码预览”对发烧友有误导性；保留 `PlayerStatus::Loading` 期间的 `player.loading` 状态胶囊即可）。
   - **保留全部既有 `player-spec-*` 元素 ID**：在展示独立规格胶囊的宽横条与卡片布局中，将规格胶囊行包裹在可点击的 `player-signal-path-trigger` 容器内（附状态指示圆点，不增加额外换行负担）；在隐藏了规格胶囊的中等紧凑面板（横条 `W >= 380px` 或紧凑卡片）中，于音量区旁展示一枚 `MonoButtonSize::Xs` 纯图标 `player-signal-path-trigger`；仅在 `< 380px` 极限窄横条隐藏以满足 `320×56` 零溢出约束。
6. **[设计裁量 #6] 移除 `rodio` 后的零分配声道适配（`rv-dsp::ChannelMixer`）**：
   移除 `rodio::ChannelCountConverter` 且禁止向 FFmpeg 传 `-ac` 后，单声道（`1 ch`）曲目及经 `DtsWavGuard` 解出的 `5.1 (6 ch)` DTS-CD / AC-3 音轨必须在立体声（`2 ch`）及多通道专业声卡上正常回放：
   - 在 `rv-dsp`（Feeder Stage A，重采样之前）内置零分配 `ChannelMixer`：`source_ch == target_ch` 时 100% 物理旁路；`1 → 2` 复制双声道 `(M, M)`；`3..=8 → 2` 采用带防削波归一化的标准 ITU-R BS.775-1 折叠矩阵（`L' = L + 0.7071*C + 0.7071*SL`、`R' = R + 0.7071*C + 0.7071*SR`，默认不含 LFE，确保 5.1 DTS-CD 人声中置不丢失；项目 2/3 再开放多声道直通与 LFE 混音开关）。
   - 对报告 `> 2 ch` 的多通道专业声卡，共享模式下 `output.rs` 优先协商 `2 ch` 流配置（单/双声道音源时）；若硬件仅接受 `N > 2` 通道，则将立体声映射至前两声道并静默填充其余通道。凡发生声道映射，`SignalPathSnapshot.channel_mix` 如实记录并置 `bit_perfect_integer = false`。
7. **[设计裁量 #7] 内嵌 CUE 兼容文本 `CUESHEET` 标签与 FLAC RFC 9639 二进制 Block 5**：
   由于 TagLib `2.3.2` 仅将 Vorbis Comment / APEv2 / ID3v2 `TXXX` 的文本 `CUESHEET` 导出到 `properties["CUESHEET"]`，而将 `flac --cuesheet` 写入的二进制 `METADATABLOCK_CUESHEET`（Block Type 5，仅含采样偏移与 ISRC，无曲目名文本）视作未知块忽略：`rv-media` 优先解析 `properties["CUESHEET"]` 文本；若 `.flac` 文件无文本 `CUESHEET`，再用约 80 行纯安全 Rust 扫描 FLAC 文件头部的 Block Type 5 提取精确分轨时间点并生成兜底轨号标题（零 `rv-taglib` C++ FFI 改动）。

---

## 6. 详细工程设计（Detailed Design）

### 6.1 Crate 拓扑与 `xtask` 门禁更新

```text
Tier 0:  rv-core (零内部依赖), rv-taglib (唯一 C++17 FFI), rig-sqlite-compat
Tier 1:  rv-i18n, rv-db, rv-secrets, rv-codec [新增], rv-dsp [新增]  (仅依赖 Tier 0，Tier 1 内部互不依赖)
Tier 2:  rv-media (依赖 rv-core, rv-taglib, rv-db, rv-codec, rv-dsp)
         rv-audio (依赖 rv-core, rv-taglib, rv-codec, rv-dsp)
         rv-ai    (依赖 rv-core, rv-db, rv-secrets)
Tier 3:  rv-app   (依赖 Tiers 0–2)
Tier 4+: rv-ui-kit -> rv-plugin-api -> rv-plugin-* -> rv-ui
```

- **`xtask/src/rules/dag.rs` 更新**：
  - 在 `CRATE_TIERS` 注册 `("rv-codec", 1)` 与 `("rv-dsp", 1)`；
  - 加入 `REQUIRED_NON_UI_CRATES`，由于现有 `dst >= src` 校验已禁止同 Tier（`1 >= 1`）互相依赖，天然保证 `rv-codec` 与 `rv-dsp`、`rv-db` 完全正交！
- **依赖清理与新增（根 `Cargo.toml`）**：
  - **删除** `rodio = "0.23.0"`；
  - **显式声明** `symphonia = { version = "0.5.5", default-features = false, features = ["aac", "adpcm", "aiff", "alac", "caf", "flac", "isomp4", "mkv", "mp3", "ogg", "pcm", "vorbis", "wav", "opt-simd"] }`（仅 `rv-codec` 依赖）；
  - **新增** `rubato = { version = "5.0", default-features = false, features = ["fft_resampler"] }`（或最新稳定版，纯 Rust `MIT OR Apache-2.0`，仅 `rv-dsp` 依赖）。

---

### 6.2 `rv-core` 共享契约设计（`crates/rv-core/src/audio.rs` & `settings.rs`）

在 `rv-core` 定义跨层共享的纯数据类型（无任何第三方库类型泄漏，严守 Rule 8）：

```rust
/// 解码器产出的原始采样数据类型（保持源位深，零隐式有损降级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioSampleFormat {
    /// 8-bit 无符号或有符号已归一化至 16-bit 整型，或原生 16-bit 有符号整型。
    S16,
    /// 原生 24-bit 有符号整型（内存中以符号扩展 i32 承载，范围 [-8_388_608, 8_388_607]，精确保留低 24 位）。
    S24,
    /// 原生 32-bit 有符号整型。
    S32,
    /// 32-bit IEEE-754 浮点。
    F32,
    /// 64-bit IEEE-754 浮点。
    F64,
}

/// 音频流静态规格描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamSpec {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: AudioSampleFormat,
    /// 源文件真实有效位深（例如 16, 20, 24, 32）。
    pub bits_per_sample: Option<u8>,
}

/// 内置解码后端标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecoderBackendId {
    Symphonia,
    FfmpegSidecar,
}

/// 用户在设置页对某一格式族的解码器偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecoderEnginePreference {
    #[default]
    Auto,
    Symphonia,
    FfmpegSidecar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderPreferences {
    /// FLAC / ALAC
    #[serde(default)]
    pub lossless_pcm: DecoderEnginePreference,
    /// WAV / RF64 / W64 / AIFF / CAF
    #[serde(default)]
    pub uncompressed_pcm: DecoderEnginePreference,
    /// MP3 / AAC / Vorbis
    #[serde(default)]
    pub lossy_audio: DecoderEnginePreference,
    /// 首选解码器打开或中途解码异常时，是否自动回退另一内置解码器（默认 true）。
    #[serde(default = "default_true")]
    pub auto_fallback: bool,
}

/// Sinc 重采样数字滤波器相位模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResamplerPhaseMode {
    /// 线性相位：全频段零相位失真，适合客观监听（默认）。
    #[default]
    LinearPhase,
    /// 最小相位：消除瞬态前的预振铃（Pre-ringing），听感更接近自然声学乐器。
    MinimumPhase,
    /// 慢滚降过渡带：极短脉冲响应。
    GentleRollOff,
}

/// 整型输出位深量化抖动模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DitherMode {
    Off,
    /// 三角概率密度白噪声抖动（全采样率通用默认，彻底消除量化非线性谐波）。
    #[default]
    Tpdf,
    /// 心理声学噪声整形抖动（44.1 / 48 kHz 输出至 16-bit 时将底噪推向人耳不敏感频段；高采样率或 24-bit 自动等效退化为低幅 TPDF）。
    Shibata,
}

/// 输出声卡设备描述（供设置页与 RPC 查询）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputDeviceInfo {
    /// 稳定设备标识符（驱动端硬件 ID 或名称签名）；系统默认虚拟项不在列表重复，由 `output_device_id: None` 表达。
    pub id: String,
    pub name: String,
    pub is_system_default: bool,
    pub default_sample_rate: Option<u32>,
    pub default_channels: Option<u16>,
    pub default_sample_format: Option<String>,
}

/// 实时信号路径快照（供播放器 Signal Path 浮层与诊断遥测展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalPathSnapshot {
    /// 是否达成无任何比特改动的纯净整型直通（源整型 -> 无重采样 -> 无 EQ/ReplayGain -> 音量 100% -> 整型硬件缓冲无损对齐）。
    pub bit_perfect_integer: bool,
    pub source_summary: String,        // 例: "FLAC · 24-bit / 96 kHz · 2 ch"
    pub decoder_backend: DecoderBackendId,
    pub fallback_engaged: bool,        // 是否因主引擎异常触发了自动回退或 DTS-WAV 安全接管
    pub dts_in_wav_detected: bool,
    pub internal_precision: String,    // "64-bit Float" 或 "Integer Bypass"
    pub channel_mix: Option<SignalPathChannelMix>, // 例: 1 -> 2 ch 或 6 (5.1) -> 2 ch
    pub resampler_active: Option<SignalPathResampler>,
    pub replay_gain_centi_db: Option<i32>, // 以 0.01 dB 厘贝尔整型存储以便 Eq 比较（如 -425 表示 -4.25 dB）
    pub eq_active_bands: u8,
    pub volume_percent: u8,
    pub dither_applied: Option<DitherMode>,
    pub output_device_name: String,
    pub output_format_summary: String, // 例: "CoreAudio Shared · 32-bit Float / 48 kHz"
}
```

- **`PlaybackSettings` 演进（`crates/rv-core/src/settings.rs`）**：
  - 删除 `pub transcode_fallback: bool`；
  - 新增（全部带 `#[serde(default)]` 保平滑升级）：
    - `pub output_device_id: Option<String>`（`None` 表示跟随系统默认设备）
    - `pub pause_on_device_disconnect: bool`（默认 `true`）
    - `pub gapless_enabled: bool`（默认 `true`）
    - `pub resampler_phase: ResamplerPhaseMode`（默认 `LinearPhase`）
    - `pub dither_mode: DitherMode`（默认 `Tpdf`）
    - `pub decoder_preferences: DecoderPreferences`

---

### 6.3 `rv-codec`：可切换无损解码引擎层（`crates/rv-codec`）

#### 6.3.1 核心抽象契约
```rust
/// 逻辑音轨定位器：统一普通单文件与 CUE 采样/毫秒虚拟区间（未来项目 2/3 直接扩展 SacdIsoTrack 变体）。
#[derive(Debug, Clone)]
pub struct LogicalTrackSource {
    pub path: PathBuf,
    pub container_hint: Option<String>,
    pub codec_hint: Option<String>,
    pub cue_start_ms: Option<i64>,
    pub cue_end_ms: Option<i64>,
}

/// 一块交错排列的原始位深采样缓冲。
#[derive(Debug, Clone, PartialEq)]
pub enum SampleBuffer {
    S16(Vec<i16>),
    S24(Vec<i32>),
    S32(Vec<i32>),
    F32(Vec<f32>),
    F64(Vec<f64>),
}

/// 统一流式块解码器 Trait（完全不知道 cpal、声卡采样率或音量）。
pub trait AudioDecoder: Send {
    fn spec(&self) -> &AudioStreamSpec;
    fn backend_id(&self) -> DecoderBackendId;
    fn total_frames(&self) -> Option<u64>;
    fn is_dts_in_wav(&self) -> bool { false }
    /// 读取下一块原始帧（自动按 CUE 区间精确裁剪首尾采样）。返回 `Ok(0)` 表示自然结束（EOF）。
    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError>;
    /// 采样帧级精确随机定位（相对于本逻辑音轨起点 0，自动加上 `cue_start_frame` 偏移）。
    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError>;
}
```

#### 6.3.2 四大内置解码组件与安全守卫
1. **`DtsWavGuard`（前置伪装流安全嗅探器）**：
   - 对所有扩展名或容器提示为 `.wav / riff / rf64 / w64` 且标称 `16-bit` 或 `24-bit` LPCM 的文件，打开时先预读 `data` chunk 起始前 `16 KiB` 有效非零区（跳过前导数字静音 `0x00` 最多 `256 KiB`，因为许多 DTS-CD 抓轨开头带有几百毫秒的 CD Pre-gap 全零静音！）：
   - 检测 **4 种标准 DTS 同步字**（16-bit Big-Endian `0x7FFE8001`、16-bit Little-Endian `0xFE7F0180`、14-bit Big-Endian `0x1FFFE800` + `0x07F`、14-bit Little-Endian `0xFF1F00E8` + `0xF007`）且验证连续 **至少 2 个有效同步帧间隔一致**（防普通音乐随机 PCM 波形巧合撞上 4 字节魔数误判！），以及 **IEC-61937 S/PDIF 打包前导码**（`0xF872` + `0x4E1F` LE/BE，承载 AC-3 / DTS）。
   - 一旦确认命中：无视用户设置的是 `Symphonia` 还是 `Auto`，**强制转交 `FfmpegSidecarDecoder`（指定 `-f dts` 或 `-f spdif` 输入解复用）** 并标记 `dts_in_wav_detected = true`；若当前环境无可用 FFmpeg Sidecar，直接报错返回 `CodecErrorCode::UnsupportedBitstreamInWav`，**绝不允许回落到普通 PCM 解码器播出白噪声**！
2. **`SymphoniaDecoder`（纯安全 Rust 主力引擎）**：
   - 直接使用 `symphonia::default::{get_codecs, get_probe}` 打开 `MediaSourceStream`（`64 KiB` 读取缓冲）。
   - **原始位深零损耗映射**：根据 `symphonia::core::audio::AudioBufferRef` 的真实变体直接拷贝为交错 `SampleBuffer`：`U8/S8/U16/S16 → S16`，`U24/S24 → S24`（`sample.inner()` 精确有符号 24-bit `i32`），`U32/S32 → S32`，`F32 → F32`，`F64 → F64`——**彻底告别 `rodio` 强转 `f32`**！
   - **采样级 CUE 虚拟切片**：当 `cue_start_ms` / `cue_end_ms` 存在时，换算为精确采样帧区间 `[start_frame, end_frame)`（`round(ms * sample_rate / 1000)`），打开时直接 `format.seek(SeekMode::Accurate, SeekTo::TimeStamp { ts: start_frame, track_id })`，丢弃解码包内 `< start_frame` 的前导采样，并在到达 `end_frame` 时精确截断返回 EOF！从此 `FLAC + CUE`、`WAV + CUE`、`APE 之外的全部无损/MP3 + CUE` 全部在主进程纯 Rust 内毫秒级定位与播放！
   - **AAC 细分自动移交**：当 `Symphonia` 解复用 MP4/ADTS 发现 `AudioSpecificConfig` 含 SBR / PS（`HE-AAC v1/v2`）或 `xHE-AAC (USAC)` 解码报 `Unsupported` 时，立即无感透明移交 `FfmpegSidecarDecoder`。
3. **`Rf64W64PcmDecoder`（纯 Rust 超 4GB 母带直读器）**：
   - 若 `Symphonia` 的 `riff` demuxer 遇到 `RF64` / `BW64`（`ds64` 64-bit 长度扩展块）或 Sony `Wave64`（16-byte GUID `riff` 头 `.w64`）拒绝识别，由 `rv-codec` 内置的 ~250 行纯安全 Rust 块读取器直接解析 `fmt ` 与 64-bit `data` 偏移，支持 `O(1)` 字节偏移精确 `seek_to_frame` 与零管道直读 `S16/S24/S32/F32/F64`。
4. **`FfmpegSidecarDecoder`（升级版原位深裸流引擎）**：
   - 打开前若调用方尚未提供精确 `(sample_rate, channels, sample_format)`，通过既有带缓存的 `ffprobe`（或首次流头元数据）确定源流真实采样率、声道数与最佳无损输出格式：
     - `16-bit` 及以下整型源 → `-c:a pcm_s16le -f s16le`
     - `24-bit` 整型源 → `-c:a pcm_s24le -f s24le`（解包为 `SampleBuffer::S24`）
     - `32-bit` 整型源 → `-c:a pcm_s32le -f s32le`
     - `64-bit` 浮点源 → `-c:a pcm_f64le -f f64le`
     - 其余有损/浮点/DSD 回退源（如 `Opus`, `MP3`, `HE-AAC`, `Vorbis`, `MPC`, `DSF` Phase-1 过渡）→ `-c:a pcm_f32le -f f32le`
   - **严禁传 `-ar` 与 `-ac` 给 FFmpeg**（除非源流声道数 `> 8` 超出内联上限时才保护性下混），把重采样 100% 留给 `rv-dsp` 的 `rubato f64` 统一高质量执行！
   - 保留现有 `ffmpeg.rs` 已久经考验的 `64 KiB` 缓冲池回收（零稳态分配）、Windows Named Pipe Overlapped I/O、`CREATE_NO_WINDOW` 及 `kill + wait` 确定性进程回收（绝不泄漏僵尸进程）。

---

### 6.4 `rv-media`：单文件内嵌 `CUESHEET` 展开、原位编辑与频谱解码统一

1. **内嵌 CUE 自动展开（`crates/rv-media/src/scanner.rs` & `cue.rs`）**：
   - 在 `scanner.rs` 扫描独立音频候选文件时：
     - 先运行外挂 `.cue` 阶段（`CuePhase`）：凡已被外挂 `.cue` 作为 `backing_paths` 认领的音频文件，继续照旧跳过独立扫描（满足设计裁量 #3：外挂 `.cue` 优先）。
     - 对未被外挂 `.cue` 认领的独立音频文件，`read_candidate_with_taglib` 读取完 `properties` 后优先检查是否存在非空文本 `CUESHEET` 属性（大小写不敏感匹配：Vorbis Comment `CUESHEET`、APEv2 `CUESHEET`、ID3v2 `TXXX:CUESHEET`）；若为 `.flac` 且无文本 `CUESHEET`，再用纯 Rust 轻量头部读取器检查是否存在 RFC 9639 二进制 `METADATABLOCK_CUESHEET`（Block Type 5）。
     - 若存在合法的内嵌 CUE 且至少解析出 1 首有效音轨：展开为虚拟子轨 `NewTrack`（`cue_path` 设为母音频文件自身路径以区分外挂 `.cue`，与既有单文件 `file:<path>` 记录互转时自动清理陈旧单曲行，保持增量扫描幂等，`has_cover` / `cover_hash` 直接继承母音频文件的内嵌封面）。
     - 若内嵌 `CUESHEET` 语法损坏无法解析，不让整个音频文件入库失败，而是记录一条 `tracing::warn!` 并平滑回退将其作为普通单曲整轨入库。
2. **内嵌 CUE 子轨标签原位改写与撤销（`crates/rv-media/src/metadata_edit.rs`）**：
   - 区分两种 CUE 子轨来源：`row.cue_path.as_deref() == Some(row.path.as_str())` 为**内嵌 CUE 子轨**；`cue_path` 指向独立 `.cue` 文件的仍走现有外挂 `.cue` 文本落盘分支（绝不将 `.cue` 文本覆盖 rename 到母音频文件上）。
   - **批量合并原位写回**：当单轨或批量编辑命中同一母音频文件下的 1..N 条内嵌 CUE 子轨时，通过 `GLOBAL_WRITE_GATE` 锁定母音频文件路径，读取当前内嵌 `CUESHEET` 文本（若原文件仅含 FLAC 二进制 Block 5 而无文本标签，则先由 Block 5 合成标准 CUE 文本），一次性将本批所有子轨补丁传入 `cue::rewrite_cue_text` 生成新 CUE 文本，再通过 `rv-taglib` 原位更新母文件的 `CUESHEET` 属性（同时支持修改母文件内嵌封面，而外挂 `.cue` 仍保持无封面语义），重解析并刷新数据库内该母文件的全部兄弟子轨行。
   - **原子撤销（Undo）**：在 `edit_items` 快照中记录修改前的原始 `CUESHEET` 属性值（若原先不存在文本 `CUESHEET` 则记为 `None`）及封面快照；执行 `undo_edit_batch` 时严格遵循 Decision #17 原子副本替换序列恢复母文件先前的 `CUESHEET` 属性与兄弟子轨状态。
3. **离线频谱图统一复用 `rv-codec`（`crates/rv-audio/src/spectrogram.rs`）**：
   - 删除 `spectrogram.rs` 中私自调用 `rodio::Decoder` 和 `stream_audio_pcm` 的双分支重复代码，直接通过 `rv_codec::DecoderRegistry` 按默认无损优先策略流式读取原始采样率的帧并转为 `f32` 喂入现有 STFT 管线——包括 `FLAC + CUE` 在内的频谱生成速度直接提升数倍（免拉起 FFmpeg 进程）。

---

### 6.5 `rv-dsp`：端到端 64-bit `f64` 信号处理与抖动库（`crates/rv-dsp`）

`crates/rv-dsp` 为纯内存数学 crate（`#![forbid(unsafe_code)]`，零文件/网络/线程/GPUI 依赖）：

1. **原始采样无损提升至 `f64`（`convert.rs`）**：
   - `S16`: `f64::from(s) * (1.0 / 32_768.0)`
   - `S24`: `f64::from(s) * (1.0 / 8_388_608.0)`
   - `S32`: `f64::from(s) * (1.0 / 2_147_483_648.0)`
   - `F32`: `f64::from(s)`
   - `F64`: 原值直通
2. **参考级多相 Sinc 重采样器（`resampler.rs`，基于 `rubato` `f64`）**：
   - 封装 `MasteringResampler`：
     - 当 `in_rate == out_rate` 时为 `Bypass` 变体，零缓冲拷贝直通。
     - 当 `in_rate != out_rate` 时，基于 `rubato` 构建 64-bit `f64` 同步/多相 Sinc 重采样器（预分配输入/输出平面适配器缓冲，稳态 `process_frames` **零堆分配**，阻带衰减 `>= 135 dB`）：
       - `LinearPhase`：对称加窗 Sinc 核（Blackman-Harris2 / Kaiser 窗，256 taps）；
       - `MinimumPhase` / `GentleRollOff`：对应定制过渡带宽与非对称/短抽头参数配置。
3. **64-bit 参数均衡与响度平滑（迁自原 `rv-audio::dsp`）**：
   - 将现有已实现 `f64` 内部状态、32 帧立体声分块融合及反常浮点数清洗（`DENORMAL_FLUSH_THRESHOLD = 1e-20`）的 `BiquadEqBank`、`EqPlan`、`EqBand`、`SmoothedGain`、`ReplayGainSettings` 完整迁入 `rv-dsp`（`rv-audio` 公开 `pub use rv_dsp::*` 保持上层调用兼容）。
   - 升级 `BiquadEqBank::process_block_f64(&mut self, samples: &mut [f64])` 原生在 `f64` 缓冲上原地运算，消除原先每块进出 `f32 ↔ f64` 的来回截断！
4. **末端量化与心理声学抖动（`dither.rs`，实时回调零分配）**：
   - 封装内联定长状态机 `DitherQuantizer`（最多 `INLINE_CHANNELS = 8` 声道状态内联存储于栈/结构体数组，**100% 零堆分配**，内置固定种子的极速无状态 `SplitMix64 / Xoshiro256++` 确定性 PRNG，无需系统熵源 syscall！）：
     - 输出目标为 `F32 / F64` 浮点声卡时：不做整型抖动，直接安全转换（冲洗 `< 1e-30` 反常浮点数）。
     - 输出目标为 `I16 / U16 / I24` 整型声卡时：
       - 若达成 **Bit-Perfect Integer 条件**（源为整型且源位深 `<= 目标位深`、未发生重采样、`eq.is_bypassed()`、`replay_gain == None`、`volume == 1.0 && !muted`）：走精确整数左移位对齐，**自动跳过 Dither**，达成 100% 比特无损！
       - 否则按所选 `DitherMode` 执行：
         - `Off`：对称舍入并硬限幅至整型满量程；
         - `Tpdf`：叠加 `[-1.0 LSB, +1.0 LSB]` 三角分布双均匀随机数之和 `(r1 - r2)` 后舍入限幅；
         - `Shibata`：在 `44.1 kHz / 48 kHz` 降量化至 `16-bit` 时运行经典 9 阶 Shibata 心理声学误差反馈滤波器（内联 `[f64; 16]` 历史误差环，将量化噪声推向 `15~22 kHz` 低敏感区，在 `1~6 kHz` 人耳敏感区提供额外 `~12–18 dB` 动态净空）；在 `> 48 kHz` 或 `>= 24-bit` 目标上自动平滑采用 1-LSB `Tpdf`（高采样率/24-bit 无需激进高频整形噪声堆积）。

---

### 6.6 `rv-audio`：声卡切换、断连保护、True Gapless 与 `f64` 实时管线

#### 6.6.1 输出声卡枚举、选择与断连自动暂停（`output.rs` & `device_monitor.rs`）
1. **设备枚举与稳定标识**：
   - 新增 `AudioPlayer::list_output_devices() -> Vec<AudioOutputDeviceInfo>`：通过 `cpal::default_host()` 枚举非 `"null"` 输出设备。设备稳定 ID 由平台后端驱动名 + 设备显示名规范化生成（同型号双声卡附加序号后缀），确保重启应用后 `PlaybackSettings.output_device_id` 仍能稳定命中同一台 USB DAC。
2. **指定设备打开与热切换**：
   - `AudioPlayer::set_output_device(device_id: Option<String>)` 向 `OutputEngine` 发送 `Cmd::SwitchOutputDevice { device_id }`：
     - 若当前正在播放或暂停，快照当前曲目与精确秒数 `current_position_secs`，安全关闭旧 `cpal::Stream`，打开目标设备流（若指定的 `device_id` 当前未插上，则置 `PlayerStatus::Paused` 并填充清晰的本地化/可读设备离线提示，不静默外放），若打开成功则按新设备 `(channels, sample_rate, sample_format)` 重建当前 `Voice` 的 `Feeder` 与 `rubato` 重采样器，在原时间点无缝恢复原播放/暂停状态！
3. **硬件掉线 / 拔耳机自动暂停（Disconnect Guard）**：
   - 当 `cpal` 流错误回调收到设备断开/失效错误（`StreamError::DeviceNotAvailable` / CoreAudio 设备移除 / WASAPI `AUDCLNT_E_DEVICE_INVALIDATED` / ALSA `ENODEV`），或后台轻量设备轮询检测到当前绑定设备消失时：
     - 通知 `OutputEngine` 执行 `Cmd::DeviceDisconnected`；
     - 若 `pause_on_device_disconnect == true`（默认）：立即将状态切为 `PlayerStatus::Paused`，销毁失效流并保留精确播放时间游标，待用户重新插回设备点击播放或手动切声卡；
     - 若 `pause_on_device_disconnect == false`：自动回退打开当前新的系统默认设备从原游标继续播放。

#### 6.6.2 采样级真无缝回放（True Gapless，`feed.rs` / `engine.rs` / `render.rs`）
1. **两类 `Voice` 移交模式**：
   - 将送入 `RtOutput` `inbox` 环的消息升级为 `VoiceSubmission { voice: Box<Voice>, handoff: VoiceHandoff }`：
     - `VoiceHandoff::Immediate`：用户手动双击选曲、上一首/下一首、切声卡——下一音频回调周期立即丢弃旧 Voice 切换；
     - `VoiceHandoff::GaplessAfterCurrent`：自然顺序连播预提交。
2. **后台提前预解码（Pre-fill Next Track）**：
   - 当当前活跃曲目的 `VoiceFeeder` 读到解码器 EOF（`Fill::Ended`）时，此时 `rtrb` 环缓冲内仍存有约 `250~500 ms` 尚未播放的音频采样。
   - `VoiceFeeder` 立即发出一封非阻塞 `Cmd::FeederReachedEof { generation }` 唤醒 `OutputEngine`（无需苦等环缓冲彻底耗尽！）。
   - 若 `gapless_enabled == true` 且队列计划（`plan_next`）存在下一首曲目（含 `RepeatOne` 单曲循环或相邻 CUE 子轨）：
     - `OutputEngine` 立即通过 `TrackResolver` 解析下一首 `AudioTrackSource`，打开 `rv-codec` 解码器 + `rv-dsp` `rubato` 重采样器，预填满下一首的 `0.50 s` `f64` 环缓冲，构建 `Voice` 并以 `VoiceHandoff::GaplessAfterCurrent` 推入 `RtOutput` 的 `inbox`！
3. **回调内单周期无缝拼接（Zero-Gap Callback Splice）**：
   - 在 `RtOutput::render` 中，当正在播放的 `current_voice` 从其环缓冲弹完最后一帧自然到达 `drained_at_end()`（假设只填满了本次硬件回调 `512` 帧中的前 `183` 帧）：
     - 立即检查 `pending_gapless` / `inbox` 中是否已有预就绪的 `GaplessAfterCurrent` Voice；
     - 若有：将旧 `current_voice` 推入 `retired` 回收环，原地领养新 Voice，并用新 Voice 环缓冲里的第 `0` 帧起继续填满本次硬件回调剩余的 `183..512` 帧！
     - 全程**零静音填充、零采样丢弃、零锁、零内存分配**，声卡硬件时钟连续不断流！
     - `OutputEngine` 在下一次 `OUTPUT_TICK` 观察到旧 `PlaybackControl::ended() == true` 且预备 Voice 已被领养激活，立即切换当前曲目元数据快照并推送给 UI。

#### 6.6.3 `f64` 实时渲染回调零分配保证
- `DecodeJob` 与 `RingReader` 的 `rtrb` 元素类型升级为 `f64`（`RING_SECONDS = 0.50`）。
- `RtOutput::render` 内部工作块 `DspStage` 使用栈内联 `[f64; 1024]`，依次执行：
  1. `ReplayGain` 预放大（`f64`）
  2. `BiquadEqBank::process_block_f64`（`f64`）
  3. 可选峰值限幅 + 块 RMS 原子统计
  4. 若存在活跃可视化面板租约（`AudioTapLease`），向下强转一份 `f32` 写入既有 `TapWriter`（Pre/Post-Fader 逻辑与延迟 PLL 完全兼容不变）
  5. `SmoothedGain` 64-bit 平滑音量与静音斜坡
  6. `DitherQuantizer` 输出目标硬件采样类型（`f32` / `f64` / `i16` / `I24` / `i32` / `u16` ...）
- `crates/rv-audio/src/player/tests/realtime.rs` 的全局计数分配器测试 `assert_no_alloc` 扩展覆盖：`f64` 渲染、TPDF/Shibata Dither 量化、以及 `GaplessAfterCurrent` 单回调周期内跨两首 Voice 拼接全过程 **0 次堆分配与释放**。

---

### 6.7 `rv-app` 窄接口与 GPUI 界面交互设计

严守 Decision #30（UI 仅通过 `AppService` / `PlayerTransport` 窄方法通信，绝不触碰底层引擎句柄）与 Rule 5 / Rule 9（100% 复用 `rv-ui-kit` 组件与设计 Token）：

1. **`AppService` / `PlayerTransport` 新增窄方法**：
   - `list_audio_output_devices()` -> `Vec<AudioOutputDeviceInfo>`
   - `PlayerStateSnapshot` 新增 `pub signal_path: Option<SignalPathSnapshot>`（Idle/Stopped 时为 `None`，Loading/Playing/Paused 时实时反映当前激活链）
   - `AppService` 监听 `SettingsChanged` 自动将 `PlaybackSettings` 的 `output_device_id`、`pause_on_device_disconnect`、`gapless_enabled`、`resampler_phase`、`dither_mode`、`decoder_preferences` 同步下发至 `AudioPlayer` 与 `DecoderRegistry`。
2. **`Settings → Playback` 设置页重构（`crates/rv-ui/src/settings/playback.rs`）**：
   - 注意模块行数门禁（Rule 3：`<= 1200` 非测试行）：`playback.rs` 当前 `594` 行，按职责拆分为 `crates/rv-ui/src/settings/playback/{mod.rs, device_section.rs, codec_section.rs, cache_section.rs}`，并在 `search_index.rs` 注册新设置项关键词以支持设置全局搜索高亮定位！
   - 控件全部使用 `rv-ui-kit` 既有原语（`SectionHeader`、`FieldRow`、`compact_select` / `Select`、`MonoSegmentedTabs`、`MonoSwitch`、`Disclosure`）：
     - **输出与传输组（Audio Output & Transport）**：
       - `输出设备`（下拉选择：`系统默认设备` + 动态枚举到的物理声卡列表；若已保存的专属 USB DAC 当前未连接，显示 `"{名称} (未连接)"` + `StatusBadge(Warn)` 并附刷新按钮）
       - `设备断开时自动暂停`（`MonoSwitch`，默认开）
       - `跨曲目真无缝播放 (Gapless)`（`MonoSwitch`，默认开）
       - `播放顺序`（既有 `PLAYBACK_MODES` 分段控件）與 `默认音量`（既有 `TrackSlider`）
     - **重采样与量化组（Resampling & Quantization）**：
       - `重采样滤波器相位`（`MonoSegmentedTabs`：`线性相位` / `最小相位` / `慢滚降`）
       - `整型量化抖动 (Dither)`（`MonoSegmentedTabs`：`关闭` / `TPDF` / `Shibata 噪声整形`）
     - **折叠高级区 `Disclosure` — 内置解码引擎切换（Built-in Decoder Engines）**：
       - `无损 PCM (FLAC / ALAC)`：`自动推荐 (Symphonia)` / `Symphonia (纯 Rust)` / `FFmpeg Sidecar`
       - `未压缩母带 (WAV / RF64 / AIFF / CAF)`：`自动推荐 (原生直读 + DTS 防护)` / `原生直读` / `FFmpeg Sidecar`
       - `有损音频 (MP3 / AAC / Vorbis)`：`自动智能路由` / `Symphonia 优先` / `FFmpeg Sidecar`
       - `主引擎解码异常时自动回退备用引擎`（`MonoSwitch`，默认开）
     - **缓存组（Caches）**：保留既有播放缓存上限与封面缓存状态/清理面板。
3. **播放器 `Signal Path` 实时信号路径浮层（`crates/plugins/player/src/`）**：
   - 在播放器显示规格徽章的位置（宽横条右侧或卡片专辑下方），新增或合并一枚带状态色点的紧凑可点击胶囊按钮（稳定 ID：`player-signal-path-trigger`）：
     - `bit_perfect_integer == true` 时显示高对比状态标识；常规 `64-bit` 处理时显示清晰链路态。
   - 点击触发 `AnchoredPopover`（稳定 ID：`player-signal-path-popover`，完全遵守 `rv-ui-kit` 浮层规范，零嵌套二级下拉菜单），自上而下清晰列出 4~5 行只读信号节点卡片：
     1. **源文件（Source）**：容器 / 编码 / 位深 / 采样率 / 声道（若触发 `DTS-in-WAV` 安全拦截则高亮显示 `StatusBadge(Cue)`）
     2. **解码引擎（Decoder）**：`Symphonia (Pure Rust)` 或 `FFmpeg Sidecar`（若触发异常自动回退显示 `Fallback` 标记）
     3. **信号处理（64-bit DSP）**：逐项列出当前激活的节点（如 `Sinc Resampler (44.1 → 48 kHz, Minimum Phase)`、`ReplayGain (-4.2 dB)`、`Parametric EQ (3 bands)`；若全部旁路则显示 `Direct Bypass`）
     4. **量化与输出（Output）**：`TPDF Dither`（或 `Integer Exact` / `Float Direct`）+ 目标声卡名称与实际运行采样格式。
4. **10 语种国际化同步（Rule 4）**：
   - 在 `messages/parts/settings.<locale>.json` 与 `crates/plugins/player/messages/player.<locale>.json` 同步新增设置项与信号路径文案，并彻底删除已废弃的 `settings.playback.transcode` / `transcodeHint` 键，确保全部 **10 个语种**（含 RTL `ar`）键集与 `{placeholder}` 100% 对齐。

---

### 6.8 留给实施者的裁量空间与验收测试矩阵

**留给实施者决定的内部细节（What's Left to the Builder）**：
- `rubato` 内部异步/同步重采样器分块尺寸（建议 `1024` 帧对齐，兼顾内存局部性与首帧预填延迟 `< 15 ms`）。
- `Rf64W64PcmDecoder` 与 `DtsWavGuard` 的内部模块划分及字节序解析辅助函数。
- 平台设备稳定 ID 的具体字符串拼接格式（保证纯 ASCII / UTF-8 可序列化且同机跨重启稳定即可）。
- `SignalPathSnapshot` 浮层在 `20rem` 宽度内的具体排版细节（严格遵循 `rv-ui-kit` 设计 Token：`metrics::FONT_SIZE_*`、`SPACE_*`、`SurfaceCard`）。

**必须通过的验证矩阵**：
1. **`rv-codec` 跨引擎一致性与安全测试**：
   - 同一份 `16-bit / 24-bit` FLAC、WAV、ALAC、MP3 样本分别指定 `Symphonia` 与 `FfmpegSidecar` 解码：无损格式的解码总帧数与逐采样值 **100% 逐比特相等**；有损格式总时长误差 `< 5 ms`。
   - 合成 `RF64 (ds64)`、Sony `.w64`、`24-bit AIFF`、`ALAC .m4a`、单文件内嵌 `CUESHEET`（含文本标签与 FLAC 二进制 Block 5）的整轨文件，验证纯 Rust 直解、采样级 CUE 切片、随机 Seek 精确到帧，以及**单轨/多子轨批量原位修改内嵌 `CUESHEET` 标签与 `undo_edit_batch` 完整回滚（母音频流字节与兄弟子轨 100% 无损）**。
   - 合成伪装在 `44.1kHz/16-bit WAV` 头内的 14-bit / 16-bit DTS 同步帧（含前导 `32 KiB` 全零静音）及普通高幅音乐 WAV：断言前者 100% 被 `DtsWavGuard` 拦截并路由给 FFmpeg（绝不走 PCM 直出），后者 0 误杀。
   - 注入损坏头部的伪 FLAC 文件：断言 `auto_fallback == true` 时自动回退备用引擎并置 `fallback_engaged = true`；`auto_fallback == false` 时立即返回类型化 `CodecError`。
2. **`rv-dsp` 声学指标单测**：
   - `MasteringResampler`：`1 kHz` 与 `18 kHz` 纯正弦波从 `44.1 kHz → 48 kHz` 及 `96 kHz → 48 kHz` 重采样，断言通带平坦度误差 `< 0.05 dB` 且镜像混叠抑制 `> 120 dB`（对比旧线性插值提升 `> 70 dB`），稳态运行 `assert_no_alloc` 零分配。
   - `DitherQuantizer`：`-90 dBFS` 极微弱 `1 kHz` `f64` 正弦波量化至 `16-bit`：断言 `Off` 产生明显谐波失真尖峰，而 `Tpdf` 与 `Shibata` 彻底消除谐波失真尖峰，且 `Shibata` 在 `2–5 kHz` 频段的本底噪声低于 `Tpdf`。
3. **`rv-audio` 实时与虚拟时钟状态机测试**：
   - `realtime.rs`：`assert_no_alloc` 覆盖 `f64` 渲染、EQ 切换、TPDF/Shibata Dither 及 `GaplessAfterCurrent` 单回调周期跨曲拼接 **零堆分配**。
   - `simulated.rs`：两首连续曲目（以及同一 FLAC 的相邻两段 CUE 子轨）在 `gapless_enabled == true` 下自然连播，断言拼接处连续采样数组 **零静音空洞、总输出帧数等于两轨精确帧数之和**；断言模拟声卡断开事件在 `pause_on_device_disconnect == true` 时立即置 `Paused` 且保留播放进度。
4. **UI、多语种与全工作区门禁**：
   - `Settings → Playback` 测试：切换输出设备、切换重采样相位/Dither、展开高级解码器折叠面板切换引擎，断言 `SettingsSnapshot` 修订号递增且实时同步至 `SignalPathSnapshot`；验证 RTL `ar` 与 `zh-Hans` / `en-US` 下无文字重叠或裁切。
   - `rv-plugin-player` 测试：点击 `player-signal-path-trigger` 弹出 `player-signal-path-popover`，检查各节点文本渲染与 `Escape` 关闭焦点恢复。
   - `bash scripts/guardrails.sh --full` 100% 绿灯通过。
