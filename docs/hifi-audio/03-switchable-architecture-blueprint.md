# 03. 内置多后端可切换架构总蓝图（编解码・DSP・硬件直通解耦方案）

> **文档定位**：本文档完整保存立项阶段确立的 Reelvox Hi-Fi 顶层架构主张——**「编解码、64-bit DSP、声卡输出三层彻底解耦 + 编译期内置多套互补引擎供用户运行期按需切换（拒绝第三方动态插件加载）」**，包含架构拓扑图、状态机铁律、设置界面心智模型与三期落地路线。
> **关联总索引**：[docs/hifi-audio/README.md](README.md)

---

## 一、架构主张：为什么「内置多后端可切换」是最优工程解？

将编解码器、DSP 与输出驱动设计为**「编译期/安装包内置集成、运行期支持用户在设置页切换（不开放第三方 `.dll / .dylib / .so / .fb2k-component` 动态插件加载）」**，是兼顾音质上限、开箱体验与系统稳定性的黄金平衡点：

1. **从机制上强制倒逼架构彻底解耦**：
   只要规定解码器、编码器、DSP 算子、声卡输出后端均可在设置页动态切换，任何业务代码就绝不可能再把解码器、声卡固定采样率和 `f32` 缓冲绑死在一起，所有模块必须通过标准化的 Tier-0 / Tier-1 Trait 契约（`AudioDecoder`、`AudioStreamEncoder`、`AudioOutputDriver`）正交通信。
2. **以外部动态插件 `<20%` 的维护成本，收获 `95%` 的发烧灵活度**：
   不开放第三方二进制动态插件加载，意味着**零跨版本 ABI 兼容包袱、零外部不可信 `unsafe` 指针注入主进程引发崩溃或实时线程死锁的风险**（100% 契合 [../project-decisions.md](../project-decisions.md) Decision #8 与 Decision #33），且每一个内置切换组合都在 CI `cargo nextest` 中有 100% 确定性的自动化回归覆盖。
3. **一次性弥合「日常桌面用户」与「原盘外置 DAC 老烧」的天然冲突**：
   - 日常用户默认走 **「纯 Rust 原生解码 + 64-bit `rubato` 高精度重采样 + 系统共享声卡」**：不抢占浏览器/通讯软件声音，切歌零延迟，开箱即享参考级音质；
   - 原盘与外置解码器用户一键切到 **「硬件独占模式 + DoP / 原生 DSD 直通」**：SACD `.iso`、`.dsf/.dff`、`24-bit/192kHz~DXD`、MQA 比特流无损直达外置硬件 DAC。

### 把“可切换”做稳的三条工程铁律

1. **统一输出帧契约（Normalized Frame Invariant）**：无论用户把无损解码器选为 `Symphonia (纯 Rust)` 还是 `FFmpeg Sidecar`，两者吐出的原始采样位深（`S16/S24/S32`）、总帧数、CUE 切点与 Gapless 裁剪必须一致，绝不因切换解码引擎导致进度条时长漂移或频谱/鉴伪结果不一致。
2. **只内置有真实互补价值的后端，拒绝无意义重复膨胀**：仅在**纯内存零进程开销 vs 破损流强容错**（`Symphonia` vs `FFmpeg`）、**平台顶级母带音质 vs 跨端通用**（`Apple AudioToolbox aac_at` vs `FFmpeg Native AAC`）、**硬件源码直通 vs 64-bit 软件母带渲染**（`Native DSD / DoP` vs `64-bit FIR DSD→PCM`）存在真实互补场景时提供切换项。
3. **热切换平滑恢复与防爆音硬件互锁**：播放中途切换声卡或「共享 ↔ 独占」时，引擎自动快照 `(track_id, frame_position)` → 安全排空并释放旧设备锁（如 macOS `HogLease`） → 打开新驱动平滑续播；激活 `DoP / Native DSD / MQA` 直通时自动锁定 `0 dBFS` 禁用软件音量与 EQ，切回普通 PCM 第 0 帧前自动恢复用户设定软件音量。

