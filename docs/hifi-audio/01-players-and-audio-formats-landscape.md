# 01. 市面知名 Hi-Fi 播放器架构与音乐格式全图谱调研

> **文档定位**：本文档完整收录 Reelvox Hi-Fi 音频架构立项初期的行业播放器底层架构调研、五大编解码工程路线对比、全品类音乐格式技术图谱（流行主流 / 小众长尾 / 原盘母带级），以及重构前 Reelvox 旧链路的基线诊断记录。
> **关联总索引**：[docs/hifi-audio/README.md](README.md)

---

## 一、市面知名播放器及其编解码・回放架构

### 1. 发烧级 / 曲库管理型桌面播放器对比

| 播放器 | 平台 | 核心定位 | 解码与转码方案 | 回放引擎与输出链路（Hi-Fi 关键设计） |
| :--- | :--- | :--- | :--- | :--- |
| **Roon** | Win / macOS / Linux | 现代发烧友标杆（曲库 + DSP + 网桥） | 核心原生解无损（FLAC/ALAC/WAV/RF64/AIFF/DSF/DFF）+ MQA 首层展开；有损（AAC/MP3）调用宿主 OS 框架或系统 FFmpeg 规避专利风险 | **MUSE 64-bit (`f64`) 浮点引擎**（余量管理、64-bit PEQ、高精度 SRC、卷积房间校正、DSD↔PCM）；自研 **RAAT** 异步时钟传输；全平台独占模式 + 自动采样率跟随 + Native DSD / DoP |
| **HQPlayer** (Signalyst) | Win / macOS / Linux | 极致升频与 $\Delta\Sigma$ (DSD) 调制天花板 | 自研高精度原生无损解复用（WAV/AIFF/FLAC/ALAC/DSF/DFF），尽量剔除通用多媒体黑盒 | **64/80/128-bit 运算**；超长抽头多相 Sinc 滤波器 + 5~9 阶调制器（实时 PCM→DSD512/1024）+ GPU 加速；**NAA** 网络音频终端隔离算力噪声；ASIO / CoreAudio Integer / ALSA 直通 |
| **Audirvāna** (Origin / Studio) | macOS / Win | 纯音质本机直通代表 | 原生无损库 + **SACD `.iso` 直读** + **整轨内存预解码**（先在 RAM 解压完再播，消除播放期磁盘与解码抖动） | 64-bit 内部通路，集成 **SoX (`libsoxr`) / r8brain** 级重采样；macOS **Hog Mode（设备独占）+ Integer Mode（绕过 HAL 混音器直喂整型帧）**；Win 支持 **Kernel Streaming (KS)** / WASAPI Exclusive / ASIO |
| **foobar2000** | Win / macOS | 模块化全格式“瑞士军刀” | 核心原生库（`libFLAC`/`wavpack`/`libopus`/裁剪 FFmpeg）+ 组件生态覆盖一切原盘与冷门格式（`foo_input_sacd`、`foo_input_dvda`、官方 APE/TAK SDK、`vgmstream`） | 支持 WASAPI Exclusive (Event/Push)、ASIO、DSDTranscoder；**转码采用外部 CLI 管道架构**：解码器将 24/32-bit PCM 通过 `stdin` 喂给外部 `flac`/`qaac`/`lame`/`opusenc`/`wavpack`，音质与许可证隔离双赢 |
| **JRiver Media Center** | Win / macOS / Linux | 全能影音原盘 + 64-bit DSP 工作站 | 原生 + 定制 FFmpeg + **SACD ISO / DVD-Audio / Blu-ray Pure Audio** 全原盘解析 | 64-bit 内部音频通路、WDM 全局虚拟声卡 DSP 劫持、无缝播放（Gapless）、全套 ASIO / WASAPI / CoreAudio 独占及 DoP/Native DSD |
| **Swinsian** / **Pine Player** | macOS | macOS 本地大曲库 / 原盘轻量化标杆 | Swinsian 用原生 FLAC/Opus/WavPack/DSD 库 + Apple **AudioToolbox** 解 ALAC/AAC/MP3；Pine Player 支持 **SACD ISO** 与最高 32-bit/768kHz | CoreAudio Hog Mode 独占、自动切换 Audio MIDI Setup 硬件采样率（弥补 Apple Music 桌面端不自动切采样率的痛点）、DoP 输出 |
| **MPD** / **DeaDBeeF** | Linux / macOS / Win | 开源数播底层事实标准（Volumio / Moode 内核） | 插件化按格式择优：**优先官方原生 C 库**（`libFLAC`, `libwavpack`, `libopus`, `libsndfile`, `libsacd`），**`FFmpeg/libavcodec` 仅作长尾兜底** | 重采样直接集成开源标杆 **`libsoxr` (SoX)** 或 `libsamplerate`；Linux 直通 **ALSA `hw:` bit-perfect** + Native DSD (`DSD_U32_BE`) / DoP，零混音器介入 |
| **XLD** / **dBpoweramp** | macOS / Win | 发烧级抓轨、分轨与母带级转码金标准 | 官方参考解码库 + AccurateRip/CTDB 校验 + CUE（含 HTOA 隐藏轨、Pre-gap）采样级精确切分 | **转码标杆设计**：AAC 直接调 **Apple CoreAudio `AudioToolbox`**（公认盲听最佳）；降采样用 `libsoxr`；24/32-bit 或 DSD 降转 16-bit 时强制可选 **TPDF / Shibata / Pow-r 噪声整形抖动（Dither）** |

