# 04. 专业 DSP 调音工作站与音频鉴伪软件横向对比及算法选型

> **文档定位**：本文档完整保存项目 3/3 设计阶段对国内外标杆级 **Hi-Fi / 录音室 DSP 软件**（`Roon MUSE`、`HQPlayer`、`foobar2000`、`Equalizer APO + Peace`、`CamillaDSP`、`FabFilter Pro-Q`）与 **音频鉴伪 / 母带微观诊断软件**（`XiVero MusicScope`、`Lossless Audio Checker`、`auCDtect`、`Fakin' The Funk?`、`Spek / iZotope RX`、`MAAT DROffline / foo_dr_meter / foo_verifier`）的横向对比，以及 Reelvox 吸收各家精华形成的复合算法设计。
> **关联总索引**：[docs/hifi-audio/README.md](README.md)

---

## 一、专业 DSP 与调音工作站横向对比

| 评估维度 | **Roon (`MUSE`)** | **foobar2000 (+第三方组件)** | **HQPlayer Desktop** | **Equalizer APO + Peace / CamillaDSP** | **FabFilter Pro-Q (录音室 DAW)** | **Reelvox (`rv-dsp` + `rv-plugin-dsp`)** |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **内部运算精度** | 64-bit `f64` | 32-bit `f32` | 64 / 80-bit | `APO`: 32-bit `f32`<br>`CamillaDSP`: 64-bit `f64` | 64-bit `f64` | **端到端 64-bit `f64`** |
| **跨平台与集成形态** | 商业高价订阅、强绑定云账号 | 需手动搜集拼装第三方 `.fb2k-component`（大量老插件仅支持 Windows） | 商业高价独立升频器、无现代化大曲库与 AI | `APO` 仅限 Windows 系统驱动层；`CamillaDSP` 为纯后台/配置文件形态 | 商业 DAW VST3/AU 插件；播放器若开放外部 VST 极易因第三方 `unsafe` 崩溃 | **macOS / Win / Linux 原生 100% 纯安全 Rust 内置，零外部插件** |
| **参数均衡 (PEQ) & AutoEQ** | 20 段全类型 RBJ、内置 OPRA 耳机库，**但 EQ 曲线背景无实时频谱底图** | 默认仅图形 EQ，参量 EQ 插件界面陈旧 | 纯参数框/文本配置，无可视化曲线拖拽 | 定义了事实标准的 `AutoEQ ParametricEQ.txt` 语法，Win32 传统界面 | **行业交互标杆：交互式对数曲线底层叠加实时 Pre/Post RTA 频谱图** | **24 段全 8 类 RBJ（支持 L+R / L / R 独立）+ 一键导入 AutoEQ `.txt` + 曲线叠加实时 `PreDsp / PostDsp` RTA 频谱底图** |
| **FIR 脉冲卷积 (房间/耳机 IR)** | 支持 `.wav` 脉冲并自动重采样对齐采样率 | `foo_convolver` 遇曲目与 IR 采样率不一致时**不自动重采样导致变调**，长 IR 易卡顿 | 算力极强，但切换参数有 `1~3 秒` 缓冲延迟 | `CamillaDSP` 采用均匀分区快速 FFT 卷积（UPOLS），长房间 IR 低延迟零爆音 | 无（专注 IIR / 线性相位 EQ） | **基于 `realfft` 的 `1024` 帧均匀分区快速 FFT 卷积（支持 1ch/2ch/4ch True-Stereo，最高 `524,288` 帧）+ 2-槽 LRU 自动重采样对齐 IR** |
| **防削波保护 & 响度管理** | Headroom 余量 + **Signal Path 实时削波红灯告警（Clipping Indicator）** | `foo_r128norm` / ReplayGain，无统一实时削波灯 | 限幅告警 | 需用户手算负向 Preamp，正增益极易推爆破音 | 自动增益与输出峰值表 | **ITU-R BS.1770-4 EBU R128 / ReplayGain + 解析频响自动防削波负向 `Preamp` + 实时削波红灯指示器** |
| **复古母带还原 & 耳机空间** | 内置 `bs2b` Crossfeed；**不支持 `HDCD 20-bit` 解码与 CD 去加重** | `foo_hdcd` + `foo_dsp_deemph` + `foo_dsp_bs2b` 拼齐后最全 | 无 HDCD 解码 | 需手写复杂滤镜近似 | 无 | **全内置：`bs2b` 三预设/自定义 Crossfeed + LFSR `HDCD 20-bit` 动态扩展 + `50/15 µs` CD 去加重 + 独占 `2x/4x` 主动整数倍升频** |
| **转码离线烘焙（DSP Baking）** | 不支持（仅限实时回放） | 支持转码勾选加载当前 DSP | 独立离线工具 | 不支持文件导出 | 仅限 DAW 渲染导出 | **实时回放与批量转码同构共享 `OfflineDspChain`（转码面板一键勾选 `bake_active_dsp` 导出车载/便携调音文件）** |