---

## 二、编解码・DSP・播放输出 三层解耦架构拓扑

在仓库严格向下的 crate DAG（[../../xtask/src/rules/dag.rs](../../xtask/src/rules/dag.rs)）中，音频栈拆分为职责正交的四层：

```mermaid
flowchart TD
    Settings["音频设置与工作台调音面板 (声卡/独占模式 / DSD策略 / 解编码引擎偏好 / 64-bit DSP A-B槽)"]

    subgraph Tier0["Tier 0: 纯数据契约与唯一元数据 FFI"]
        Core["rv-core (AudioSampleFormat: S16/S24/S32/F32/F64/Dsd1, VirtualSubtrackLocator, DspWorkspaceSettings, TrackForensicsReport)"]
        Taglib["rv-taglib (TagLib 2.3.2 元数据与封面读写, WavPack DSD 规格校正)"]
    end

    subgraph Tier1_Codec["Tier 1: rv-codec (可切换编解码注册表 - 零声卡概念 / #![forbid(unsafe_code)])"]
        DecReg["DecoderRegistry (格式族路由 + 用户偏好 + 异常自动回退)"]
        DecRust["Symphonia + Rf64W64 + DtsWavGuard (纯 Rust 原位深直出 + Gapless + CUE 切片)"]
        DecDsd["纯 Rust 原盘引擎 (scarletbook SACD .iso + DST / DSF / DFF MARK / WavPack-DSD / MQA 只读嗅探)"]
        DecFF["FfmpegSidecarDecoder (外部 LGPL 进程隔离: 源采样率与源位深裸流协议)"]
        EncPure["纯 Rust 内置编码器与 MD5 核验 (flacenc+8KB PADDING / WAV-RF64 / AIFF / W64 / DSF / WavPack-DSD)"]
        DecReg --> DecRust
        DecReg --> DecDsd
        DecReg --> DecFF
    end

    subgraph Tier1_Dsp["Tier 1: rv-dsp (64-bit f64 纯数学信号处理与鉴伪算子库 - 零文件/进程 I/O)"]
        DopFir["1-bit DSD 算子 (DoP v1.1 0x05/0xFA 封装器 + 64-bit 凯泽窗查表&多级半带 FIR 抽取器)"]
        FeederDsp["Feeder 级算子 (HDCD 20-bit + 50/15µs 去加重 + ITU 多声道下混 + realfft 均匀分区快速卷积 + rubato Sinc SRC)"]
        RtDsp["Callback 零延迟算子 (R128/ReplayGain 余量 + bs2b Crossfeed + 24段8类 RBJ PEQ + A/B 过渡 + 削波监测 + TPDF/Shibata Dither)"]
        Forensics["单遍鉴伪与响度核 (24/32-bit Bit-Monitor + 砖墙/MDCT空洞/超声相关性 + BS.1770-4 LUFS/4x dBTP + Official DR14)"]
    end

    subgraph Tier1_Db["Tier 1: rv-db (SQLite 持久化与缓存)"]
        Db["tracks (sacd:* / dff:* 虚拟子轨) + settings + track_forensics 终身缓存表"]
    end

    subgraph Tier2_Runtime["Tier 2: 平行领域引擎层 (互不依赖)"]
        Audio["rv-audio (回放状态机 + True Gapless + PreDsp/PostDsp AudioTap + BitPerfectRaw/Float64 双环)"]
        Drivers["三端安全输出驱动 (CpalShared / macOS CoreAudio Hog / Win WASAPI Excl / Linux ALSA hw: Native DSD)"]
        Media["rv-media (曲库扫描 + 内嵌/外挂 CUE & SACD 展开 + 统一解码喂流母带转码 + 多线程体检执行器)"]
        Ai["rv-ai (18 个曲库/鉴伪/安全调音工具 + 9 个内置专业技能)"]
        Audio --> Drivers
    end

    subgraph Tier6_Plugins["Tier 6: 内置编译工作台模块 (零跨插件直接依赖)"]
        PlPlayer["rv-plugin-player (底部/卡片播放器 + 音量锁 + Signal Path v3 透明信号链浮层)"]
        PlTrans["rv-plugin-transcode (11 预设 + 母带采样率/位深/Dither/DSP烘焙折叠面板)"]
        PlDsp["rv-plugin-dsp (DSP 调音台: Pre/Post RTA 实时频谱底图 + 24段 PEQ + AutoEQ + IR 卷积)"]
        PlFor["rv-plugin-forensics (音频鉴伪与母带体检: Bit-Monitor + 高频谱线 + 一键频谱图/AI 联动)"]
    end

    Settings -.-> DecReg
    Settings -.-> Tier1_Dsp
    Settings -.-> Audio

    Tier1_Codec --> Tier0
    Tier1_Dsp --> Tier0
    Tier1_Db --> Tier0
    Audio --> Tier1_Codec
    Audio --> Tier1_Dsp
    Media --> Tier1_Codec
    Media --> Tier1_Dsp
    Media --> Tier1_Db
    Ai --> Tier1_Db
```

