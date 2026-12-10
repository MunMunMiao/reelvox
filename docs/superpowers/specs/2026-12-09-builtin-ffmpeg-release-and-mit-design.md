# 内置 FFmpeg 预发布制品解耦、零外部回退与纯 MIT 许可设计

- **日期**：2026-12-09
- **状态**：已批准（Approved 2026-12-09）
- **关联决策**：修订 [docs/project-decisions.md](../../project-decisions.md) `#7` 与 `#11`

---

## 1. 背景与目标（Intent & Why）

Reelvox 是一款纯 Rust（GPUI）跨平台桌面音频库管理、播放与转码应用，定位为 **纯 MIT 许可** 的自包含桌面软件。

当前外部媒体二进制（`ffmpeg` / `ffprobe`）与许可证管理存在 4 个核心痛点：

1. **发版与 FFmpeg 编译强耦合**：`.github/workflows/bundle.yml` 每次打包都要调用 `ffmpeg.yml` 重走完整编译与验包，受 runner 镜像波动和 Windows MSVC + MSYS2 环境构建时长拖累。
2. **运行时和 CI 混用外部系统二进制**：
   - `crates/rv-media/src/binaries.rs` 支持 `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH`、系统 `PATH` 和 Homebrew 回退；
   - Linux 打包完全不内置 sidecar，强依赖用户系统 `PATH`；
   - CI 测试用 `brew` / `apt` / `choco` 安装的系统 FFmpeg（往往是全量 GPL 构建），与正式包内的纯音频 LGPL 裁剪版不一致，甚至掩盖了 `scripts/build-ffmpeg/components.env` 漏配 `pcm_f32le` 等生产所需组件的漂移。
3. **平台命名冗余且不统一**：内置文件名沿用历史 Tauri/Rust triple 命名（`ffmpeg-x86_64-pc-windows-msvc.exe`、`ffmpeg-x86_64-unknown-linux-gnu`），脚本命名也不对称（`build.sh` 仅编 macOS、`build-windows.sh` 编 Windows、`verify.sh` 与 `tests/verify-windows.sh` 分散）。
4. **许可证状态分裂**：`Cargo.toml` 未声明 `license`、`deny.toml` 忽略私有 crate 许可证，而仓库根目录、设置页关于界面、10 语种文案、内置 Skill 与打包产物仍残留历史 `CC0-1.0` 声明。

本次改造的目标是一次性收敛上述问题，建立「**纯 MIT 本体 + 预发布 LGPL 2.1+ 纯音频 sidecar 制品 + 全平台写死零外部回退**」的长期工程基线。

---

## 2. Goals / Non-Goals / Anti-Goals

### Goals
- **仅支持 3 个目标平台**：`macos-arm64`（Apple Silicon）、`windows-amd64`（x86_64）、`linux-amd64`（x86_64）。
- **统一采用风格 A 短平台命名**：贯穿构建脚本、GitHub Release 资产、lock 文件、内置二进制文件名与应用发行包名。
- **补齐 `components.env` 纯音频 LGPL 白名单**：补齐生产播放管道（`rv-audio` 的 `-c:a pcm_f32le -f f32le pipe:1`）和既有探测/测试依赖的原生 LGPL 纯音频组件，与现有本地 3.8 MB 构建完全对齐，且仍严格保持零 GPL、零非自由组件。
- **同仓不可变预发布 Release 解耦**：`ffmpeg.yml` 仅在升级版本或白名单时手动触发，产出三平台制品、对应 LGPL 源码包与 `SHA256SUMS.txt` 并发布同仓 Release；`ci.yml`、`bundle.yml` 与本地开发全部通过 `sidecars.lock` + 统一拉取脚本消费同一份二进制。
- **Linux 纳入全静态内置 sidecar**：使用固定版本 Alpine/musl 容器编译零动态库依赖的静态 ELF，三平台完全统一。
- **运行时写死零外部回退**：生产构建永远只使用随应用内置的一份固定路径二进制；删除系统 `PATH`、Homebrew、`cwd` 及 `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH` / `RV_RESOURCES_PATH` 环境变量覆盖。
- **测试零系统 FFmpeg 依赖**：清理 `rv-taglib`、`rv-audio` 单测及 `verify.sh` 对系统 `ffmpeg` / `-f lavfi` 的依赖，让本地测试、CI 测试、打包验收全部运行在同一份内置 sidecar 上。
- **纯 MIT 许可收口**：仓库与全部 workspace crate（含 `xtask` 与 `rig-sqlite-compat`）统一声明 `MIT`，移除 `CC0-1.0.txt` 与 `PUBLIC-DOMAIN.md`，移除 7 个内置 `SKILL.md` 的 `license:` 字段，同步更新设置页、10 语种文案与三平台打包门禁。

### Non-Goals
- 不支持 Intel macOS（`x86_64-apple-darwin`）、Windows ARM64、Linux ARM64 或任何其他架构。
- 不向 `components.env` 引入任何视频组件、网络协议、GPL 或非自由编解码器（只补齐上述原生 LGPL 纯音频组件）。
- 不将 FFmpeg 静态/动态 FFI 链接进 Rust 进程（维持独立子进程隔离与 `#![forbid(unsafe_code)]` 边界）。
- 不新建第二个 GitHub 仓库（采用同仓独立 Release；由于消费层只依赖 `sidecars.lock` 中的 repo/tag/hash，未来若需拆仓成本极低）。
- 不涉及 `crates/rv-taglib`（MPL-1.1 / BSL-1.0）的构建机制调整，仅同步其打包通知与 CC0 文案清理。