---

### 2. 业界主流的 5 种编解码工程方案优劣对比

1. **纯 Rust 原生解码栈（如 `Symphonia` + `scarletbook` + `rubato` 多相 Sinc 重采样）**
   - **优势**：100% 内存安全（完美契合 `#![forbid(unsafe_code)]`）、零子进程启动开销、采样级精准 Seek 与无缝衔接（Gapless）、可直接保留原始位深（`i16`/`i24`/`i32`/`f32`/`f64`/1-bit `Dsd1`）。
   - **边界**：`Symphonia` 覆盖主流格式（WAV/AIFF/CAF/FLAC/ALAC/MP3/Vorbis/AAC-LC/MKV），`scarletbook` 覆盖 SACD `.iso` 与 DST 解压，但暂缺 Opus、APE、TAK、TTA、WMA Lossless 的纯 Rust 生产级解码器。
2. **FFmpeg（动态库或 LGPL 外部 Sidecar 进程管道）**
   - **优势**：一套方案兜底 90%+ 小众长尾格式（Opus、APE、WV PCM/Float、TAK、TTA、SHN、MPC、WMA Lossless、TrueHD/MLP、DTS-HD MA）。
   - **边界**：① 原盘有盲区（**FFmpeg 9 无 `.dff` 解复用器、不支持 SACD `.iso` 文件系统、且内置 `wavpackenc.c` 不支持编码 `AV_SAMPLE_FMT_DSD`**）；② FFmpeg 内置原生 `aac` 编码器音质处于中游（弱于 Apple `AudioToolbox aac_at`）；③ 进程管道若固定输出 `f32le` 则天然丢失整数直通（Bit-Perfect）与 24-bit 比特活性鉴伪能力（必须改造为按源采样率与源位深裸流传输）。
3. **官方参考 C/C++ 库（`libFLAC`, `libwavpack`, `libopus`, `Monkey's Audio SDK`, `libsoxr`, `libsacd`）**
   - **优势**：规范兼容性与历史边缘场景成熟。
   - **边界**：涉及 C/C++ FFI 安全边界隔离（与仓库仅 `rv-taglib` 允许 `unsafe` FFI 的铁律冲突），且社区 `libsacd` 等衍生代码多带 **GPL** 传染性，MIT 项目不可静态链接。
4. **OS 原生音频框架（macOS `AudioToolbox` / `CoreAudio`，Windows `Media Foundation`）**
   - **优势**：专利合规由操作系统兜底；尤其 macOS 上 **`AudioToolbox` (`aac_at`) 的 AAC TVBR 编码质量处于全球第一梯队**。
   - **边界**：跨平台行为不统一（Linux 无对等系统内置编解码器，需保留跨平台纯 Rust / FFmpeg 回退引擎）。
5. **外部动态插件 / 外部 CLI 矩阵（foobar2000 / MusicBee 模式）**
   - **优势**：玩家可自行搜集第三方 `.dll` / `.fb2k-component` 或外部 `.exe`。
   - **边界**：普通用户配置门槛高、跨平台（macOS/Linux）插件残缺、不可信动态库极易拖垮宿主进程；因此 Reelvox 明确确立**「全内置多后端可切换，不开放第三方动态插件」**的产品路线。

---

## 二、音乐格式全图谱（流行 / 小众发烧 / 原盘母带级）

### 1. 流行主流格式（消费级分发与日常主力）

