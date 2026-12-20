# Hi-Fi 音频架构重构（项目 3/3）：满配 64-bit 发烧 DSP 工作站、音频鉴伪显微镜与 AI 调音引擎

- **日期**：2026-12-12
- **状态**：已批准（Approved 2026-12-13）
- **前置基线**：建立在已完成并验收的项目 1/3（[2026-12-12-hifi-codec-decoupling-design.md](2026-12-12-hifi-codec-decoupling-design.md)）与项目 2/3（[2026-12-12-hifi-exclusive-dsd-sacd-encoders-design.md](2026-12-12-hifi-exclusive-dsd-sacd-encoders-design.md)）之上——`rv-codec` 原位深与 DSD/SACD 解码、`rv-dsp` 64-bit `rubato` 重采样与抖动、`rv-audio` 三端硬件独占驱动与 `Bit-Perfect` 安全联锁均已就绪。
- **范围**：
  1. **`crates/rv-core`（Tier 0）**：定义全套 64-bit DSP 工作站配置契约（8 类 RBJ 滤波器最高 24 段 `PeqBandConfig`、A/B/Bypass 双槽 `DspWorkspaceSettings`、FIR 卷积器 `ConvolverConfig`、`CrossfeedPreset`、`HdcdMode`、`CdDeemphasisMode`、`ActiveUpsampleMode`、`LoudnessNormMode`）与音频鉴伪体检报告契约（`ForensicsVerdict`、`TrackForensicsReport`，涵盖 24/32-bit 逐位活性直方图、高频截止斜率、MDCT 时频空洞率、超声包络相干度、`Official DR14`、`ITU-R BS.1770-4 LUFS / 4x dBTP` 与 `MD5` 校验），并扩展 `SignalPathSnapshot` v3（含 DSP 各级激活节点与实时削波报警状态）。
  2. **`crates/rv-dsp`（Tier 1）**：基于工作区现成 `realfft 3.5.1`（零新增外部 FFT 依赖）实现零堆分配 **均匀分区快速 FFT 脉冲卷积器（`FirConvolver`）**、**24 段全 8 类 RBJ `f64` 参数均衡器（`PeqBank` + 解析频响曲线与自动防削波 Preamp 计算 + `AutoEQ .txt` 解析器）**、纯安全 Rust **`bs2b` 耳机交叉馈送（`CrossfeedStage`）**、**`HDCD 20-bit` 状态机与 `50/15 µs` CD 去加重（`HdcdDeemphasisStage`）**、**纯安全 Rust `ITU-R BS.1770-4 (EBU R128 + 4x True Peak)` 与 `Official DR14` 响度动态计量器**，以及**单遍流式音频鉴伪分析核（`AudioForensicsAccumulator`）**。
  3. **`crates/rv-codec`（Tier 1）与 `crates/rv-db`（Tier 1）**：`rv-codec` 增加无损流（FLAC `STREAMINFO` / WavPack `ID_MD5_CHECKSUM`）解码期流式原始音频 `MD5` 完整性核验；`rv-db` 新增 `track_forensics` 持久化缓存表与 `LibraryRepository` 读写聚合接口（严格遵守 Decision #28 SQL 归属原则）。
  4. **`crates/rv-audio`（Tier 2）与 `crates/rv-media`（Tier 2）**：`rv-audio` 按实时特性落地 **Feeder 预读级（HDCD/去加重 + `.wav` IR 自动重采样与快速 FFT 卷积 + 主动 `2x/4x` 整数倍升频）+ Callback 回调级（`<10 ms` 零延迟响度余量、声道平衡/反相、`bs2b` Crossfeed、24 段 PEQ、A/B/Bypass 平滑切换与实时削波检测）** 双级 64-bit 管线，扩展 `AudioTap` 新增 `TapPoint::PreDsp` 支持 **Pre-DSP / Post-DSP 实时频谱叠加**，并与 `ExclusiveBitPerfect` 源码锁智能联动；`rv-media` 新增可取消的多线程批量体检执行器 `forensics_runner.rs`（支持缓存命中跳过与可选导入后后台静默体检）。
  5. **`crates/rv-ai`（Tier 2）与 `crates/rv-app`（Tier 3）**：新增 4 个 AI 原生工具（`analyze_audio_forensics`、`compare_track_masterings`、`get_dsp_chain`、`apply_dsp_preset`）与 2 个内置专业技能（`assets/skills/audio-forensics` 防误杀老录音鉴伪指南、`assets/skills/headphone-eq-tuning` 声学频段与安全防削波调音指南）；`rv-app` 提供完整窄接口与后台体检任务队列。
  6. **新增两个内置工作台模块（Tier 6）与 UI 集成（Tier 7）**：
     - **`crates/plugins/dsp`（`rv-plugin-dsp`，「DSP 调音台」`CanvasBlock`）**：对标 `Roon MUSE + FabFilter Pro-Q`，提供 `A / B / Bypass` 盲听顶栏、实时削波红灯（Clipping Indicator）、`20 Hz – 20 kHz` 交互式频响曲线画布（底层叠加实时 `Pre-DSP / Post-DSP` RTA 频谱阴影）、AutoEQ `.txt` 导入、`.wav` IR 脉冲加载、Crossfeed、HDCD/去加重、R128 响度与主动 `2x/4x` 升频，以及一键唤起 AI 调音助手。
     - **`crates/plugins/forensics`（`rv-plugin-forensics`，「音频鉴伪与母带体检」`CanvasBlock` + 曲目右键菜单）**：对标并超越 `XiVero MusicScope + LAC + DR Meter`，提供批量体检筛选表格、**24/32-bit `Bit-Monitor` 逐位翻转活性条形图**、高频滚降功率谱曲线、**一键跳入内置频谱图（`spectrogram.track`）同屏 A/B 肉眼复核**，以及**一键交由 AI 深度解读 / 多版本留存比选**。

---

## 1. 为什么做与行业横向标杆定位（Intent & Industry Benchmark）

完成项目 1/3 与 2/3 后，Reelvox 已具备纯安全 Rust 解耦编解码与桌面三端硬件独占 Bit-Perfect / DSD / SACD 原盘直通能力。要真正成为「新时代开箱即用、内置 AI 的桌面级 foobar2000 终极替代品」，还必须补齐发烧友日常最高频使用的两大痛点工具链——**母带级 64-bit 调音台**与**真假无损/动态母带体检仪**。

通过横向对标行业标杆软件，我们将各家精髓融合进同一套纯安全 Rust 架构，同时消灭它们各自的致命短板：