### Anti-Goals（即使功能可运行也视为失败）
- 生产二进制在任何情况下静默回退到系统 `PATH`、Homebrew、当前工作目录或外部环境变量指定的 `ffmpeg` / `ffprobe`。
- `bundle.yml` 每次发版重新编译 FFmpeg，或允许将未校验 SHA-256 的二进制打入安装包。
- CI 测试继续依赖 `brew install ffmpeg`、`apt install ffmpeg`、`choco install ffmpeg`。
- 发布的不可变 `ffmpeg-9.0.2-r1` 源码归档中携带过期的 CC0 或双平台声明，或产出的 sidecar 无法执行 `rv-audio` 的 `pcm_f32le` / `f32le pipe:1` 解码流。
- 发行安装包中缺少 `LICENSE`（MIT）、TagLib 声明或 FFmpeg LGPL 2.1+ 声明与源码对应说明，或仍残留 `CC0-1.0.txt` / `PUBLIC-DOMAIN.md`。

---

## 3. 约束条件（Constraints）

- **许可证兼容性**：Reelvox 本体（含代码、文档、原生 UI、7 个内置技能与原创素材）统一为 MIT；`ffmpeg` / `ffprobe` 为 LGPL 2.1+（`--disable-gpl --disable-version3`，LAME 剥离 `mpglib`），作为独立可执行文件聚合分发，不传染 MIT 主程序，但每次分发必须随包提供 LGPL 许可文本与通知，并在同一 Release 位置提供对应源码归档与构建脚本；TagLib 维持 MPL-1.1 + utfcpp BSL-1.0 通知。
- **Crate 依赖分层**（`AGENTS.md §2`）：`rv-taglib`（Tier 0）与 `rv-audio`（Tier 2）不得依赖 `rv-media`（Tier 2）；全仓除 `rv-taglib` 外维持 `#![forbid(unsafe_code)]`；`xtask` 规则 1–9 与 `scripts/guardrails.sh --full` 必须全部通过。
- **安全与公证**：macOS 产物内 `ffmpeg-macos-arm64` / `ffprobe-macos-arm64` 须继续支持 Hardened Runtime `codesign`；拉取脚本必须先校验归档 SHA-256，防 zip-slip/tar 路径穿越，再校验解压后二进制 SHA-256。
- **无鸡生蛋死锁且首批 Release 声明一次到位**：MIT 许可与三平台 `LICENSES/` 文案必须在发布不可变 `ffmpeg-9.0.2-r1` 之前合入，且 `ci.yml` 必须在 `ffmpeg-9.0.2-r1` 发布之后再切换消费（见 §10 三阶段落地顺序）。

---

## 4. 方案对比与选型记录（Approaches）

### 4.1 预发布制品托管位置
| 选项 | 做法 | 取舍 | 结论 |
| :--- | :--- | :--- | :--- |
| **方案 A（选定）** | 同仓独立 Release（`MunMunMiao/reelvox`，如 `ffmpeg-9.0.2-r1`） | 零跨仓同步成本，白名单与脚本在本仓 PR 闭环，立即可落地；代价是本仓保留 `scripts/build-ffmpeg/` 与独立命名的 sidecar Release | **已选定** |
| 方案 B | 新建独立仓库（如 `reelvox-sidecars`）托管脚本与 Release | 主仓彻底无 C 构建脚本；代价是需新建并维护第二仓库，升级需跨两仓操作 | 暂不采用（消费层通过 `sidecars.lock` 解耦，未来可无痛迁移） |

### 4.2 文件命名风格
| 选项 | 做法 | 取舍 | 结论 |
| :--- | :--- | :--- | :--- |
| **风格 A（选定）** | 短平台名 `macos-arm64` / `windows-amd64` / `linux-amd64`，内置文件保留后缀 `ffmpeg-<platform>[.exe]` | 去掉冗长 Rust triple，避开 Linux 静态编译却叫 `-gnu` 的误导；文件名自带平台防呆，开发与正式包布局完全一致 | **已选定** |
| 风格 B | Release 用短平台名，安装包内用纯原生名 `ffmpeg[.exe]` | 包内最简洁，但纯靠文件名看不出架构 | 不采用 |
| 风格 C | 超短代号 `darwin-arm64` / `win-x64` / `linux-x64` | 字符最短，但 `darwin`/`win` 不如 `macos`/`windows` 直观 | 不采用 |

### 4.3 Linux sidecar 构建方式
| 选项 | 做法 | 取舍 | 结论 |
| :--- | :--- | :--- | :--- |
| **路线 1（选定）** | 固定版本 Alpine/musl 容器编译全静态 ELF（零 `.so` 依赖），macOS/Windows 沿用原生 `clang` / `MSVC+MSYS2` | 产出物通吃各 Linux 发行版、免疫 glibc 版本限制；仅需在 `build-linux.sh` 里一次性配好 LAME `-fPIC`/`-lm` 与 `-static` | **已选定** |
| 路线 2 | `ubuntu:22.04` 编译 glibc 动态链接版（仅链 `libc`/`libm`/`libpthread`） | 脚本与 macOS 高度相似；但要求用户系统 glibc ≥ 2.35 且不支持 musl 发行版 | 不采用 |
| 已排除：Zig 统一交叉编译 | 用 `zig cc` 重写三平台构建 | 推倒重写现有已验证的 Windows MSVC + 汇编构建风险远大于收益 | 排除 |