| 类别 | 格式名称 | 常见扩展名 | 技术特征与规格上限 | 标签 / 封面标准 | 编解码与 Hi-Fi 注意事项 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **主流无损** | **FLAC** | `.flac`, `.oga` | **Hi-Fi 事实标准**；支持 4~32 bit 整型、最高 ≥655 kHz、1~8 声道，内置 `STREAMINFO` 原始 PCM MD5 校验 | Vorbis Comment + `PICTURE` 块 + 内嵌文本/Block 5 `CUESHEET` | 不支持直接无损压缩 `32-bit float` 浮点 PCM；编码时应预留 **8 KB `PADDING` 块**以便后续快速写入封面与标签 |
| **主流无损** | **ALAC** (Apple Lossless) | `.m4a`, `.caf` | Apple 生态无损标准（Apache-2.0 开源）；支持 16/20/24/32-bit int，最高 384 kHz+ | MP4 `ilst` 原子（`covr` 封面） | `symphonia` 内置 `alac` + `isomp4` + `caf` 纯 Rust 原生无损解码 |
| **未压缩** | **WAV** (RIFF WAVE) | `.wav` | 未压缩 LPCM (`16/24/32-bit int`) 或 IEEE Float (`f32`/`f64`) | 传统 RIFF `INFO` + 现代内嵌 **`ID3v2` chunk** | 传统 32-bit 头有 **4 GiB 体积死限**；超 4 GiB 母带必须自动升级为 **RF64 (`ds64` chunk)** |
| **未压缩** | **AIFF / AIFC** | `.aif`, `.aiff`, `.aifc` | Apple 大端序未压缩 PCM（`AIFC` 支持 `fl32`/`fl64` 浮点与小端 `sowt`），采样率以 80-bit IEEE 扩展精度存储 | 原生标准内嵌 **`ID3v2` chunk** | 标签与封面兼容性远好于传统 RIFF INFO WAV，欧美高清母带站（HDtracks 等）主力格式之一 |
| **主流有损** | **MP3** | `.mp3` | 最高 CBR 320k / VBR V0；有损兼容性之王 | ID3v2.3 / v2.4 + APEv2 | 必须读取并写出 **LAME / Xing Header**（`ENC_DELAY`/`ENC_PADDING`）才能实现采样级无缝播放（Gapless） |
| **主流有损** | **AAC** (`LC` / `HE v1/v2` / `xHE-AAC`) | `.m4a`, `.mp4`, `.aac`, `.m4b` | 流媒体与移动设备主力；`HE-AAC` 含 SBR 频带复制与 PS 参数立体声，`xHE-AAC` 含 USAC | MP4 `ilst` / ADTS | **编码器差距悬殊**：Apple CoreAudio (`AudioToolbox aac_at`) > Fraunhofer `fdk-aac` > FFmpeg 原生 `aac` |
| **主流有损** | **Opus** | `.opus`, `.ogg` | **当今全码率盲听最强开源有损**（128~160k 接近透明，固定 `20 kHz` 满带宽 CELT/SILK） | Ogg OpusTags（响度采用 `R128_TRACK_GAIN`） | 协议强制内部时钟按 **48 kHz** 计，Pre-skip 裁剪需严格遵循 RFC 7845 |
| **主流有损** | **Ogg Vorbis** / **WMA** | `.ogg`, `.oga` / `.wma`, `.asf` | Vorbis 为早期开源流媒体主力；WMA 为 Windows 传统曲库遗存 | Vorbis Comment / ASF Header | 成熟存量格式，侧重高兼容解码与无缝采样裁剪 |

---

### 2. 小众、经典发烧与特殊编码格式（老抓轨、PT 站、特殊折叠/伪装信号）