1. **DSP 工作站对标 `Roon MUSE` + `FabFilter Pro-Q` + `CamillaDSP` + `foobar2000`**：
   - 吸收 **Roon MUSE** 的 64-bit `f64` Headroom 余量管理、实时削波红灯告警（Clipping Indicator）、Signal Path 透明节点展示与一键 A/B 盲听切换；
   - 吸收 **FabFilter Pro-Q** 的王牌交互——在 PEQ 频响曲线背景上实时叠绘 **`Pre-DSP` 与 `Post-DSP` RTA 频谱阴影**，哪里有齿音峰或驻波一眼可见；
   - 吸收 **CamillaDSP** 的**均匀分区快速 FFT 卷积（UPOLS）** + IR 自动采样率对齐（彻底解决 `foo_convolver` 采样率不匹配导致音乐变调、长房间 IR 引发回调爆音的问题）；
   - 吸收 **foobar2000 (`foo_hdcd` / `foo_dsp_deemph` / `bs2b`)** 与 **HQPlayer** 的甜点能力——补齐 Roon 缺失的 `HDCD 20-bit` 动态还原、早期 CD `50/15 µs` 去加重及可选 `2x / 4x` 整数倍主动升频。
2. **音频鉴伪显微镜对标 `XiVero MusicScope` + `Lossless Audio Checker (LAC)` + `Spek` + `DR Meter`**：
   - 复活已绝版传奇软件 **XiVero MusicScope** 的 **`Bit-Monitor`（MSB→LSB 24/32-bit 逐位活性直方图）**，一秒看穿频谱图完全无法察觉的“16-bit 塞进 24-bit 补 8 个零”伪母带；
   - 克服 `auCDtect` 不支持 Hi-Res、`Fakin' The Funk / LAC` 单一截止频率阈值**既漏检现代高码率 `Opus 160k+ / Apple AAC 256k`（可达 `20–20.5 kHz`）转压、又误杀 60–80 年代模拟磁带/黑胶/独奏钢琴老录音**的顽疾：采用**「高频砖墙陡降斜率 + `15–21 kHz` 时频 MDCT 能量空洞率 + `>22.05 kHz` 超声与基带包络互相关度」**三维客观复合算法；
   - 单遍解码同步算出 `Official DR14`、`EBU R128 LUFS / 4x 真峰值 dBTP`、削波计数与 `FLAC / WavPack MD5` 完整性，持久化存入 SQLite，并提供**一键送入内置频谱图（`rv-plugin-spectrogram`）同屏肉眼终审**与 **AI 结合年代/编制的防误杀解读及同曲多版本比选**。

---

## 2. 目标、非目标与反目标（Goals, Non-Goals & Anti-Goals）

### Goals
1. **端到端 64-bit `f64` 8 级可开关专业 DSP 管线（默认全部 Bypass 零音染）**：
   - **Stage 1（解码还原级）**：纯安全 Rust `HDCD` 16-bit LSB 隐写命令解码（Peak Extend + Low-Level Gain 扩展，默认 `Off`，可选 `AutoExpand`）与早期 CD `50/15 µs` 双二阶去加重（`Off / AutoTag / ForceOn`）。
   - **Stage 2（声学脉冲卷积级）**：基于 `realfft 3.5.1` 的 64-bit 均匀分区重叠保留/相加快速 FFT 卷积器 `FirConvolver`，支持单声道、立体声及 True-Stereo 4 通道 `.wav`（及 `.flac/.aiff`，经 `rv-codec` 解码加载）脉冲响应（最高 `524,288` 帧 ≈ 48kHz 下 10.9 秒房间混响校准 IR），采样率不匹配时自动经 `MasteringResampler` 离线重采样 IR，内置 RMS 能量自动归一化与干湿比（`0–100%`）。
   - **Stage 3（响度与防削波余量级）**：支持 `ReplayGain` 标签及 `track_forensics` 已缓存的 `EBU R128 Integrated LUFS` 响度归一，配可调 `Headroom (-24.0 ~ 0.0 dB)`。
   - **Stage 4（声道与耳机空间级）**：立体声左右平衡（`-100..=+100`）、极性反相（Polarity Invert）、单声道折叠（Mono Fold），以及纯安全 Rust **`bs2b` 耳机交叉馈送**（`Default 700Hz/4.5dB`、`Chu Moy 700Hz/6.0dB`、`Jan Meier 650Hz/9.5dB` 与自定义参数）。
   - **Stage 5（24 段全类型参数均衡级 `PeqBank`）**：支持全部 8 类 RBJ `f64` 双二阶滤波器（`Peaking / LowShelf / HighShelf / LowPass / HighPass / Notch / BandPass / AllPass`）、最多 `24` 段、每段可选 `L+R 联动 / 仅左声道 / 仅右声道`、离线计算精确复数传递函数幅频响应曲线与自动防削波负向 `Preamp`，原生解析导入 **AutoEQ (`ParametricEQ.txt` & `GraphicEQ.txt`)**。
   - **Stage 6（参考级重采样与主动升频级）**：在现有设备匹配重采样基础上，新增工作区全局 `ActiveUpsampleMode`（`Off / Integer2x / Integer4x`：在 `Exclusive` 独占模式下主动将物理 DAC 时钟推高至 `2x` 或 `4x` 整数倍频并受声卡硬件上限钳制；在 `Shared` 共享模式下跟随系统混音器固定采样率并在 UI 提示需开启独占模式以驱动硬件倍频），配合既有三种滤波器相位（线性相位 / 最小相位 / 慢滚降）。
   - **Stage 7–8（真峰值保护、削波监测与 Dither 量化级）**：实时统计输出超满度采样/过载事件点亮削波红灯，可选软限幅防破音（`prevent_clipping`）与末端 `TPDF / Shibata` 抖动；同时在 `AudioTap` 新增 `TapPoint::PreDsp` 实现零漂移 `Pre-DSP / Post-DSP` 实时频谱同屏对比。
   - **与 `Bit-Perfect` 源码锁智能联动、`A / B / Bypass` 盲听及离线转码烘焙**：默认 `Bypass`（或当前槽无任何激活模块）时不改变任何既有 Bit-Perfect / DoP / MQA 直通行为；当用户在 `Shared` 或常规 `Exclusive` 模式启用非空 DSP 槽时，**主动 64-bit DSP 优先级高于 DSD 直通与 `mqa_passthrough`**（DSD 自动经 64-bit FIR 转宽带 `f64` 处理，MQA 解锁比特直通进入 64-bit DSP）；仅当用户显式开启强制 `ExclusiveBitPerfect` 时保持源码锁并在 `DSP 调音台` 顶部提供一键切至 `Exclusive (64-bit DSP)` 的快捷按钮。同时在批量转码 `TranscodeMasteringOptions` 新增 `bake_active_dsp: bool`（默认 `false`），允许用户在导出车载/便携文件时一键将当前激活的 64-bit DSP 调音链（HDCD/去加重/卷积/Crossfeed/PEQ）烘焙进目标音频。