---

## 5. 平台矩阵与命名规范（风格 A）

系统严格限定以下 3 个平台 ID，其余一切 `(OS, ARCH)` 均视为不支持：

| 平台 ID | Rust `(OS, ARCH)` | 内置文件名 | Release 归档文件名 | 构建脚本 |
| :--- | :--- | :--- | :--- | :--- |
| `macos-arm64` | `("macos", "aarch64")` | `ffmpeg-macos-arm64`、`ffprobe-macos-arm64` | `reelvox-ffmpeg-macos-arm64.tar.gz` | `scripts/build-ffmpeg/build-macos.sh` |
| `windows-amd64` | `("windows", "x86_64")` | `ffmpeg-windows-amd64.exe`、`ffprobe-windows-amd64.exe` | `reelvox-ffmpeg-windows-amd64.zip` | `scripts/build-ffmpeg/build-windows.sh` |
| `linux-amd64` | `("linux", "x86_64")` | `ffmpeg-linux-amd64`、`ffprobe-linux-amd64` | `reelvox-ffmpeg-linux-amd64.tar.gz` | `scripts/build-ffmpeg/build-linux.sh` |

配套 Release 资产（同一次 Release 下）：
- **Release Tag 约定**：`ffmpeg-<FFMPEG_VERSION>-r<REV>`（例如 `ffmpeg-9.0.2-r1`，每次重编递增 `r<REV>`，禁止覆写已发布 tag）。
- **源码归档**：`reelvox-ffmpeg-sources.tar.gz`（含校验通过的 FFmpeg、LAME、Opus 上游源码压缩包，以及本次构建用的 `scripts/build-ffmpeg/{build-macos.sh,build-windows.sh,build-linux.sh,versions.env,components.env,LICENSES/}`）。
- **总校验文件**：`SHA256SUMS.txt`（覆盖上述 4 个归档文件）。
- **应用发行包名同步**（设计者决策，与风格 A 对齐）：`bundle.yml` 产物名同步更新为 `reelvox-macos-arm64.dmg`、`reelvox-windows-amd64.zip`、`reelvox-linux-amd64.tar.gz`。

---

## 6. Sidecar 构建、校验与同仓 Release 发布

### 6.1 `scripts/build-ffmpeg/` 目录结构与 `components.env` 补齐

```text
scripts/build-ffmpeg/
├── versions.env          # 锁定 FFmpeg / LAME / Opus 版本、URL、SHA-256、GPG 指纹、MACOS_MIN、ALPINE_IMAGE
├── components.env        # 唯一的纯音频 LGPL 白名单（三平台共享，已补齐 pcm_f32le / caf 等缺失项）
├── sidecars.lock         # 主仓消费锁文件（Release tag + 归档与二进制 SHA-256）
├── build-macos.sh        # 原 build.sh 重命名，参数固定为 macos-arm64，输出 out/macos-arm64/
├── build-windows.sh      # 更新参数为 windows-amd64，输出 out/windows-amd64/
├── build-linux.sh        # 新增：Alpine/musl 全静态构建，参数为 linux-amd64，输出 out/linux-amd64/
├── verify.sh             # 统一校验入口：`verify.sh <macos-arm64|windows-amd64|linux-amd64>`
├── LICENSES/             # LGPL-2.0, LGPL-2.1, OPUS-COPYING, LAME-NOTICE, libopus-NOTICE, SOURCE_OFFER.md
└── tests/
    ├── test-build-scripts.sh
    ├── test-configure-stamp.sh
    └── test-verify-negative.sh
```

**`components.env` 补齐清单**（设计者决策，修复评审发现的生产播放阻塞并与本地 3.8 MB 构建对齐，全部为 FFmpeg 原生 LGPL 纯音频内置组件，无外部库、无 GPL）：
- `FFMPEG_PROTOCOLS=file,pipe`（不变）
- `FFMPEG_DEMUXERS`：在现有基础上补入 `caf`
- `FFMPEG_DECODERS`：在现有基础上补入 `dst,wmavoice,pcm_s32be,pcm_f32be,pcm_f64le,pcm_f64be,pcm_u8,pcm_s8`
- `FFMPEG_ENCODERS`：在现有基础上补入 `pcm_f32le`（`rv-audio` 播放流必需）
- `FFMPEG_MUXERS`：在现有基础上补入 `pcm_f32le`（FFmpeg `./configure --enable-muxer=pcm_f32le` 注册运行期名为 `f32le` 的 raw PCM 复用器，`rv-audio` 的 `-f f32le pipe:1` 必需）
- `FFMPEG_PARSERS`、`FFMPEG_FILTERS`（不变）