| 子类 | 格式名称 | 扩展名 | 核心特点与历史地位 | 编解码痛点与工程陷阱 |
| :--- | :--- | :--- | :--- | :--- |
| **高压缩无损** | **Monkey's Audio (APE)** | `.ape` | 华语/欧美早期 CD 整轨抓轨（`APE + CUE`）保有量极大；APEv2 标签 | **非对称算法**：`Extra High / Insane` 档位帧极大，随机 Seek 慢，破损帧易卡死解码器，适合子进程隔离 |
| **全能发烧无损** | **WavPack** | `.wv` (+ `.wvc`) | **发烧友推崇的全能开源格式**：① 原生无损压缩 **`32-bit float`**；② `.wv+.wvc` 混合模式；③ **v5 (`0x410`, `WV_DSD_FLAG`) 原生无损压缩 1-bit DSD（省 ~50% 体积）** | TagLib `WavPack::Properties::sampleRate()` 对 DSD 默认返回字节帧率（如 `352,800 Hz`），需识别 `isDsd()` 乘以 `8` 还原 `2.8224 MHz / 1-bit`；且需纯 Rust 解码 `ID_DSD_DATA` 三模式才能直通 DoP/Native DSD |
| **高压缩高速无损** | **TAK** / **TTA** | `.tak` / `.tta` | ACG、同人音乐与日版 CD 抓轨圈常见；TAK 兼顾 APE 压缩率与 FLAC 解码速度；APEv2 标签 | TAK 官方 SDK 仅提供闭源 Windows DLL，跨平台（macOS/Linux）唯有 FFmpeg 内置的纯 LGPL `tak` 解码器可通吃 |
| **远古无损化石** | **Shorten** / **WMA Lossless** | `.shn` / `.wma` | 90~00 年代早期现场录音（Bootleg）与 Windows 无损遗留 | `.shn` 无内置标签且无内部 Seek 表；均由 FFmpeg LGPL Sidecar 原位深解码覆盖 |
| **发烧有损** | **Musepack (MPC)** | `.mpc`, `.mp+` (SV7/SV8) | 子带编码代表，中高码率瞬态表现优异 | 由 FFmpeg `mpc7/mpc8` 解码 + TagLib APEv2 标签支持 |
| **折叠 / 隐藏位编码** | **MQA** (`MQA-FLAC` / `MQA-CD`) | `.flac`, `.mqa.flac` | 在 24-bit/44.1或48kHz PCM 低位隐藏 36-bit 同步字（`0xbe0498c88`）与高频折叠信息 | 商业闭源专利；开源合规最佳实践是**只读嗅探同步字与原始母带采样率 + 独占模式锁定 Bit-Perfect 直通外置 MQA 硬解 DAC** |
| **折叠 / 隐藏位编码** | **HDCD** & **预加重 CD** | `.wav`, `.flac` (`16-bit/44.1kHz`) | 90 年代 HDCD 在第 16-bit LSB 藏入 LFSR 控制包（Peak Extend + Low-Level Gain 还原 **20-bit 动态**）；80 年代早期 CD 含 `50/15 µs` 高频预加重 | 开启 HDCD 扩展需留 `-6 dB` 峰值余量（不再是 16-bit Bit-Perfect），因此应默认 `Off`、支持按需开启 `AutoExpand` |
| **伪装比特流（高危）** | **DTS-CD / AC-3 in WAV** | `.wav`, `.dts`, `.ac3` | 多声道 DTS（14/16-bit LE/BE 同步字）或 IEC-61937 AC-3 压缩流伪装成 `44.1kHz/16-bit 双声道 WAV` 头 | **头号听力/器材杀手**：若不前置嗅探同步字（还须跳过开头最多 256 KiB CD Pre-gap 静音并校验连续帧步长！）而直接当普通 PCM 播放，会输出 **0 dBFS 全幅刺耳白噪声** |

---

### 3. 原盘级别、录音室母带与多声道格式（发烧深水区）