---

## 三、双阶段零分配实时流水线（为什么既能跑数万点房间卷积，又能让 EQ 旋钮 `<10 ms` 跟手且绝不爆音？）

仓库实时回放回调（[../../crates/rv-audio/src/player/render.rs](../../crates/rv-audio/src/player/render.rs)，Decision #25）通过 `assert_no_alloc` 强制规定硬件音频线程**零堆内存分配/释放、零互斥锁、零系统调用**。面对变采样率重采样、长脉冲房间卷积与即时交互 PEQ 的双重需求，系统采用 **Feeder / Callback 双级协同架构**：

1. **Stage A — `VoiceFeeder` 预读线程（宽裕块时间预算，隔离变速率与长块运算）**：
   - 运行：`1-bit DSD → 64-bit FIR PCM`（仅在共享模式或开启软件 DSP 时）→ `HDCD 20-bit & 50/15 µs 去加重` → `ITU 多声道矩阵` → **`realfft` `1024` 帧均匀分区快速 FFT 卷积（`FirConvolver`，2-槽 LRU 自动重采样对齐 IR）** → `rubato` `f64` 多相 Sinc 重采样（含独占 `2x / 4x` 主动升频）。
   - 产出的数据通过 `500 ms` 容量的无锁 `rtrb::RingBuffer<f64>` 平滑输送给硬件回调线程，彻底消除了变帧长拼块与大点数 FFT 在 `64~128` 帧小硬件周期内引发 CPU 尖峰欠载（XRUN）的风险。
2. **Stage B — `RtOutput::render` 硬件回调线程（`< 3 ms` 极速交互响应，`100%` 零分配）**：
   - 运行：`TapPoint::PreDsp` 栈快照 → `Slot A / Slot B / Bypass` `128` 帧无咔哒交叉淡入淡出 → `EBU R128 / ReplayGain + Preamp + Headroom` → `立体声平衡 / 反相 / 单声道 / bs2b Crossfeed` → **预编译 `PeqPlan` 的 24 段 8 类 RBJ `f64` 双二阶滤波** → `削波原子监测与软限幅` → `TapPoint::PreFader / PostFader` → `64-bit 平滑主音量` → `TPDF / Shibata Dither`。
   - 当用户拖动 PEQ 频点或盲听切换 `A / B`（仅回调级参数变化）时，后台预编译不可变 `PeqPlan` 经无锁 `rtrb` 槽投递至回调，**无需冲刷 500 ms 环缓冲、零断流即时生效**；当切换涉及卷积 IR 变化时，自动触发原地 `request_swap` 热替换新环（约 `15~25 ms` 平滑过渡，不断开物理声卡时钟）。