### 6.2 `build-linux.sh` 关键要求（路线 1）
- 运行于 `versions.env` 中固定版本的 Alpine x86_64 镜像（例如 `alpine:3.21`，并在 `ffmpeg.yml` 里以同一镜像运行 `linux` job）。
- 校验上游 FFmpeg / LAME / Opus 源码归档 SHA-256（可用 `gpg` 时校验 FFmpeg 签名），编译期间零联网。
- **LAME 3.100 静态编译**：`--disable-shared --enable-static --disable-frontend --disable-decoder --disable-dependency-tracking`，显式传 `CFLAGS="-O2 -fPIC"`、`LIBS="-lm"`；编译后立即用 `ar t` 与 `nm` 验证不含任何 `mpglib` / `hip_decode` / `lame_decode` 符号，并写入 `lib/pkgconfig/mp3lame.pc`（含 `Libs: -L${libdir} -lmp3lame -lm`）或通过 `--extra-cflags`/`--extra-ldflags` 稳定链接。
- **Opus 1.6.1 静态编译**：CMake/Autotools 静态构建 `-O2 -fPIC`。
- **FFmpeg 9.0.2 全静态编译**：复用 `components.env` 白名单与 `--disable-everything --disable-autodetect --disable-network --disable-doc --disable-ffplay --enable-small --disable-gpl --disable-version3 --enable-libmp3lame --enable-libopus --pkg-config-flags=--static`，附加 `--extra-ldflags="-L$PREFIX/lib -static"`，产出 `out/linux-amd64/ffmpeg-linux-amd64` 与 `ffprobe-linux-amd64`。
- **链接后验**：
  - `nm` 校验无 LAME `mpglib` 符号且保留 `lame_encode_buffer_interleaved`、`ff_mp3_decoder`、`ff_mp3float_decoder`（Linux ELF 符号无 macOS 前导 `_`）。
  - `readelf -d` 严格校验 **零 `NEEDED` 动态库依赖**（确认为全静态 ELF）。
  - 写入 `out/linux-amd64/BUILD_INFO.txt` 与 `out/linux-amd64/SHA256SUMS`。
- 支持与 `build-macos.sh` 同款的 configure-stamp 增量跳过机制，便于 `test-configure-stamp.sh` 覆盖。

### 6.3 统一自包含校验脚本 `verify.sh`
- 将现有 `verify.sh`、`tests/check-build.sh` 与 `tests/verify-windows.sh` 收口为统一入口 `verify.sh <platform>`（内部按平台分派二进制链接审计，公共检查完全共享），**彻底不依赖系统 `ffmpeg`**：
  1. `-version` 与 `-L` 策略检查（必须含 `--disable-gpl`、`--disable-version3`、`--disable-network`、`--disable-autodetect`、`--enable-small` 等，且不含 `--enable-gpl` / `--enable-nonfree`；`-L` 输出必须声明 LGPL 2.1）。
  2. 与 `components.env` 的全量组件一致性（protocol/demuxer/decoder/encoder/muxer/parser/filter；注意 `FFMPEG_MUXERS` 中的 configure 名称 `pcm_f32le` 在 `ffmpeg -muxers` 输出里显示为 `f32le`，校验器须显式映射），且 protocol 严格只有 `file` 和 `pipe`，无 GPL-only 编码器，无 `ffplay`。
  3. 平台二进制依赖审计：
     - `macos-arm64`：`lipo`/`file` 确认为 arm64，`otool -L` 仅链接 `/usr/lib/*` 与 `/System/Library/*`。
     - `windows-amd64`：`dumpbin /headers` 确认为 x64 PE，`dumpbin /dependents` 仅链接 Windows 系统与 MSVC CRT DLL。
     - `linux-amd64`：`readelf -h` 确认为 x86-64 ELF，`readelf -d` 确认零 `NEEDED` 共享库。
  4. `SHA256SUMS` 与 `BUILD_INFO.txt` 一致性核验。
  5. **完全自包含的功能闭环**：
     - 用 Python 3（或 `gawk` 回退）直接合成 16-bit / 24-bit PCM WAV 测试音频，使用被测 sidecar 跑通全部 8 个内置转码预设（mp3 320k/V0、aac 256k、alac、flac -8、opus 160k、wav 16/24-bit），并用被测 `ffprobe` 验证编解码器及 `ffmpeg -f null -` 解码往返；
     - **新增 `rv-audio` 播放管道实测**：执行 `-c:a pcm_f32le -f f32le pipe:1` 输出非空合法字节流，防回退；
     - 若仓库已检出 `taglib/tests/data/`，额外对代表性格式样本（`dsf`/`shn`/`wv`/`mpc`/`wma`/`tta`/`aiff`/`aac`/`ogg`）做解码与探测冒烟检查。

### 6.4 `.github/workflows/ffmpeg.yml` 发布工作流
- **触发条件**：
  - `pull_request` / `push`（仅限 `scripts/build-ffmpeg/**` 路径变更）：只跑 3 平台构建与 `verify.sh`，上传临时 workflow artifact，**绝不发布 Release**（保持 `permissions: contents: read`）。
  - `workflow_dispatch`：接收输入 `release_tag`（可选字符串，例如 `ffmpeg-9.0.2-r1`）。当 `release_tag` 非空时，才执行 `publish` job。