2. **单遍解码全指标音频鉴伪与 SQLite 终身缓存（`rv-dsp::forensics` + `rv-db` + `rv-media`）**：
   - 直接读取 `rv-codec` 未经任何播放器音量或 DSP 染指的原始位深流，单遍扫描同时产出：
     1. **`Bit-Monitor` 位深诊断**：`16/24/32-bit` 容器位深 vs 真实活跃位深（`effective_bit_depth`）、MSB→LSB 32 槽逐位翻转活性千分比、低位恒零位数（精准抓出 16-bit 补 8 个零伪装 24-bit）、HDCD 隐写包计数；
     2. **真假无损与伪 Hi-Res 频谱诊断**：有效带宽截止频率（Hz）、截止断崖斜率（`dB/kHz`）、`15–21 kHz` 时频 MDCT 空洞稀疏率（识破高码率 MP3/AAC/Opus 转压）、`>22.05 kHz` 超声与基带包络相关性（识破 44.1k 升频 96/192k 垫白噪）及 64 点功率谱包络曲线；
     3. **母带响度与动态诊断**：`ITU-R BS.1770-4 Integrated LUFS`、`LRA`、`Sample Peak dBFS`、`4x 过采样 True Peak dBTP`、削波采样数、采样间过载（ISP）计数与 `Official DR14` 动态评分；
     4. **无损校验和诊断**：FLAC `STREAMINFO` 原始 PCM `MD5` 与 WavPack `ID_MD5_CHECKSUM` 逐字节核验。
   - 结果按 `track_id` + `(file_size, file_mtime)` 缓存至 `rv-db` 的 `track_forensics` 表；默认按需批量运行，并在 `Settings → General` 提供可选开关 `auto_forensics_on_import`（默认 `false`）。
3. **两大内置工作台模块（`rv-plugin-dsp` & `rv-plugin-forensics`）与 AI 双向副驾（`rv-ai`）**：
   - 编译内置 `rv-plugin-dsp`（`CanvasBlock`）与 `rv-plugin-forensics`（`CanvasBlock` + 曲目右键菜单 `Analyze → Audio Forensics & Mastering Audit`），支持一键从体检行唤起 `spectrogram.track` 做频谱图同屏 A/B 复核，以及一键带上下文唤起 `chat` 让 AI 深度解读或辅助耳机调音。
   - `rv-ai` 新增 `analyze_audio_forensics`、`compare_track_masterings`、`get_dsp_chain`、`apply_dsp_preset` 4 个工具及 `audio-forensics`、`headphone-eq-tuning` 2 个内置技能，AI 应用 EQ 时强制自动备份上一版到 `Slot B` 并计算防削波负向 `Preamp`。

### Non-Goals（明确不做）
- **挂载外部第三方二进制 `VST2 / VST3 / AudioUnit (.component) / LV2 / CLAP` 插件**：加载外部原生二进制音频插件必须打破 `#![forbid(unsafe_code)]` 并引入不可控的第三方内存崩溃与跨平台不兼容风险（违背 Decision #8 与 #33）。所有核心发烧 DSP 100% 纯安全 Rust 内置。
- **系统全局虚拟声卡驱动注入（如接管浏览器/游戏系统声音）**：Reelvox 的 DSP 专用于应用内高保真音乐回放与转码，不安装内核 kext / 虚拟音频驱动。
- **在常规曲库目录扫描（`scan_roots`）期间默认强制全盘解码跑体检**：`scan_roots` 必须保持元数据级秒扫速度；全音频解码体检仅在用户主动触发体检、AI 工具请求、或用户显式开启「导入新音乐后后台自动体检」时在低优先级后台队列运行。

### Anti-Goals（即使能跑也算失败）
- 在 `RtOutput::render` 硬件回调中执行 FFT 内存分配、文件读取、锁竞争，或将未分区的大点数卷积塞入回调引发 XRUN 爆音（`assert_no_alloc` 必须覆盖全部回调级 DSP 算子）。
- AI 调音副驾下发 `+8 dB` 低频增益却不自动设置负向 `Preamp`，导致用户耳机瞬间数字削波破音。
- 单凭“高频在 `17–19 kHz` 滚降”就把 1960 年代模拟磁带爵士录音或纯独奏钢琴曲武断标红为“100% 假无损”（客观判定必须要求**陡峭砖墙斜率或 MDCT 时频空洞特征**同时满足才标 `SuspectLossyTranscode`，缓坡自然滚降必须保持 `VerifiedLossless` 并在详情与 AI 技能中说明自然滚降特征）。
- `rv-plugin-forensics` 或 `rv-plugin-dsp` 直接依赖 `rv-plugin-spectrogram` / `rv-plugin-chat`（违反 `AGENTS.md §2` 插件互相隔离红线——所有跨插件调用必须且只能走 `PluginHost::run_plugin_command`）。
- 在 `rv-db` 之外的 `rv-app` 或 `rv-ui` 手写 SQL 操作 `track_forensics` 表（违反 Decision #28），或任何 UI `.rs` 文件非测试代码超过 `1200` 行。

---

## 3. 仓库约束（Constraints）

1. **零新增 `unsafe` 与零高危外部依赖（`AGENTS.md §2`, `deny.toml`）**：
   - `crates/plugins/dsp` 与 `crates/plugins/forensics` 均声明 `#![forbid(unsafe_code)]`、`[lints] workspace = true`、`license.workspace = true` 及 `test-support` feature。
   - `crates/rv-dsp` 直接把已在 `Cargo.lock` 中的纯安全 Rust `realfft = "3.5.1"` 与 `rustfft = "6.4.1"` 提升至 `[workspace.dependencies]` 供 `FirConvolver` 与 `AudioForensicsAccumulator` 复用；`crates/rv-codec` 直接复用已在 `Cargo.lock` 中的 `md-5 = "0.10"` 做 FLAC/WavPack 原始流 MD5 校验——**零新增第三方构建脚本（`build.rs`）**，`deny.toml` 保持 100% 绿灯。
2. **数据库迁移与 SQL 收口（Decision #28）**：
   - `track_forensics` 表 DDL 加入 `crates/rv-db/src/migrations.rs` 的 `CORE_TABLES_DDL` 与 `LIBRARY_INDEXES_DDL`（幂等 `CREATE TABLE IF NOT EXISTS` + 递增 `CURRENT_SCHEMA_VERSION`），所有针对 `track_forensics` 的 CRUD 与工作列表统计查询全部封装在 `crates/rv-db/src/forensics_repo.rs` 的 `LibraryRepository` 方法中。
3. **UI 原语与 `rem` 缩放铁律（`ui-component-primitives`）**：
   - 所有卡片、分段页签、开关、滑块、折叠框、弹窗、警告条与徽章 100% 使用 `rv-ui-kit` 组件（`SurfaceCard`、`MonoSegmentedTabs`、`MonoButton`、`MonoSwitch`、`TrackSlider`、`Disclosure`、`FieldRow`、`AlertBanner`、`StatusBadge`、`BlockSettingsPopover`）；PEQ 频响画布与 `Bit-Monitor` 条形图属于纯数据可视化画布，严格使用 `MonoTheme` 语义色令牌与 `metrics::app_rem_size(cx)` 缩放字号，绝不手写硬编码颜色或阴影。