---

## 二、专业音频鉴伪、母带微观诊断与动态体检软件横向对比

| 评估维度 | **Spek / iZotope RX** | **Lossless Audio Checker (`LAC`) / `auCDtect`** | **Fakin' The Funk?** | **XiVero `MusicScope` *(已停产传奇标杆)*** | **MAAT DROffline / `foo_dr_meter` + `foo_verifier`** | **Reelvox (`rv-dsp::forensics` + `rv-plugin-forensics`)** |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **有损转压“假无损”检测** | 纯靠人眼逐首看时频图，无法批量筛查数万首曲库 | **`auCDtect` 仅支持 `44.1kHz/16-bit` CD 规格**（遇 24/96+ Hi-Res 失效），且对电子乐/独奏钢琴误报率高；`LAC` 规则僵硬 | 批量扫描快，但单看截止频点对现代 **`Opus 160k+`（20kHz 满带宽）与 `Apple AAC 256k`（可达 20.5kHz）极易漏检** | 仅绘制高频频谱包络，无有损转压自动判定引擎 | 无频谱真伪分析能力 | **全采样率（44.1k~768k + DSD）通吃：砖墙陡降斜率 + `15.5~20 kHz` 时频 MDCT 能量空洞稀疏率（专抓高码率 AAC/Opus/MP3 V0 转压）** |
| **“伪 Hi-Res” 升频注水检测** | 需人眼经验辨别 `>22kHz` 是否为后期涂抹白噪声 | `LAC` 有基础超声能量阈值，易被人为混入微量高频白噪骗过 | 仅测截止频率，对加噪伪造 Hi-Res 易漏检 | 需人工观察超声能量曲线 | 无 | **`>22.05 kHz` 超声对数包络与 `10~20 kHz` 基带音乐包络在线皮尔逊互相关度分析（精准识破 44.1k 硬拉 192k 垫白噪）** |
| **“假 24-bit” 低位补零检测** | **频谱图完全无法察觉**（16-bit 左移 8 位补 0 的频谱与原文件一致） | `LAC` 仅报一行 `"Upscaled bit"` 文字，看不到具体位分布 | 无逐比特位分析 | **标志性王牌 `Bit-Monitor`：MSB→LSB 24/32 位每一比特翻转活性垂直柱状图** | 无 | **完整复刻 `Bit-Monitor` 24/32-bit 逐位活性条形图（一眼看清真 24-bit、16-bit 补 8 个零、20-bit 母带与第 16 位 HDCD 隐写码）** |
| **动态压缩 / 破音 / 完整性校验** | 无 DR / LUFS / MD5 | 无 DR / LUFS / MD5 | 仅基础削波计数 | **一屏集成 EBU R128 `LUFS / LRA / 4x dBTP` + `Official DR` + 采样间过载计数** | 专注 `DR1~20` 与 FLAC `MD5` 帧验损，但与频谱鉴伪软件完全割裂 | **单遍解码一次算齐：`Official DR14` + `BS.1770-4 LUFS / 4x dBTP` + 削波/ISP 计数 + FLAC/WavPack 原始流 `MD5` 校验（含整轨 CUE 单遍验损）** |
| **大曲库工作流闭环 & 智能防误杀** | 单文件手动拖入，无曲库记忆 | 每次重扫无数据库持久化，老模拟录音误杀率高 | Windows 闭源共享软件 | 公司已停业停更，仅支持单文件加载 | 需在 3~4 个独立软件间反复拖文件，无多版本横向比选 | **SQLite `track_forensics` 终身缓存 + 一键唤起内置 `spectrogram.track` 同屏 A/B 肉眼终审 + AI 结合录音年代/乐器编制防误杀解读与同曲多版本留存推荐** |