- **构建矩阵**：`macos-arm64`（`macos-latest`）、`windows-amd64`（`windows-latest`）、`linux-amd64`（`ubuntu-latest` + `container: alpine:3.21`）。所有 job 均保持「仅缓存 `work/`、严禁缓存 `out/`」的防脏产物检查。
- **`publish` job**（仅在 `workflow_dispatch` 且 `release_tag != ''` 时运行，且仅限 `main` 分支，单独声明 `permissions: contents: write`）：
  1. 校验 `release_tag` 格式为 `^ffmpeg-[0-9]+\.[0-9]+(\.[0-9]+)?-r[0-9]+$`，且通过 `gh release view "$release_tag"` 确认**尚不存在**（强制不可变，防止覆盖历史版本）。
  2. 下载 3 平台 artifact，分别按统一结构打包为 `reelvox-ffmpeg-macos-arm64.tar.gz`、`reelvox-ffmpeg-windows-amd64.zip`、`reelvox-ffmpeg-linux-amd64.tar.gz`（包内根目录直接放置 `ffmpeg-<platform>[.exe]`、`ffprobe-<platform>[.exe]`、`BUILD_INFO.txt`、`SHA256SUMS`）。
  3. 校验并打包 `versions.env` 锁定的三份上游源码归档 + `scripts/build-ffmpeg/{build-macos.sh,build-windows.sh,build-linux.sh,versions.env,components.env,LICENSES/}` 为 `reelvox-ffmpeg-sources.tar.gz`（确保 LGPL 2.1 对应源码与二进制同处同一 Release）。
  4. 生成 `SHA256SUMS.txt` 以及一份可直接提交到主仓的 `sidecars.lock`（作为 Release 附件并输出到 job summary）。
  5. 调用 `gh release create "$release_tag" --latest=false` 发布正式的同仓独立 Release（不打 Pre-release 标签；用 `--latest=false` 仅防止抢占主应用 `reelvox` 版本的 GitHub 首页 "Latest" 标记）。

---

## 7. 消费侧：`sidecars.lock` 与跨平台拉取脚本

### 7.1 `scripts/build-ffmpeg/sidecars.lock` 格式
采用 JSON（Python 3.9+ 标准库原生解析，零第三方依赖，且可读可 diff）：

```json
{
  "schema_version": 1,
  "repo": "MunMunMiao/reelvox",
  "release_tag": "ffmpeg-9.0.2-r1",
  "versions": {
    "ffmpeg": "9.0.2",
    "lame": "3.100",
    "opus": "1.6.1"
  },
  "sources": {
    "asset": "reelvox-ffmpeg-sources.tar.gz",
    "sha256": "<64-hex>"
  },
  "platforms": {
    "macos-arm64": {
      "asset": "reelvox-ffmpeg-macos-arm64.tar.gz",
      "sha256": "<64-hex>",
      "binaries": {
        "ffmpeg-macos-arm64": "<64-hex>",
        "ffprobe-macos-arm64": "<64-hex>"
      }
    },
    "windows-amd64": {
      "asset": "reelvox-ffmpeg-windows-amd64.zip",
      "sha256": "<64-hex>",
      "binaries": {
        "ffmpeg-windows-amd64.exe": "<64-hex>",
        "ffprobe-windows-amd64.exe": "<64-hex>"
      }
    },
    "linux-amd64": {
      "asset": "reelvox-ffmpeg-linux-amd64.tar.gz",
      "sha256": "<64-hex>",
      "binaries": {
        "ffmpeg-linux-amd64": "<64-hex>",
        "ffprobe-linux-amd64": "<64-hex>"
      }
    }
  }
}
```

### 7.2 `scripts/fetch-ffmpeg.py` 行为规范
纯 Python 3.9+ 标准库（`urllib`、`hashlib`、`tarfile`、`zipfile`、`json`、`pathlib`、`tempfile`、`os`），支持 macOS / Windows / Linux 统一调用：

- **命令行接口**：
  - `python3 scripts/fetch-ffmpeg.py`：自动检测当前宿主平台并拉取到 `resources/binaries/`。
  - `--platform <macos-arm64|windows-amd64|linux-amd64>`：显式指定平台。
  - `--dest <dir>`：目标输出目录（默认 `<repo>/resources/binaries`）。
  - `--check`：只校验 `--dest` 中已有二进制是否与 `sidecars.lock` 哈希完全匹配，不联网。
  - `--from-dir <dir>`：离线模式，直接从本地目录（如 `scripts/build-ffmpeg/out/<platform>`）复制安装，方便开发者本地调试未发布的 FFmpeg 修改。
- **幂等与离线快路径**：若 `--dest` 下两个目标二进制均存在且 SHA-256 与 `sidecars.lock` 完全一致（Unix 下同时确保可执行位），直接返回 0，零网络请求。
- **安全下载与校验**：
  1. 兼容公开与私有仓库：若环境变量 `GITHUB_TOKEN` / `GH_TOKEN` 存在（CI 中默认注入 `secrets.GITHUB_TOKEN`），先通过 GitHub Releases API 按 tag 定位 asset ID 并以 `Accept: application/octet-stream` 下载；无 token 时直连 `https://github.com/<repo>/releases/download/<tag>/<asset>`，若返回 404/401 且本机有已登录的 `gh` CLI，则回退用 `gh release download` 获取。
  2. 下载至临时目录后先校验归档文件 SHA-256；不匹配立即失败删除。
  3. 仅提取白名单内的两个预期二进制文件名（显式拒绝任何含 `..` 或绝对路径的归档条目），提取后再逐一校验两份二进制的 SHA-256。
  4. Unix 上设置 `0o755`，然后原子替换（同目录临时文件 + `os.replace`）到 `--dest`。

---

## 8. 运行时写死解析与测试零外部依赖

### 8.1 `crates/rv-media/src/binaries.rs` 写死改造
彻底兑现「写死唯一内置组件、永远不调用外部的」原则：

1. **平台映射严格收紧为 3 项**：
   - 将原 `resolve_binary_triple` 重构为 `resolve_binary_platform(platform, arch)`，仅接受：
     - `("macos", "aarch64") => Ok("macos-arm64")`
     - `("windows", "x86_64") => Ok("windows-amd64")`
     - `("linux", "x86_64") => Ok("linux-amd64")`
     - 其余全部返回 `Err(BinaryResolveError::Unsupported(...))`。
   - 文件名函数：`resolve_binary_filename(tool, platform_id)` 返回 `ffmpeg-macos-arm64` / `ffmpeg-windows-amd64.exe` / `ffmpeg-linux-amd64`（`ffprobe` 同理）。