---

## 4. 方案比较（Approaches）

| 维度 | 候选方案 | 取舍权衡 | 结论 |
| :--- | :--- | :--- | :--- |
| **DSP 实时管线与鉴伪/AI 整体架构** | **方案 A：Feeder/Callback 双级零分配 64-bit DSP 链 + `rv-dsp` 单遍纯算法鉴伪核 + `rv-db` `track_forensics` 缓存 + 双内置工作台插件与 AI 双向桥接** | 长脉冲快速 FFT 卷积与 HDCD/升频在 Feeder 线程宽裕执行不卡硬件回调，PEQ/Crossfeed/响度/A-B 切换在回调线程 `<10 ms` 零延迟丝滑响应；单遍解码算齐 MusicScope + LAC + DR + R128 + MD5 并终身缓存；离线手动工作台与 AI 副驾双全 | **用户已确认选定** |
| | 方案 B：将长脉冲 FIR 卷积硬塞进硬件回调单线程 + 体检结果仅驻留内存不建表 | 省去双级分工与数据库表，但数万 tap 房间 IR 在 64–128 帧小回调窗口极易引发 CPU 尖峰爆音，且大曲库每次查看或 AI 多版本比选都需重复全盘解码 | 放弃 |
| | 方案 C：回放 DSP 与响度/体检外包给 FFmpeg Sidecar 滤镜子进程 | 每次拖动 EQ 滑块或切 A/B 都要重起子进程断流，破坏原生信号链与 True Gapless，且 FFmpeg 无法提供 MDCT 空洞、超声相关性、24-bit 逐位直方图与 Official DR14 | 放弃 |

---

## 5. 用户已拍板的决策与设计裁量

### 5.1 用户明确确认的事项
1. **界面呈现形态（方案 1）**：新增编译内置的 **`DSP 调音台`（`rv-plugin-dsp`）** 与 **`音频鉴伪与母带体检`（`rv-plugin-forensics`）** 两个工作台模块，既可完全脱离 AI 作为专业本地桌面工具独立使用，又与 AI 聊天助手双向实时联动。
2. **工程架构与专业对标增强（方案 A + 横向对比 4 大标杆特性）**：
   - 对标 `FabFilter Pro-Q` + `Roon MUSE`：PEQ 曲线底层叠加实时 `Pre-DSP / Post-DSP` RTA 频谱阴影 + 实时削波红灯指示器 + 可选 `Off / 2x / 4x` 主动整数倍升频；
   - 对标 `XiVero MusicScope`：内置 MSB→LSB 24/32-bit `Bit-Monitor` 逐位翻转活性直方图；
   - 超越 `LAC / Fakin' The Funk`：结合砖墙截止斜率、`15–21 kHz` MDCT 时频空洞率与 `>22.05 kHz` 超声包络相关性；
   - 工作流闭环：体检列表支持一键跳转内置 `spectrogram.track` 同屏 A/B 肉眼复核；AI 调音强制自动施加防削波负向 `Preamp` 并将旧配置备份进 `Slot B`；常规扫描不强跑全盘体检（按需批量 + SQLite 缓存 + 可选导入后后台自动体检开关）。

### 5.2 设计裁量（Builder's Calls，显式标注 `[设计裁量]`）
1. **[设计裁量] 均匀分区快速 FFT 卷积（UPOLS）参数与超长 IR 内存上界**：
   - `FirConvolver` 采用固定分区长度 `B = 1024` 帧（FFT 长度 `2B = 2048` 实数点），在 `VoiceFeeder` 预读线程运行，预留约 `500 ms` `rtrb` 环缓冲吸收块抖动。
   - 单条脉冲文件上限设为 **`524,288` 采样帧**（`48 kHz` 下约 `10.9 秒`、`192 kHz` 下约 `2.7 秒`，足以覆盖所有耳机线性相位 IR 与 REW/Dirac 房间声学校正 IR，同时防止用户误选一首 500 MB 整轨音乐文件当 IR 撑爆内存；超出上限时返回清晰的 `DspError::ImpulseResponseTooLong` 错误提示）。
   - 声道拓扑自适应：`1ch` IR 同时卷积所有输出声道；`2ch` IR 对应立体声 `L→L, R→R`；`4ch` True-Stereo IR 按工业标准 `[L→L, L→R, R→L, R→R]` 矩阵交叉卷积（非常适合顶级音响空间双耳仿真 BRIR！）。
2. **[设计裁量] 假无损三维复合判据的防误杀保守阈值**：
   - 仅当满足以下强客观证据时才标为非 `VerifiedLossless`：
     - **`CorruptedStream`**：解码中途报错，或 FLAC/WavPack 内嵌非零 MD5 与实测原始流 MD5 不一致；
     - **`SuspectLossyTranscode`**：采样率 `>= 44.1 kHz` 且满足 **① 陡峭砖墙断崖**（在 `15.0 ~ 20.6 kHz` 存在截止频点，上方 `1.5 kHz` 带内功率骤降 `>= 38 dB` 且斜率陡于 `-28 dB/kHz`）**且排除 `21.5 kHz+` 正常奈奎斯特抗混叠滤波**，**或者 ② 高频 MDCT 空洞稀疏特征显著**（基带能量活跃帧中，`15.5 ~ 20.0 kHz` 子带出现突发性零能量空洞帧占比 `mdct_hole_ratio_permille >= 320‰`）；而对于斜率平缓（如 `-6 ~ -15 dB/kHz`）的老模拟磁带、黑胶或独奏乐器，保持 `VerifiedLossless` 并附带客观带宽提示；
     - **`SuspectUpsampledHiRes`**：采样率 `>= 88.2 kHz` 的 PCM 文件，在 `15 ~ 21 kHz` 已有明显砖墙截断，或超声频段（`24 kHz ~ min(Nyquist * 0.9, 48 kHz)`）存在底噪但与 `10 ~ 20 kHz` 音乐包络的帧级皮尔逊相关系数 `< 0.08`（平稳人工垫噪或镜像混叠）；
     - **`PaddedBitDepth`**：声明位深 `>= 24-bit` 的整型无损文件（FLAC/WAV/AIFF/ALAC/WavPack），全曲有效采样（非纯数字静音帧）最低连续 `>= 6` 个 LSB 比特翻转率为 `0`（例如 16-bit 补 8 个零 `effective_bit_depth == 16`）。
3. **[设计裁量] 跨插件唤起 AI 对话与频谱图的零耦合协议**：
   - `rv-plugin-chat` 在 `ChatEntry::plan_command` 新增公开命令 `"ask-prompt"`（接收 `Invocation.arg` 作为预填并聚焦/发送的提示词文本）；`rv-plugin-forensics` 与 `rv-plugin-dsp` 仅通过 `PluginHost::run_plugin_command("chat", "ask-prompt", ...)` 和 `PluginHost::run_plugin_command("spectrogram.track", "inspect", ...)` 联动，保持 Tier-6 插件间 100% 零直接依赖。