| 领域 | 格式名称 | 常见扩展名 | 规格与结构细节 | 核心技术要点 |
| :--- | :--- | :--- | :--- | :--- |
| **SACD 原盘镜像** | **SACD ISO** (Scarlet Book) | `.iso` | Super Audio CD 完整光盘扇区镜像（扇区 `510` 含 `"SACDMTOC"` 魔数，兼容 2048/2064 字节扇区）；常同时包含 **2.0 立体声区 + 5.1 多声道区**，音频为裸 DSD 或 **DST 无损帧** | ① FFmpeg 完全不支持 `.iso`；② 传统 `libsacd` 为 GPL 协议不可用，采用纯安全 Rust 洁净室库 `scarletbook`（MIT/Apache-2.0，内置纯 Rust DST 解压）；③ 光盘镜像物理只读（`writable = false`），需支持首选音区设置与非 SACD 数据 `.iso` 过滤 |
| **1-bit DSD 单曲** | **DSF** (Sony) | `.dsf` | 1-bit PDM 脉冲密度调制（**DSD64 2.8224MHz → DSD512 22.5792MHz**），每声道 `4096` 字节块交错（LSB-first），尾部支持标准 **ID3v2 标签与封面** | ① 需通过 256 项查找表将 LSB-first 规范化为 MSB-first 并按 `sample_count` 精确裁剪块尾填充零字节；② 回放支持 **Native DSD / DoP v1.1（`0x05/0xFA` 标记，`0x69` 零直流静音）** 硬件直通，以及 **64-bit 多级半带 FIR 低通抽取转 PCM（含 `+6 dB` SACD 电平对齐）** 双路径 |
| **1-bit DSD 母带** | **DSDIFF** (Philips) | `.dff` | 飞利浦录音室 `FRM8` (`DSD `) IFF 容器，支持未压缩 `"DSD "` 与压缩 `"DST "`，以及 `DIIN / MARK` 整盘多曲章节标记 | FFmpeg 9 无 `.dff` 解复用器；必须由纯 Rust 原生解析 `FRM8` 与 `MARK` 多轨章节并复用纯 Rust DST 解压 |
| **超高采样母带 PCM** | **DXD** (Digital eXtreme Definition) | `.wav`, `.flac`, `.aiff`, `.wv` | DSD 母带后期混音工业标准：**24-bit / 32-bit float @ 352.8 kHz / 384 kHz**（乃至 705.6 / 768 kHz） | 高带宽流要求零拷贝原生直读、端到端 `f64` 无损精度管线与超大文件 64 位寻址能力 |
| **超 4GB 母带容器** | **RF64 / BW64**、**Wave64**、**CAF** | `.wav`, `.rf64`, `.bwf`, `.w64`, `.caf` | 64-bit 块长度容器，突破传统 RIFF WAV `4 GiB` 溢出限制 | 纯 Rust 解码直读 `RF64 (ds64)` 与 Sony 16-byte GUID `.w64`；纯 Rust WAV 编码器预留 36 字节 `JUNK` 块并在超 `4 GiB` 时原地升级为 `RF64 + ds64` |
| **高清光盘与蓝光无损多声道** | **DVD-Audio & Blu-ray Pure Audio** | `.mlp`, `.thd`, `.truehd`, `.dts`, `.dtshd`, `.mka` | 含 **MLP**（DVD-A 无损）、**Dolby TrueHD**（蓝光无损）、**DTS-HD Master Audio**（`dca` Core + XLL 无损层） | 启用 FFmpeg 9 纯 LGPL `mlp,truehd,dca` 组件解码原位深多声道 PCM，配合 `rv-dsp` **ITU-R BS.775 64-bit 立体声智能下混**或多声道 HDMI 直通 |
| **整轨分轨** | **外挂 `.cue` & 单文件内嵌 `CUESHEET`** | `.cue`, FLAC Block 5 & 文本 `CUESHEET` 标签 | CD/母带整轨抓轨标准（含 Pre-gap 与 HTOA） | 同时支持外挂 `.cue`、文本 `CUESHEET` 标签与 FLAC RFC 9639 二进制 Block 5 自动展开、原位无损改标签撤销，以及相邻子轨单回调周期 **0 ms 真无缝拼接（True Gapless）** |

---

## 三、重构前 Reelvox 历史音频基线诊断（留档备查）

在启动 2026-12 三期重构前，Reelvox 早期音频链路存在以下历史瓶颈（现已通过项目 1/3、2/3、3/3 全部彻底根治）：

1. **旧版 `rodio 0.23` 包装强转 `f32` 与编解码/声卡强耦合**：早期 `rv-audio` 通过 `rodio::Decoder` 调 `symphonia`，解码出口强制压成 `f32`（丢失 16/24/32-bit 整型位深，无法做整型直通或 24-bit 补零鉴伪），且 FFmpeg Sidecar 固定传 `-ar <device_sr> -f f32le`；`rv-media` 与 `rv-audio` 同处 Tier 2 无法共享解码逻辑。→ *已在项目 1/3 彻底移除 `rodio`，下沉 Tier-1 `rv-codec` 与 `rv-dsp` 解决。*
2. **旧版 2 点线性插值重采样（`LinearResampleSource`）与无抖动截断**：`44.1 kHz` 曲目在 `48 kHz` 默认共享声卡上播放存在高频衰减与镜像混叠，输出至整型硬件无 TPDF/Shibata Dither。→ *已在项目 1/3 升级为 `rubato 5.1.1` `f64` 多相 Sinc 重采样（三档相位可选）+ TPDF/Shibata Dither 解决。*
3. **仅支持系统默认共享混音器，无 SACD/DSD 直通与母带编码器切换**：早期仅调 `cpal` 默认共享流，不支持 `.dff` / SACD `.iso`、无 DoP/Native DSD 直通、无 `CoreAudio Hog` / `WASAPI Exclusive` / `ALSA hw:` 独占切频，转码固定 7 个 FFmpeg CLI 预设。→ *已在项目 2/3 全部补齐。*
4. **缺少全功能 64-bit 调音工作台与真假无损鉴伪能力**：早期仅有底层 Peaking biquad 无任何 UI，无卷积器、无 Crossfeed/HDCD/R128 计量与假无损/假 24-bit 体检。→ *已在项目 3/3 新增 `rv-plugin-dsp`、`rv-plugin-forensics` 与 18 项 AI 工具链全部落地。*