2. **彻底删除所有外部查找与环境变量覆盖**：
   - 删除 `allow_path_fallback`、`search_path`、`homebrew_fallback`、`cwd` 查找。
   - 生产代码中彻底删除对 `RV_FFMPEG_PATH`、`RV_FFPROBE_PATH`、`RV_RESOURCES_PATH` 的读取。
3. **唯一写死路径规则**：
   - **生产构建（`#[cfg(not(any(debug_assertions, test)))]`）**：
     - 唯一写死路径：`<current_exe_dir>/resources/binaries/<tool>-<platform>[.exe]`。
     - 三平台打包布局全部对齐到这一条路径：
       - macOS：`Reelvox.app/Contents/MacOS/reelvox` 同级保留既有符号链接 `Contents/MacOS/resources/binaries -> ../../Resources/binaries`（`scripts/bundle-macos.sh` 已实现），使 `<exe_dir>/resources/binaries/` 指向 `.app` 内部签名资源。
       - Windows：`<install_dir>/reelvox.exe` 旁为 `<install_dir>/resources/binaries/`。
       - Linux：`<install_dir>/reelvox` 旁为 `<install_dir>/resources/binaries/`。
     - 校验目标为普通可执行文件（Unix 检查执行位），否则直接返回 `BinaryResolveError::NotFound`，错误信息清晰列出该唯一预期路径。
   - **开发与测试构建（`#[cfg(any(debug_assertions, test))]`）**：
     - 先查 `<current_exe_dir>/resources/binaries/<tool>-<platform>[.exe]`（确保本地运行 `Reelvox.app` 等 dev-fast 打包产物时优先使用包内组件），仅当不存在时退回到 `<CARGO_MANIFEST_DIR>/../../resources/binaries/<tool>-<platform>[.exe]`（即 `scripts/fetch-ffmpeg.py` 拉取的工作区内置目录）。
     - 同样**绝不**查系统 `PATH`、Homebrew、`cwd` 或环境变量。
     - 缺少工作区二进制时，错误信息提示运行 `python3 scripts/fetch-ffmpeg.py`。
   - **单元测试内部桩（仅 `#[cfg(test)]`）**：
     - 仅在 `#[cfg(test)]` 保留一个内部线程局部覆盖（`with_test_binary_override` 或 `resolve_bundled_binary_in(tool, dir)`），供 `binaries.rs`、`cue_scan.rs`、`perf_bench.rs`、`probe_binaries.rs` 注入超时/坏输出/缓存失效测试桩，不依赖环境变量且完全不编入非测试构建。
4. **缓存保留**：保留既有的 `VERSION_CACHE` 和 `ENCODER_CACHE`（按 `(PathBuf, BinaryStamp)` 索引），`RESOLVED_PATH_CACHE` 可简化为 `OnceLock` 或轻量缓存。

### 8.2 `rv-audio` 与 `rv-taglib` 测试去外部依赖改造
遵循 `AGENTS.md §2` 依赖隔离（`rv-taglib` Tier 0、`rv-audio` Tier 2 均不得依赖 `rv-media`）：

- **`crates/rv-audio/src/test_support.rs` 与 `crates/rv-audio/tests/perf_and_stress.rs`**：
  - 删除 `RV_FFMPEG_PATH`、`PATH` 与 Homebrew 查找（包括删除 `path_ffmpeg()`）。
  - 改为固定解析 `<CARGO_MANIFEST_DIR>/../../resources/binaries/ffmpeg-<platform>[.exe]`；缺失时 panic 并提示执行 `python3 scripts/fetch-ffmpeg.py`。
  - 处理 `crates/rv-audio/src/decoder/ffmpeg/tests.rs:621` 的原始 ADTS `.aac` 夹具（原依赖系统 `ffmpeg` 的 `adts` muxer）：在不向生产 `components.env` 新增 `adts` 复用器的前提下，改由测试代码自行生成合法的 12 秒 ADTS `.aac`（例如在测试中从内置 sidecar 编码出的 `audio.m4a` 提取 AAC 原始帧并封装 7 字节 ADTS 头，或使用极小测试夹具文件——由实现者择简实现，确保与现有 CUE seek 边界断言完全等价）。
- **`crates/rv-taglib/src/lib.rs`**：
  - 删除 `RV_FFMPEG_PATH`、`PATH`、`Homebrew` 查找，改为固定指向 `<CARGO_MANIFEST_DIR>/../../resources/binaries/ffmpeg-<platform>[.exe]`。
  - 将 8 处 `-f lavfi -i sine=...` 替换为纯 Rust 写入临时 PCM WAV 的小工具函数（与 `rv-audio` 的 `write_pcm_wav` 同模式），再由内置 sidecar 将该 WAV 转码为目标 `mp3` / `flac` / `m4a`（aac/alac）/ `opus`。

---

## 9. CI、打包与纯 MIT 许可证收口

### 9.1 CI 与打包工作流改造
- **`.github/actions/linux-deps/action.yml`**：
  - 从 `apt` 安装清单中删除 `ffmpeg`；删除 `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH` 环境变量导出。