4. **[设计裁量] DSP 配置持久化、多采样率自适应与 `A / B / Bypass` 双速切换协议**：
   - `DspWorkspaceSettings` 存储在 `PlaybackSettings.dsp`（`#[serde(default)]` 向后兼容）。其中 `upsample_mode: ActiveUpsampleMode` 作为工作区全局输出时钟倍频策略置于 `DspWorkspaceSettings` 顶层（不在 `A / B` 盲听切换时改动物理 DAC 硬件采样率，彻底杜绝盲听切槽触发声卡继电器重锁！）。
   - `Slot A / Slot B / Bypass` 切换采用智能双路径：① 若仅回调级算子（`PEQ`、`Crossfeed`、响度余量、声道平衡/反相/单声道）发生变化（占 95%+ 调音对比场景），直接在 `RtOutput` 回调内做 `128` 帧（`< 3 ms`）无咔哒线性交叉过渡，零缓冲冲刷；② 若切换前后 Feeder 级算子（`ConvolverConfig`、`HdcdMode`、`CdDeemphasisMode`）存在差异，自动复用 `PlaybackControl::request_swap` 在当前播放帧位置原地热替换新 `rtrb` 环（约 `15–25 ms` 平滑衔接，不断开声卡流）；`TapPoint::PreDsp` 在 Feeder 级卷积前（无 Feeder DSP 时等价于回调入口）采样同步快照，确保对比卷积与 PEQ 前后的真实频谱变化。
5. **[设计裁量] 常规 `Exclusive` 模式下软件 DSP 与 `mqa_passthrough` / DSD 的优先级**：
   - 仅在 `OutputAccessMode::ExclusiveBitPerfect`（用户显式开启纯源码锁死）下挂起软件 DSP；在常规 `OutputAccessMode::Exclusive` 下，只要当前 `active_slot != Bypass` 且 `active_profile.has_any_active_stage() == true`，用户的软件 DSP 优先于 `mqa_passthrough` 与 DSD DoP/Native 直通（自动退出 `BitPerfectRaw` 进入 64-bit `f64` DSP 通路，并在 `Signal Path` 显示 `Enhanced 64-bit DSP`），确保点击调音台“切至硬件独占并启用 DSP”按钮在 MQA 与 DSD 曲目上同样立即生效。
6. **[设计裁量] 批量转码可选烘焙当前 DSP 链（`TranscodeMasteringOptions.bake_active_dsp`）**：
   - 为方便用户把耳机 AutoEQ / Crossfeed / HDCD 解码效果导出到不支持复杂 DSP 的车载音响或便携设备，`TranscodeMasteringOptions` 新增 `#[serde(default)] pub bake_active_dsp: bool`（默认 `false`），并在 `rv-plugin-transcode` 的「母带采样率与位深选项」折叠面板增加对应开关。开启时，`rv-media::transcoder::pipeline` 直接实例化 `rv-dsp` 共享的 `OfflineDspChain`（顺序执行当前激活槽的 `HDCD/去加重 → FirConvolver → Loudness/Headroom → Crossfeed/Balance → PeqBank`），再送入目标采样率重采样与 Dither 编码。
7. **[设计裁量] 整轨 CUE 镜像的合并单遍鉴伪与容器 `MD5` 校验**：
   - FLAC `STREAMINFO` 与 WavPack `ID_MD5_CHECKSUM` 覆盖整张母文件。`rv-media::forensics_runner` 在执行批量体检任务时按母文件 `path` 分组：当同一母文件下有多个 CUE 子轨（或整张 CUE 专辑）同时受检时，**只对母文件执行一次从头到尾的顺序流式解码**，一次校验整轨容器 `MD5` 并将校验结果同步赋给各子轨，同时按 `[cue_start_frame, cue_end_frame)` 将原始帧分发给各子轨独立的 `AudioForensicsAccumulator`（比逐轨重复打开寻道快数倍且支持完整 MD5 验损）；仅当用户单独抽检某 1 首 CUE 子轨切片时才做区间局部解码并将 `md5_valid` 置为 `None`。
8. **[设计裁量] `auto_forensics_on_import` 严格限定于显式导入路径（`import_library_paths`）**：
   - 开启 `Settings → General` 中的 `导入新音乐后后台自动体检`（默认关闭）时，仅对显式导入操作（文件/文件夹导入对话框、拖拽导入、AI `import_paths` 工具）新入库的 `track_id` 投递低并发（最多 `2` 工作线程）后台体检任务；常规曲库根目录扫描（`scan_roots`）始终保持纯元数据秒级扫描，绝不在首次挂载数万首曲库根目录时暗自占满磁盘与 CPU。

---

## 6. 详细技术架构设计

### 6.1 模块拓扑与双级实时信号流

```text
  [ rv-codec: S16 / S24 / S32 / F32 / F64 / Dsd1 ]
         │
         ▼  (VoiceFeeder 预读线程 — 宽裕块预算，零阻塞硬件回调)
  ┌─────────────────────────────────────────────────────────────────────┐
  │ 1. DSD→PCM (64-bit FIR, 仅在共享模式或开启软件 DSP 时将 DSD 转为宽带 f64)│
  │ 2. HdcdDeemphasisStage (HDCD 16-bit LSB 20-bit 扩展 + 50/15µs 去加重) │
  │ 3. ChannelMixer (ITU 5.1/7.1 下混或直通)                              │
  │ 4. FirConvolver (realfft f64 2048-pt 均匀分区快速卷积, IR 自动重采样缓存) │
  │ 5. MasteringResampler (匹配声卡采样率 + 可选 Integer 2x / 4x 主动升频)  │
  └──────────────────────────────┬──────────────────────────────────────┘
                                 │ lock-free rtrb::RingBuffer<f64>
                                 ▼  (RtOutput 硬件回调线程 — <10ms 跟手响应, assert_no_alloc)
  ┌─────────────────────────────────────────────────────────────────────┐
  │ 6. TapWriter::capture_pre_dsp (仅当挂载频谱监听租约时拷贝 PreDsp f32)    │
  │ 7. Active Slot Router (Slot A / Slot B / Bypass 128-frame 无咔哒交叉过渡)│
  │ 8. Loudness & Headroom (ReplayGain / EBU R128 + Preamp + Headroom)  │
  │ 9. Spatial & Balance (Stereo Balance / Polarity / Mono / bs2b 馈送) │
  │ 10. PeqBank (最高 24 段 8 类 RBJ f64 滤波器, L+R 联动或 L/R 独立分声道) │
  │ 11. Clipping Monitor & Limiter (原子计数超 0 dBFS 点亮红灯 + 防破音限幅) │
  │ 12. TapWriter::capture_post_dsp (PreFader / PostFader 实时频谱与电平) │
  │ 13. SmoothedGainF64 (主音量) ──► DitherQuantizer (TPDF / Shibata)   │
  └─────────────────────────────────────────────────────────────────────┘
```