---

## 三、从行业对标沉淀到代码的四项核心算法与安全准则

1. **三维复合客观判据，坚决防止误杀 60–80 年代模拟母带与独奏录音**（[../../crates/rv-dsp/src/forensics.rs](../../crates/rv-dsp/src/forensics.rs)）：
   - 老黑胶转录、模拟开盘带母带、柔音钢琴独奏的高频往往从 `13~15 kHz` 开始以 `-6 ~ -15 dB/oct` 自然平缓滚降，既没有数字有损编码器的垂直抗混叠断崖，也没有帧级 MDCT 子带能量空洞。
   - 因此客观分类器严格规定：缓坡自然滚降**保持 `VerifiedLossless`** 并附带 `NaturalAnalogRolloff` 说明码；仅当同时检出 **① `15.0 ~ 20.6 kHz` 内 `1.5 kHz` 频宽骤降 `>= 38 dB`（斜率陡于 `-28 dB/kHz`）** 或 **② 基带活跃帧的高频子带 MDCT 空洞率 `>= 320‰`** 时才标为 `SuspectLossyTranscode`；同时通过内置技能 [../../assets/skills/audio-forensics/SKILL.md](../../assets/skills/audio-forensics/SKILL.md) 指导 AI 结合专辑年代与编制给出审慎诊断。
2. **Pre/Post 零漂移实时 RTA 频谱底图与双速 `A / B / Bypass` 切换**（[../../crates/rv-audio/src/tap.rs](../../crates/rv-audio/src/tap.rs)、[../../crates/plugins/dsp/src/lib.rs](../../crates/plugins/dsp/src/lib.rs)）：
   - `AudioTap` 在原有 `PreFader / PostFader` 之外新增 `TapPoint::PreDsp`（仅在有可视化租约挂载时在栈上拷贝固定块，零堆分配），使 `DSP 调音台` 能在同一时间基准下叠绘滤波前与滤波后的真实频谱差异。
   - `ActiveUpsampleMode` 置于工作区顶层与 A/B 槽解耦，保证盲听切换 `Slot A / Slot B / Bypass` 绝不触发物理声卡切频继电器咔哒声。
3. **AI 与 AutoEQ 调音的硬性防破音护栏**（[../../crates/rv-dsp/src/peq.rs](../../crates/rv-dsp/src/peq.rs)、[../../crates/rv-app/src/dsp_ops.rs](../../crates/rv-app/src/dsp_ops.rs)）：
   - 任何通过 AI `apply_dsp_preset` 工具或开启 `auto_preamp` 应用的多段均衡曲线，都会在 `20 Hz .. 0.95 × Nyquist` 的 256 个对数频点上精确评估复数合成传递函数峰值 $\max G_{\text{dB}}(f)$，强制注入 $-\max(0, \max G) - 0.2\text{ dB}$ 负向防削波 `Preamp`，并在写入 `Slot A` 前自动将原配置备份进 `Slot B` 供一键对比或回退。
4. **零耦合跨插件工作流闭环**（[../../crates/plugins/forensics/src/lib.rs](../../crates/plugins/forensics/src/lib.rs)）：
   - `rv-plugin-forensics` 与 `rv-plugin-dsp` 严守 Tier-6 插件互相隔离红线，仅通过 `PluginHost::run_plugin_command` 一键唤起 `"spectrogram.track"`（`"inspect"` 同屏频谱比对）与 `"chat"`（`"ask-prompt"` AI 深度解读/耳机调音），在一个原生桌面工作台内无缝走完「批量初筛 → Bit-Monitor 微观透视 → Spek 级时频肉眼复核 → AI 多版本留存决策」全流程。