- **`.github/workflows/ci.yml` 与 `.github/workflows/cache-warm.yml`**：
  - 删除 macOS 的 `brew install ffmpeg`、Windows 的 `choco install ffmpeg` 及所有 `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH` 导出。
  - 在 `lint` / `test` / `release-build` 增加统一一步：通过 `actions/cache` 缓存 `resources/binaries/`（key 为 `sidecars-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('scripts/build-ffmpeg/sidecars.lock') }}`），随后运行 `python3 scripts/fetch-ffmpeg.py`（传入 `GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}`；命中缓存时脚本校验哈希后直接离线返回 0）。
- **`.github/workflows/bundle.yml`**：
  - **移除** `sidecars` job（不再 `uses: ./.github/workflows/ffmpeg.yml`），3 个打包 job 直接并行启动。
  - `macos`（`macos-arm64`）、`windows`（`windows-amd64`）、`linux`（`linux-amd64`）三者各自运行 `python3 scripts/fetch-ffmpeg.py --platform <id>` 拉取预发布制品到 `resources/binaries/`。
  - **Linux 打包正式内置 sidecar**：复制 `resources/binaries/ffmpeg-linux-amd64` 与 `ffprobe-linux-amd64`（`chmod +x`）、复制 `LICENSE`、`licenses/taglib/` 与 `scripts/build-ffmpeg/{build-macos.sh,build-windows.sh,build-linux.sh,versions.env,components.env,sidecars.lock,LICENSES/}`，执行 `check-bundle-resources.py --stage "$stage" --platform linux --require-sidecars`。
  - macOS（`scripts/bundle-macos.sh`）与 Windows 打包同步改为复制 `LICENSE`（移除 `CC0-1.0.txt` / `PUBLIC-DOMAIN.md`）以及更新后的 `scripts/build-ffmpeg/` 清单，macOS 签名目标改为 `ffmpeg-macos-arm64` / `ffprobe-macos-arm64`。

### 9.2 纯 MIT 许可证与全仓 CC0 清理
- **仓库根目录**：
  - 新增 `LICENSE`：标准 MIT License 文本，版权行 `Copyright (c) 2026 MunMunMiao`。
  - 删除 `CC0-1.0.txt` 与 `PUBLIC-DOMAIN.md`。
- **Cargo 与 `cargo-deny`**：
  - 根 `Cargo.toml` `[workspace.package]` 新增 `license = "MIT"`（保留 `publish = false`，因暂不向 crates.io 发包）。
  - 全部 workspace 成员 crate（`xtask`、`rv-*`、`rv-plugin-*`）添加 `license.workspace = true`；非成员 patch crate `crates/rig-sqlite-compat/Cargo.toml` 添加 `license = "MIT"`。
  - `deny.toml` 移除 `[licenses] private = { ignore = true }`，让 `cargo deny check` 严格覆盖所有自有 crate 与第三方 crate。
- **UI、多语言文案与内置技能**：
  - `crates/rv-ui/src/settings/about.rs`：将 `"Reelvox · CC0 1.0"` 与 `include_str!("../../../../CC0-1.0.txt")` 更新为 `"Reelvox · MIT"` 与 `include_str!("../../../../LICENSE")`。
  - `crates/rv-ui/src/settings/search_index.rs`：将检索关键词 `"CC0"` 更新为 `"MIT"`。
  - `messages/parts/settings.*.json`（全部 10 个语种）：将 `settings.about.legal.own` 从 CC0 放弃版权说明更新为 MIT 许可说明（同时注明第三方组件各自适用原有许可）。
  - `assets/skills/*/SKILL.md`（全部 7 个内置技能）：**删除** frontmatter 中的 `license: CC0-1.0` 行（内置技能默认归属根目录 MIT `LICENSE`，UI 自动隐藏空行；`crates/rv-ai/src/skills.rs` 与 UI 保留对用户导入第三方技能的可选 `license` 解析与展示）。
- **第三方许可通知文档**：
  - `licenses/taglib/NOTICE.txt`：移除 CC0 措辞，改为说明 MIT 许可边界不覆盖 TagLib（MPL-1.1）与 utfcpp（BSL-1.0）。
  - `scripts/build-ffmpeg/LICENSES/SOURCE_OFFER.md` 与 `LAME-NOTICE.md`：移除 CC0 措辞改为 MIT 边界说明；补充 `linux-amd64`、`build-macos.sh` / `build-windows.sh` / `build-linux.sh` 与同仓 Release `reelvox-ffmpeg-sources.tar.gz` 对应源码说明，并在 Windows/Linux CI 实跑绿灯后同步状态文案。
- **`licenses/check-bundle-resources.py`**：
  - `BASE_FILES` 将 `CC0-1.0.txt`、`PUBLIC-DOMAIN.md` 替换为 `LICENSE`；并在暂存校验中禁止出现 `CC0-1.0.txt` / `PUBLIC-DOMAIN.md`。
  - `FFMPEG_FILES` 更新为包含 `build-macos.sh`、`build-windows.sh`、`build-linux.sh`、`versions.env`、`components.env`、`sidecars.lock` 与 `LICENSES/*`。
  - `SIDECARS_BY_PLATFORM` 覆盖全部 3 个平台（`macos` -> `binaries/ffmpeg-macos-arm64` 等、`windows` -> `resources/binaries/ffmpeg-windows-amd64.exe` 等、`linux` -> `resources/binaries/ffmpeg-linux-amd64` 等），移除“Linux 禁止携带 FFmpeg”的旧规则。
  - 新增两项自动一致性门禁：
    1. 仓库完整性模式校验 `sidecars.lock` 中的 `versions.{ffmpeg,lame,opus}` 与 `versions.env` 一致；
    2. `--stage ... --require-sidecars` 模式核验暂存目录内每个 sidecar 的实际 SHA-256 等于 `sidecars.lock` 锁定值。