### 6.2 `crates/rv-core` 契约设计（`dsp.rs` & `forensics.rs`）

1. **`crates/rv-core/src/dsp.rs`**：
   - `MAX_PEQ_BANDS: usize = 24`
   - `PeqFilterKind`: `Peaking | LowShelf | HighShelf | LowPass | HighPass | Notch | BandPass | AllPass`
   - `PeqChannelTarget`: `StereoLinked | LeftOnly | RightOnly`
   - `PeqBandConfig`: `{ enabled: bool, kind: PeqFilterKind, freq_hz: f64, gain_db: f64, q: f64, channel: PeqChannelTarget }`
   - `CrossfeedPreset`: `Off | DefaultBs2b | ChuMoy | JanMeier | Custom { cutoff_hz: u16, feed_tenths_db: u8 }`
   - `HdcdMode`: `Off | AutoExpand`；`CdDeemphasisMode`: `Off | AutoTag | ForceOn`
   - `ActiveUpsampleMode`: `Off | Integer2x | Integer4x`
   - `LoudnessNormMode`: `Off | Track | Album | EbuR128Target { target_lufs_tenths: i16 }`（默认 `-180` = `-18.0 LUFS`）
   - `ConvolverConfig`: `{ enabled: bool, ir_path: Option<String>, mix_percent: u8, auto_normalize: bool, gain_trim_db: f64 }`
   - `DspChainProfile`（包含 `HDCD/去加重`、`ConvolverConfig`、`Loudness/Headroom`、`Crossfeed/Balance/Polarity/Mono`、`24 段 PEQ`；含 `pub fn has_any_active_stage(&self) -> bool`，仅当至少一个模块开启且非恒等参数时返回 `true`）
   - `DspSlotSelection`: `SlotA | SlotB | Bypass`（默认 `Bypass`）
   - `DspWorkspaceSettings`: `{ active_slot: DspSlotSelection, upsample_mode: ActiveUpsampleMode, slot_a: DspChainProfile, slot_b: DspChainProfile, presets: Vec<DspChainProfile> }`
   - `TranscodeMasteringOptions.bake_active_dsp: bool`（`#[serde(default)]` 默认 `false`）
2. **`crates/rv-core/src/forensics.rs`**：
   - `ForensicsVerdict`: `VerifiedLossless | SuspectLossyTranscode | SuspectUpsampledHiRes | PaddedBitDepth | CorruptedStream`
   - `ForensicsReasonCode`: `BrickwallCutoff | HighBandMdctHoles | UltrasonicNoiseUncorrelated | LowerBitsZeroPadded | Md5Mismatch | StreamDecodeError | SevereClipping | HdcdDetected | NaturalAnalogRolloff`
   - `TrackForensicsReport`（字段见 §2 Goal 2，带 `serde(rename_all = "camelCase")`）。

### 6.3 `crates/rv-dsp` 核心算法细则

1. **全 8 类 RBJ `f64` 参数均衡器与 AutoEQ 解析（`peq.rs` & `autoeq.rs`）**：
   - 按 Robert Bristow-Johnson 双精度公式在 `f64` 域计算 `(b0, b1, b2, a1, a2)` 归一化系数（Direct Form II Transposed 拓扑，沿用 `STEREO_TILE_FRAMES = 32` 与 `DENORMAL_FLUSH_THRESHOLD = 1e-20` 防次正规数陷阱）。
   - `evaluate_peq_response_db(bands: &[PeqBandConfig], sample_rate: f64, freqs_hz: &[f64]) -> Vec<(f64, f64)>`：利用精确复数评价 $H(z) = \frac{b_0 + b_1 z^{-1} + b_2 z^{-2}}{1 + a_1 z^{-1} + a_2 z^{-2}}$（其中 $z = e^{j 2\pi f / f_s}$）直接计算任意对数频点上的 `(left_db, right_db)` 总幅频响应，无需跑冲击 FFT，256 个频点耗时 `< 15 µs`！
   - `recommended_anti_clip_preamp_db(bands: &[PeqBandConfig], sample_rate: f64) -> f64`：取 `20 Hz .. Nyquist * 0.95` 上 L/R 最大正增益峰值 $\max(0, \max G_{\text{dB}}(f))$ 的相反数并留 `0.2 dB` 安全余量（即 $-\max G - 0.2\text{ dB}$，当无正增益时为 `0.0 dB`）。
   - `parse_autoeq_text(input: &str) -> Result<AutoEqImport, DspError>`：兼容 AutoEQ / Peace / Equalizer APO 标准文本（`Preamp: -6.3 dB`、`Filter 1: ON PK Fc 105 Hz Gain 5.5 dB Q 0.71`、`LSC/LS`、`HSC/HS`、`LP/LPQ`、`HP/HPQ`、`NO`、`BP`、`AP`，以及 `GraphicEQ: 20 -2.1; 25 -1.8; ...` 自动拟合成平滑参量段或最小二乘搁架+峰谷段）。
2. **`bs2b` 耳机交叉馈送（`crossfeed.rs`）**：
   - 精确实现 Boris Mikhaylov `bs2b` 双滤波器模型：对每声道构造一阶低通交叉馈送支路 $H_{\text{cross}}(z)$（模拟绕头声影延迟与低频绕射）与直达声高频补偿搁架支路 $H_{\text{boost}}(z)$（保持总功率平坦不发闷），在任意采样率（`44.1 ~ 384 kHz`）下精确匹配 `Default (700Hz / 4.5dB)`、`Chu Moy (700Hz / 6.0dB)`、`Jan Meier (650Hz / 9.5dB)`。
3. **`HDCD 20-bit` 与 `50/15 µs` 去加重（`hdcd_deemph.rs`）**：
   - `HdcdDecoder`：仅对 `16-bit / 44.1 kHz` 源激活状态机，按 LFSR 伪随机同步序列扫描每声道 LSB 提取 8-bit/16-bit A/B/C 控制包（校验偶校验/取反校验防普通音频误触发！），平滑插值 `target_gain`（`0.0 ~ -7.5 dB` 低电平动态扩展）并对开启 `peak_extend` 的帧执行软饱和逆映射还原 `+6 dB` 瞬态峰值（整体带 `-6.0 dB` 基准对齐以留足 20-bit 峰值空间）。
   - `DeemphasisFilter`：对携带 `PRE_EMPHASIS` / `PREEMPHASIS` 标签（或用户强制开启）的早期 CD 曲目施加精确匹配的 `50 µs / 15 µs` 时间常数一阶搁架衰减（高频 `20 kHz` 衰减约 `-9.47 dB` 还原平直频响）。