3. **通路 0 — `VoicePayload::BitPerfectRaw` 纯源码物理短路通道**：
   - 当处于 `Native DSD`、`DoP v1.1`、`MQA 源码直通` 或 `ExclusiveBitPerfect` 时，直接启用独立的 `rtrb::RingBuffer<u32>` 原始字通道，**彻底绕过全部浮点转换、音量缩放与 Dither**，逐比特直写声卡 DMA，同时由 Feeder 旁路提供只读 `f32` 视觉快照驱动峰值表与频谱仪正常跳动。

---

## 四、界面交互心智模型与三期演进闭环

为了不把常规设置页做成令普通用户畏惧的“仪表盘迷宫”，交互层遵循 **「常规设置极简默认 + 高级折叠面板（`Disclosure`）+ 专业调音/体检独立画布模块」** 的分层设计：

- **设置 → 播放（`crates/rv-ui/src/settings/playback/`）**：
  - 顶层直观呈现：输出声卡选择、拔出自动暂停、输出访问模式（`共享混音 / 硬件独占 / 独占纯源码`）、DSD 传输策略（`自动 Native·DoP / 仅 DoP / 转 PCM`）、DAC 切频静音缓冲（默认 `150 ms`）、多声道策略、重采样滤波器相位（`线性相位 / 最小相位 / 慢滚降`）与 Dither 模式（`Off / TPDF / Shibata`）。
  - 底部两个 `Disclosure` 折叠面板分别收纳：**内置解码引擎偏好**与**内置编码引擎偏好**。
- **设置 → 常规（`crates/rv-ui/src/settings/general.rs`）**：
  - 紧邻曲库根目录管理放置：**SACD 光盘镜像音区偏好**（默认 `优先 2.0 立体声`）与 **导入新音乐后自动后台体检开关**（默认关闭）。
- **独立专业工作台面板**：
  - 底部播放栏点击规格胶囊展开只读 **`Signal Path` 透明信号路径浮层**；
  - 画布与命令中心随时唤起 **`DSP 调音台`（`rv-plugin-dsp`）**、**`音频鉴伪与母带体检`（`rv-plugin-forensics`）**、**`频谱图`（`rv-plugin-spectrogram`）** 与 **`批量母带转码`（`rv-plugin-transcode`）**。

### 三期工程落地里程碑（均已完成并通过 `scripts/guardrails.sh --full`）

1. **项目 1/3（解耦地基与 64-bit 声学底座）**：建立 Tier-1 `rv-codec` 与 `rv-dsp`、移除 `rodio`、落地可切换原位深解码器、`RF64/W64`、`DtsWavGuard`、内嵌 `CUESHEET` 展开与原位编辑撤销、`rubato f64` Sinc 重采样、TPDF/Shibata Dither、声卡热切换、断连暂停、True Gapless 与 Signal Path v1。
2. **项目 2/3（三端独占直通、原盘引擎与可切换母带编码器）**：落地 macOS/Windows/Linux 纯安全 Rust 独占驱动、DoP v1.1 & Linux Native USB DSD 直通、64-bit FIR DSD→PCM、`scarletbook` SACD `.iso` & `.dsf/.dff/WavPack-DSD` 双轨引擎、蓝光 `mlp/truehd` 多声道、只读 MQA 直通识别，以及 11 预设可切换母带转码器。
3. **项目 3/3（满配 64-bit DSP 工作站与 AI 音频鉴伪显微镜）**：落地 24 段 8 类 RBJ PEQ + AutoEQ、`realfft` 分区快速卷积器、`bs2b` Crossfeed、HDCD/去加重、EBU R128/DR14 计量、三维防误杀假无损 & 24-bit `Bit-Monitor` 体检与 SQLite 缓存、`rv-plugin-dsp`、`rv-plugin-forensics` 及 18 工具 / 9 技能 AI 双向协同。