- **文档与决策记录更新**：
  - 更新 `docs/project-decisions.md` `#7`（记录三平台内置、写死零回退、同仓预发布 Release）与 `#11`（记录正式启用 MIT 许可）。
  - 更新 `AGENTS.md`（§6 路径规则、平台清单、移除 `RV_FFMPEG_PATH` 说明）、`README.md`（本地开发首次运行 `python3 scripts/fetch-ffmpeg.py` 与 MIT 许可说明）、`docs/ci.md`。

---

## 10. 三阶段落地顺序（无 CI 死锁 & 首批 Release 许可一次到位）

*（设计者决策：由原两阶段调整为三阶段，解决评审指出的「`ffmpeg-9.0.2-r1` 源码包不能包含过期 CC0/双平台声明」与「`ci.yml` 不能在 Release 发布前就消费它」两项耦合。）*

1. **阶段 0（纯 MIT 许可收口）**：
   - 新增根 `LICENSE`（MIT），删除 `CC0-1.0.txt` 与 `PUBLIC-DOMAIN.md`；
   - 更新根 `Cargo.toml`、全部 crate `Cargo.toml`、`deny.toml`、`about.rs`、`search_index.rs`、10 语种 `messages/parts/settings.*.json`、7 个 `assets/skills/*/SKILL.md`（删除 `license:`）、`licenses/taglib/NOTICE.txt`、`SOURCE_OFFER.md`/`LAME-NOTICE.md`（去 CC0）、`scripts/bundle-macos.sh`、`bundle.yml`、`check-bundle-resources.py` 与 `docs/project-decisions.md #11`。
   - 此阶段暂不改变 FFmpeg 构建与消费方式，`ci.yml` 立即全绿。
2. **阶段 1（三平台 FFmpeg 构建、`components.env` 补齐 → 发布不可变 `ffmpeg-9.0.2-r1`）**：
   - 按 §6.1 补齐 `components.env`（含 `pcm_f32le` 编码/复用器、`caf` 等）；
   - 落地 `build-macos.sh`、`build-windows.sh`、`build-linux.sh`、统一自包含 `verify.sh`（含 `f32le pipe:1` 实测）及脚本单测；
   - 更新 `SOURCE_OFFER.md`、`LAME-NOTICE.md` 为三平台与新脚本名，并更新 `.github/workflows/ffmpeg.yml`（新增 `linux` 与 `publish` job）；同步放宽/过渡 `check-bundle-resources.py` 与 `bundle.yml` 对新脚本名的引用以保持阶段 1 合入时 `ci.yml` 全绿。
   - 合入 `main` 后，手动触发 `ffmpeg.yml`（`release_tag: ffmpeg-9.0.2-r1`），产出含准确 MIT/三平台声明与完整源码归档的不可变 Release `ffmpeg-9.0.2-r1` 及生成的 `sidecars.lock`。
3. **阶段 2（切换锁文件拉取、写死运行时、测试与打包）**：
   - 提交含真实 SHA-256 的 `scripts/build-ffmpeg/sidecars.lock` 与 `scripts/fetch-ffmpeg.py`；
   - 改造 `crates/rv-media/src/binaries.rs` 为写死唯一路径零外部回退；
   - 迁移 `rv-audio`、`rv-taglib` 测试完全摆脱系统 `ffmpeg` 与 `-f lavfi`；
   - 切换 `ci.yml`、`cache-warm.yml`、`bundle.yml`、`bundle-macos.sh`、`.github/actions/linux-deps/` 与 `licenses/check-bundle-resources.py`（启用三平台 `--require-sidecars` + `sidecars.lock` 哈希强校验）；
   - 更新 `AGENTS.md`、`README.md`、`docs/ci.md` 与 `docs/project-decisions.md #7`；验证全部三平台 CI 与 `scripts/guardrails.sh --full` 通过。

---

## 11. 留给实现计划与构建者的自由度（Left to the Builder）

以下实现细节由后续 `writing-plans` 与实施者在满足上述约束下自主决定，无需再次向用户确认：

- `build-linux.sh` 与 `build-macos.sh` 是复用一份公共 helper（如 `common.sh`）还是各自保持独立易读，以及具体采用的 `alpine:3.21` 镜像 digest 锁定方式。
- `verify.sh` 内部各平台检查是单文件分派还是拆分为内部子函数/库文件（只要对外保持统一的 `verify.sh <platform>` 入口并通过 `test-build-scripts.sh` / `test-verify-negative.sh`）。
- `rv-audio` 测试中 12 秒原始 ADTS `.aac` 夹具的具体生成方式（纯 Rust 从 sidecar 编码的 M4A 封装 ADTS 帧 vs 极小静态夹具）。
- `crates/rv-media/src/binaries.rs` 内部缓存结构是否简化为 `OnceLock` 或保留 `BoundedLru`，以及 `#[cfg(test)]` 内部桩的具体函数签名。
- `scripts/guardrails.sh`、`README.md` 与 `docs/ci.md` 中对 `python3 scripts/fetch-ffmpeg.py` 的具体文案提示。