4. **均匀分区快速 FFT 卷积器（`convolver.rs`）**：
   - 分区大小 `B = 1024` 帧，实数 FFT 长度 `N = 2048`（复数频点 `N/2 + 1 = 1025`）。初始化时将重采样/归一化后的 IR 切分为 $P = \lceil L_{\text{IR}} / B \rceil$ 个分区并预变换为频域复数权重 $H_p[k]$；运行期维护环形频域延迟线（FDL）$X_{m-p}[k]$，每凑满 `1024` 帧做一次正向 R2C FFT、频域乘累加 $\sum_{p=0}^{P-1} X_{m-p}[k] H_p[k]$ 与一次逆向 C2R IFFT，保留前 `1024` 有效线性卷积帧（Overlap-Save），**运行期零堆内存分配**。
5. **EBU R128 + Official DR14 + 三维频谱/比特鉴伪核（`loudness.rs` & `forensics.rs`）**：
   - `LoudnessAnalyzer`：双线性变换生成任意采样率下的 ITU-R BS.1770-4 K 加权级联二阶节，每 `100 ms` 步进统计 `400 ms` 窗口均方能量完成 `-70 LUFS` / `-10 LU` 双门限积分响度与 `LRA` 分布，并用 4 相 12-tap Sinc 多相插值计算 `4x` 过采样真峰值 `dBTP` 与采样间削波数（`> 1.0` 线性幅值）；同步按 `3.0 秒` 分块统计每声道前 20% 响亮块的二次方均值与次高峰值比值输出 `Official DR`。
   - `AudioForensicsAccumulator`：
     - **Bit-Monitor**：在 `SampleBuffer::{S16, S24, S32}` 进入浮点转换前，直接按原始整数补码字统计每一位（对齐至 32-bit 高位 MSB=0..31）相邻采样间的 `0↔1` 翻转次数，计算翻转千分比与尾部恒零位数 `zero_lsb_count`。
     - **Spectral & Ultrasonic**：使用 `4096` 点 Blackman-Harris 窗（50% 重叠）通过 `realfft` 累积全曲 Welch 平均功率谱（剔除低于 `-65 dBFS` 的静音头尾帧以免稀释高频能量！），同时逐帧记录：① 基带（`1–10 kHz`）活跃时高频（`15.5–20 kHz`）各 `500 Hz` 子带能量跌落超过 `-45 dB` 的 **MDCT 空洞帧比例**；② 当 `sample_rate >= 88_200` 时，逐帧记录 `10–20 kHz` 对数能量包络序列与 `24–40 kHz` 超声对数能量包络序列的在线协方差（Welford 在线皮尔逊相关系数，内存固定 `O(1)`！）。

### 6.4 `crates/rv-db`：`track_forensics` 持久化缓存表

在 `crates/rv-db/src/migrations.rs` 新增表（`CURRENT_SCHEMA_VERSION` 递增 1，老库平滑 `CREATE TABLE IF NOT EXISTS`）：
```sql
CREATE TABLE IF NOT EXISTS "track_forensics" (
  "track_id" INTEGER PRIMARY KEY NOT NULL REFERENCES "tracks"("id") ON DELETE CASCADE,
  "file_size" INTEGER NOT NULL,
  "file_mtime" INTEGER NOT NULL,
  "verdict" TEXT NOT NULL,
  "confidence_percent" INTEGER NOT NULL,
  "container_bit_depth" INTEGER,
  "effective_bit_depth" INTEGER,
  "effective_bandwidth_hz" INTEGER NOT NULL,
  "official_dr" INTEGER,
  "integrated_lufs" REAL,
  "true_peak_dbtp" REAL NOT NULL,
  "clipped_samples" INTEGER NOT NULL DEFAULT 0,
  "md5_valid" INTEGER,
  "report_json" TEXT NOT NULL,
  "analyzed_at" TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS "idx_track_forensics_verdict" ON "track_forensics"("verdict");
```
`LibraryRepository`（`crates/rv-db/src/forensics_repo.rs`）提供：`upsert_track_forensics`、`get_track_forensics`、`get_track_forensics_batch`、`list_worklist_forensics_overview`（统计已测曲目数、各 `verdict` 数量、平均 DR），并在 `respell_stored_paths` 合并重复曲目时自动随 `tracks` 外键/合并回调清理。

### 6.5 内置工作台插件与 `rv-ai` 双向协同

1. **`crates/plugins/dsp`（`rv-plugin-dsp`）**：
   - 模块 ID：`"dsp"`，入口 ID：`"dsp.studio"`（`SurfaceKind::CanvasBlock { default_span: (24, 18) }`，`PluginCategory::Tool`）。
   - 顶栏（Header）：
     - `A / B / 旁路 (Bypass)` 三态 `MonoSegmentedTabs` + `A→B 复制` 快捷按钮；
     - **实时削波指示器（Clipping Badge）**：正常显示 `Headroom OK`，一旦 `signal_path.clipping_detected == true` 变为醒目红色 `StatusBadge`（`BadgeVariant::Err`），点击可重置或一键套用推荐防削波 `Preamp`；
     - 预设选择器 + `导入 AutoEQ (.txt)` 按钮 + `AI 调音副驾` 按钮。
     - 若当前处于 `ExclusiveBitPerfect` 源码锁死模式，顶部显示 `AlertBanner`（`AlertTone::Warn`）提示“当前处于纯源码锁死模式，软件 DSP 已挂起”，配一键切换至 `硬件独占（启用 64-bit DSP）` 按钮。
   - 中部交互画布（PEQ & RTA Canvas）：
     - 绘制 `20 Hz – 20 kHz` 对数频率网格与 `-18 ~ +18 dB` 增益轴；
     - 持有 `AudioTapLease` 同时拉取 `TapPoint::PreDsp` 与 `TapPoint::PreFader`（Post-DSP），叠绘双层平滑 RTA 实时频谱阴影，上方绘制 L/R 合成解析频响曲线与各频段圆点控点（支持点击选中频段、滚轮调 Q 值、拖拽调频点与增益，以及键盘无障碍微调）。
   - 下部三页签控制区（`MonoSegmentedTabs`）：
     - **页签 1 `PEQ 参数均衡`**：全局 `Preamp` + `自动防削波 Preamp` 开关 + 频段列表（开关、8 类滤波器 `compact_select`、频点/增益/Q 输入或滑块、L+R/L/R 声道目标、增删频段）。
     - **页签 2 `卷积与耳机空间`**：FIR 卷积开关、选择 `.wav/.flac` IR 文件、IR 信息摘要（采样率/时长/声道）、干湿比滑块、自动归一化开关；右侧/下方为 `bs2b` 耳机 Crossfeed 预设与立体声平衡/反相/单声道控件。
     - **页签 3 `母带还原与响度`**：`EBU R128 / ReplayGain` 模式与 `Headroom` 滑块、`HDCD 20-bit` 自动扩展、`CD 去加重`、以及 `主动整数倍升频（Off / 2x / 4x）`。
2. **`crates/plugins/forensics`（`rv-plugin-forensics`）**：
   - 模块 ID：`"forensics"`，入口 ID：`"forensics.inspector"`（`SurfaceKind::CanvasBlock { default_span: (26, 18) }` + 曲目右键菜单 `Analyze` 分组 `"音频鉴伪与母带体检"`，选中曲目触发时自动把选中曲目加入分析列表并聚焦/打开面板）。
   - 顶部工具栏：分析进度条（`MonoProgress` + 取消按钮）、筛选胶囊（`全部` / `真无损` / `疑似假无损·伪升频` / `假 24-bit 补零` / `破音或损坏`）、`分析当前选中 / 整个列表` 与 `强制重测` 按钮。
   - 主体双栏/上下分栏：
     - **体检结果列表**：展示曲名、格式规格、真伪结论 `StatusBadge`、**有效位深（如 `16 / 24-bit` 标黄告警）**、`有效高频 (kHz)`、`DR`、`LUFS`、`真峰值 (dBTP)`、`MD5`。
     - **音频显微镜详情抽屉（选中任意已测曲目时展示）**：
       1. **`Bit-Monitor` 24/32-bit 逐位活性条形图**（MSB 1..24/32 垂直柱状图，活跃位高亮、恒零补齐位暗色标出，HDCD 隐写位特殊标记）；
       2. **高频功率谱滚降曲线**（标出检测到的截止频点、斜率与 MDCT 空洞率）；
       3. **操作栏**：**`在频谱图中查看 / A-B 对比`**（调用 `host.run_plugin_command("spectrogram.track", "inspect", ...)`）与 **`AI 深度解读`**（调用 `host.run_plugin_command("chat", "ask-prompt", ...)`）。
3. **`crates/rv-ai` 新增工具与内置技能**：
   - `tool_name.rs` 新增 4 个常量（`ANALYZE_AUDIO_FORENSICS`、`COMPARE_TRACK_MASTERINGS`、`GET_DSP_CHAIN`、`APPLY_DSP_PRESET`），其中 `APPLY_DSP_PRESET` 记入交互收据以便聊天界面清晰展示应用的调音摘要。
   - `LibraryToolMediaOps` 新增对应 4 个异步桥接方法由 `rv-app` 实现：
     - `apply_dsp_preset` 内部硬性执行安全守卫：自动将当前 `SlotA` 拷贝至 `SlotB`，若 `auto_preamp` 未显式关闭或存在正增益有削波风险，强制注入 `recommended_anti_clip_preamp_db`！
   - 新增编译内置技能 `assets/skills/audio-forensics/SKILL.md` 与 `assets/skills/headphone-eq-tuning/SKILL.md`。

---

## 7. 验证与测试门禁（Verification & Guardrails）

1. **DSP 数学精度与实时零分配单测（`rv-dsp`）**：
   - 验证全部 8 类 RBJ `f64` 滤波器在特征频点（中心频点、截止 `-3 dB` 点、搁架渐近线、`AllPass` 全频 `0.00 dB` 幅度响应）与解析传递函数误差 `< 0.01 dB`，且 `PeqBank::process_inplace_f64` 在 `assert_no_alloc` 下 100% 零分配。
   - 验证 `parse_autoeq_text` 准确解析真实 AutoEQ `ParametricEQ.txt` 与 `GraphicEQ.txt` 样本，且 `recommended_anti_clip_preamp_db` 覆盖最大正增益峰。
   - 验证 `FirConvolver`（`1ch`、`2ch`、`4ch` True-Stereo，长度跨越多个 `1024` 分区如 `8,192` tap）与直接时域参考卷积逐采样误差 `< 1e-11`（`f64` 机器精度级一致），且 `process_block` 在 `assert_no_alloc` 下零堆分配。
   - 验证 `HdcdDecoder` 对普通随机 16-bit 音乐零误触发，对合法 LFSR `peak_extend + low_level_gain` 测试流准确还原动态；验证 `CrossfeedStage` 低频互馈与高频补偿能量守恒。
   - 验证 `LoudnessAnalyzer` 在 EBU Tech 3341 标准正弦测试信号上的 `Integrated LUFS` 误差 `< ±0.1 LU`、`4x True Peak` 准确捕获 `+3.0 dBTP` 采样间过载（`+45°` 相位奈奎斯特半频测试波），`Official DR14` 与标准波峰因数一致。
2. **音频鉴伪真阳性与防误杀单测（`rv-dsp` & `rv-media`）**：
   - **真 24-bit Hi-Res 宽带信号** → 判定 `VerifiedLossless`（`effective_bit_depth == 24`）。
   - **假 24-bit（16-bit PCM 左移 8 位补零封装进 24-bit FLAC）** → 判定 `PaddedBitDepth`（`effective_bit_depth == 16`, `zero_lsb_count == 8`）。
   - **有损转压假无损（经 MP3 128k / 320k 或模拟 MDCT 时频挖洞 + `16k/19.5k` 砖墙低通后转回 FLAC）** → 判定 `SuspectLossyTranscode`。
   - **伪 Hi-Res（44.1k 信号升采样至 192k 并在 `>24 kHz` 注入不相关平稳高斯白噪）** → 判定 `SuspectUpsampledHiRes`（超声包络相关性趋近 `0`）。
   - **防误杀老模拟录音测试（`20 Hz – 22 kHz` 具有 `-9 dB/oct` 自然柔和滚降、无砖墙断崖、无 MDCT 空洞的模拟风格合成曲）** → **必须保持判定 `VerifiedLossless`**（带 `NaturalAnalogRolloff` 提示，绝不误判为假无损！）。
   - **篡改 FLAC 音频帧字节导致 `STREAMINFO` MD5 失配** → 判定 `CorruptedStream`（`md5_valid == Some(false)`）。
3. **回放互锁、AI 工具、GPUI 双插件与全仓门禁（`rv-audio`、`rv-ai`、`rv-ui`、`guardrails.sh`）**：
   - `rv-audio` 虚拟时钟测试：验证 `Slot A / Slot B / Bypass` 切换无爆音、开启 DSP 时 DSD 自动切 64-bit FIR → DSP 管线、`ExclusiveBitPerfect` 下 DSP 挂起保护、`TapPoint::PreDsp` 与 `TapPoint::PreFader` 反映 EQ 前后真实频谱差异、削波发生时 `clipping_detected` 置 `true`。
   - `rv-ai` 测试：验证 18 个内置工具与 9 个内置技能注册与输出上限（`cap_tests` / `parity_tests`），验证 `apply_dsp_preset` 强制备份 `Slot B` 并注入负向防削波 `Preamp`。
   - `rv-ui` 插件集成与离屏 GPU 测试：覆盖 `rv-plugin-dsp` 与 `rv-plugin-forensics` 在 `en-US`、`zh-Hans`、RTL `ar` 三语种下的交互、无障碍标签、跨插件唤起 `spectrogram.track` / `chat` 以及零文字重叠/裁切。
   - 全量门禁：`CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full` 必须 `exit 0`。
