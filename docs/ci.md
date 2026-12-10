# 持续集成与打包工作流

本文件说明 `.github/workflows/` 下的四个纯 Rust GPUI 桌面工作区 GitHub Actions 工作流（`ci.yml`、`cache-warm.yml`、`ffmpeg.yml`、`bundle.yml`）、仓库级反漂移门禁 `scripts/guardrails.sh`、可选签名密钥，以及在本地 macOS 上复现 CI 检查的完整命令。

> **架构基线说明**：当前工作区已完全迁移为纯 Rust（edition 2024）+ `gpui-kit` 0.13.0 桌面应用（`reelvox` 二进制位于 `crates/rv-ui`）。仓库中不再存在 `src-tauri`、Node/npm、Vite、Paraglide 或 `rv-api`；多语言目录由 `crates/rv-i18n/build.rs` 在编译期直接合并 `messages/parts/<area>.<locale>.json` 到 `$OUT_DIR`。工程规范详见根目录 [AGENTS.md](../AGENTS.md)。

这些工作流均只使用 GitHub Actions，权限最小化为只读仓库（`permissions: contents: read`），不自动创建 GitHub Release，也不自动对外发布安装包。

---

## 工作流一览

### 1. `ci.yml`

在 `pull_request` 以及推送到 `main` / `master` 分支时触发。每个 job 均设置 `timeout-minutes`，通过 `concurrency.cancel-in-progress` 自动取消同一引用上的旧运行；矩阵均设置 `fail-fast: false`。

| Job | Runner | `needs` | 检查内容 |
| :--- | :--- | :--- | :--- |
| `checks` | `ubuntu-latest` | 无 | `bash scripts/guardrails.sh --selftest`、`bash scripts/guardrails.sh`（快速门禁已包含 `cargo fmt --check` 与 `actionlint`）、`cargo deny check`、`cargo machete`、两种 `rv-ui` feature 组合的严格 Clippy、rustdoc、两个 FFmpeg 构建脚本检查与 `licenses/check-bundle-resources.py` |
| `lint` | `macos-latest`、`ubuntu-latest`、`windows-latest` | `checks` | `cargo clippy --workspace --all-targets` 与 `cargo clippy --workspace --lib --bins`，只传 `-D warnings` |
| `test` | `macos-latest`、`ubuntu-latest`、`windows-latest` | `checks` | nextest、doctests、macOS/Linux 离屏 GPU 测试，以及构建后的 clean-tree 断言 |
| `msrv` | `ubuntu-latest` | 无 | 从 `rv-core` 的 Cargo metadata 读取继承的工作区 `rust-version`，安装对应工具链，执行 `cargo check --workspace --locked`，覆盖整个工作区 |
| `release-build` | `macos-latest`、`ubuntu-latest`、`windows-latest` | `checks` | 仅 `github.ref == 'refs/heads/main'` 时执行 `cargo build --release --locked`；PR 和 `master` 推送不构建 release |

`checks` 中两种 feature 组合只在 Ubuntu 检查，不在三平台矩阵重复执行：

```bash
cargo clippy -p rv-ui --all-targets --features test-support -- $CLIPPY_FLAGS
cargo clippy -p rv-ui --all-targets --no-default-features --features devtools,test-support -- $CLIPPY_FLAGS
```

所有 Clippy 步骤共用 `CLIPPY_FLAGS`，其值只有 `-D warnings`：lint 只在根 `Cargo.toml` 的 `[workspace.lints]` 与 `clippy.toml` 中定义一次（决策 #32），`scripts/guardrails.sh` 传同一个参数。`-D warnings` 把其中 warn 级的 lint（如 `unreachable_pub`、`missing_debug_implementations`、`clippy::allow_attributes`）变为错误，含义见 AGENTS.md §5。工具版本固定：`cargo-deny@0.22.2`、`cargo-machete@0.10.1`、`cargo-nextest@0.9.152`，actionlint `1.7.12` 按版本与 SHA-256 校验下载。`checks` 还运行 `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`、`bash scripts/build-ffmpeg/tests/test-build-scripts.sh`、`bash scripts/build-ffmpeg/tests/test-configure-stamp.sh` 与 `python3 licenses/check-bundle-resources.py`。

`test` 的可移植测试与 doctest 命令分别为：

```bash
cargo nextest run --locked --workspace --profile ci -E 'not binary(=rendering)'
cargo test --locked --doc --workspace
```

这些 CI 命令均继承工作流环境 `CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`、`CARGO_INCREMENTAL=0`。nextest 使用 `.config/nextest.toml` 的 CI profile：启动 FFmpeg/FFprobe 或真实音频设备的测试按二进制和模块路径归入串行的 `media-tools` 分组（rv-ui 的 dock-tool 测试按名称模式选择，由 `nextest_media_tools_filter_covers_every_ffmpeg_dock_tool_test` 守护），其余测试完全并行。独立 rendering harness 不交给 nextest：profile 的 `default-filter = 'not binary(=rendering)'` 与命令行过滤取交集。

关键设计细节：

- **快速反漂移门禁**：首次编译小型 `xtask` runner，热运行通常不足 5 秒。覆盖 crate DAG/GPUI 隔离、unsafe 边界、焦点绑定顺序与模块行数棘轮、10 语言 × 9 领域 i18n 一致性、组件边界、工具链/MSRV 一致性、进程启动边界、公共契约边界八条规则，并拒绝提交合并后的 message catalogs。`--selftest` 运行 Rust 与 shell 变异自测。
- **原生构建环境**：递归检出 TagLib/utfcpp；macOS 安装 CMake、Ninja、FFmpeg；Linux 安装 CMake、Ninja、pkg-config、FFmpeg、ALSA/字体/X11/Wayland 开发库及 Vulkan/lavapipe，并保留 `fonts-noto-core` 和 `fonts-noto-cjk`；Windows 使用 x64 MSVC 与 Chocolatey 的 CMake、Ninja、FFmpeg。各平台设置 `RV_FFMPEG_PATH` 和 `RV_FFPROBE_PATH`。
- **离屏 GPU 像素探针**：`test` 在 macOS（Metal）和 Linux（WGPU/lavapipe）上、`crates/rv-ui/tests/rendering.rs` 存在时执行 `cargo test --locked -p rv-ui --features test-support --test rendering`。Windows 缺少当前 GPUI 的无头渲染器，跳过此步。
- **clean-tree 断言**：保留在 `test`，全部测试完成后通过 `git status --porcelain` 检查构建是否污染仓库。Windows 继续归一化 `scripts` 下 `.sh`/`.env` 的行尾；`.gitattributes` 本身也固定这些文件为 LF。

### 2. `cache-warm.yml` 与缓存策略

在推送到 `main`、每天 **02:43 UTC**（`43 2 * * *`）及 `workflow_dispatch` 时触发。job `cache-warm` 使用 macOS/Ubuntu/Windows 原生矩阵，`fail-fast: false`，之后由 `prune` job 清理旧缓存；没有任何其他 workflow 依赖它们；其失败不阻塞 CI 或打包。

预热递归检出子模块，安装与 CI 相同的原生依赖，按仓库固定工具链依次执行下列命令，**只编译测试二进制，绝不执行测试**：

```bash
cargo fetch --locked
cargo build --locked --workspace --tests
cargo build --locked -p xtask
```

预热也设置上述三个 Cargo 体积控制环境变量。缓存分为三层：

- **Rust 依赖缓存**：`Swatinem/rust-cache` 在 `checks`、`lint`、`test`、`release-build` 和预热中共用 `shared-key: reelvox-${{ runner.os }}-${{ runner.arch }}`，让独立预热能供 CI 恢复；action 继续按 Rust 工具链、Cargo 配置及锁文件区分缓存。所有步骤设置 `cache-bin: false`，不缓存 `~/.cargo/bin`；`cache-workspace-crates: false`，工作区自身的产物不保留。`checks`/`release-build` 只恢复（`save-if: false`），`lint`/`test` 与预热采用默认保存。`lint`/`test` 同时设置 job 级 `CACHE_ON_FAILURE: 'true'` 和输入 `cache-on-failure: true`：固定版本 action 会根据该输入重写环境变量，二者一致才能使失败后的保存生效。已有精确键命中时 action 不重写缓存。实现依据：[固定版本 rust-cache](https://github.com/Swatinem/rust-cache/tree/d1527c8f67ef9af357290475d4af4b0fab8f12e0)。
- **独立 TagLib 缓存**：`lint`、`test` 和预热在构建前将 `git submodule status taglib | awk '{print $1}'` 写入 `TAGLIB_SHA`，通过 `actions/cache` 缓存 `target/taglib`，键为 `${{ runner.os }}-${{ runner.arch }}-taglib-${{ env.TAGLIB_SHA }}`；该目录按 target/profile 存放 CMake 输出。它在 Rust cache 恢复之后恢复，并在 Rust cache 清理之前保存。TagLib 使用 `actions/cache` 默认的成功后保存；Rust 的失败保存选项不作用于这个独立缓存。预热没有测试步骤，因此测试失败不会阻止预热保存。
- **Linux 软件包缓存**：`ci.yml` 与预热的 Linux 步骤统一调用本地 composite action `.github/actions/linux-deps`（包列表只在这里维护）。它把下载的 `.deb` 缓存在 `/tmp/apt-archives`，键为 `apt-<os>-<arch>-<runner 镜像版本与 action 文件的哈希>`，并按 `apt-<os>-<arch>-` 前缀回退，缺的包才下载。只有预热写缓存（`save-cache: "true"`），`ci.yml` 只恢复。命中时仍执行 `apt-get update` 与解包安装。

`prune` job 在矩阵结束后运行，是仓库里唯一持有 `actions: write` 的 job：按 ref 和“去掉末尾哈希的键名”分组，每组只保留最新一份缓存。它是事后清理，不是硬上限：锁文件变化后、下次清理前总量可能暂时超过配额，超出部分由 GitHub 按最久未访问淘汰。

---

### 3. `ffmpeg.yml`

为三个桌面分发目标构建纯音频 LGPL 2.1+ sidecar（`ffmpeg` 与 `ffprobe`）：Apple Silicon macOS（`macos-arm64`）、Windows x64（`windows-amd64`）与静态 Linux x64（`linux-amd64`）。

| 平台目标 | Runner | 构建脚本 | 产物校验 |
| :--- | :--- | :--- | :--- |
| `macos-arm64` | `macos-latest` | `scripts/build-ffmpeg/build-macos.sh` | `scripts/build-ffmpeg/verify.sh` 与 `tests/test-verify-negative.sh`（Mach-O arm64 架构、动态库依赖、`components.env` 组件一致、LAME 解码符号剔除与编解码及负向验证） |
| `windows-amd64` | `windows-latest` | `scripts/build-ffmpeg/build-windows.sh`（MSVC + MSYS2 `MINGW64` `path-type: inherit`，裁剪 LAME `mpglib` 并校验 `mp3lame.lib`） | `scripts/build-ffmpeg/verify.sh`（LGPL 策略、`components.env` 组件一致、`dumpbin` PE x64 与系统/CRT DLL 依赖校验、`SHA256SUMS` 与 8 预设编解码回环验证） |
| `linux-amd64` | `ubuntu-latest` | `scripts/build-ffmpeg/build-linux.sh`（Alpine/musl 静态 ELF，裁剪 LAME `mpglib`） | `scripts/build-ffmpeg/verify.sh`（静态 ELF / 无 `NEEDED` 依赖、`components.env` 组件一致、`SHA256SUMS` 与编解码回环验证） |

- **触发条件**：`workflow_dispatch`（可选传入 `release_tag` 发布只包含 sidecar 资产与源码归档的不可变 Release）、`scripts/build-ffmpeg/**` 变更的 `pull_request` / 默认分支 `push`，以及 `workflow_call`（供 `bundle.yml` 复用）。
- **缓存边界**：仅缓存 `scripts/build-ffmpeg/work`（上游归档、LAME/Opus 前缀与中间编译树），缓存键绑定 `versions.env`、`components.env` 及对应平台 `build-*.sh` 的哈希；**严禁缓存 `scripts/build-ffmpeg/out/`**，工作流在构建前显式断言 `out/` 不存在，确保上传的 `ffmpeg-<platform>` artifact 必由当次运行生成并校验。

---

### 4. `bundle.yml`

仅限手动触发（`workflow_dispatch`），调用 `ffmpeg.yml` 获取 Apple Silicon 与 Windows x64 的音频 sidecar，随后构建原生 GPUI 发布包并作为 workflow artifact 上传：

| Job | Runner | 打包内容与输出 Artifact |
| :--- | :--- | :--- |
| `macos` (`aarch64-apple-darwin`) | `macos-latest` | `cargo build --release --locked` 生成 `target/release/reelvox`；调用 `scripts/bundle-macos.sh --release --no-build --require-sidecars` 组装 `Reelvox.app`（从 `Cargo.toml` 读取版本，含 `Contents/Resources/binaries` 与软链、`icon.icns`、`assets/skills`、`licenses/taglib`、`LICENSE` 及 `scripts/build-ffmpeg` 源码要约材料，并执行 `check-bundle-resources.py --stage`）；可选 Developer ID 签名后生成 `bundle-aarch64-apple-darwin`（`.dmg`） |
| `windows` (`x86_64-pc-windows-msvc`) | `windows-latest` | 构建 `target/release/reelvox.exe`；组装含 `resources/binaries`、`resources/icons/icon.ico`、`assets/skills`、`licenses/taglib`、`LICENSE` 与 `scripts/build-ffmpeg`（含 `components.env`）材料的目录，运行 `check-bundle-resources.py --stage --platform windows --require-sidecars` 后压缩为 `bundle-x86_64-pc-windows-msvc`（`.zip`） |
| `linux` (`x86_64-unknown-linux-gnu`) | `ubuntu-latest` | 构建 `target/release/reelvox`；组装应用目录（含 `assets/skills`、`licenses/taglib`、`LICENSE`；Linux 运行时使用系统 `PATH` 或 `RV_FFMPEG_PATH` 下的 `ffmpeg`/`ffprobe`，**不随包分发** FFmpeg sidecar 或 `scripts/build-ffmpeg/`），运行 `check-bundle-resources.py --stage --platform linux` 后打包为 `bundle-x86_64-unknown-linux-gnu`（`.tar.gz`） |

---

## 仓库密钥与第三方 Action 锁定

### 可选密钥（无需任何 Secret 即可运行全部工作流）

`ci.yml`、`cache-warm.yml` 与 `ffmpeg.yml` 不读取任何 Secret；`bundle.yml` 在未配置签名密钥时自动产出未签名安装包：

| Secret | 用途 | 未配置时行为 |
| :--- | :--- | :--- |
| `CSC_LINK` | macOS Developer ID Application 证书（base64 编码的 `.p12`） | 跳过 `codesign`，产出未签名 `.dmg` |
| `CSC_KEY_PASSWORD` | 上述 `.p12` 证书导入密码 | 同上 |

### 第三方 Action 提交 SHA 固定策略

所有外部 action 的 `uses:` 均固定到 40 位 commit SHA 并注释对应版本标签；`bundle.yml` 的 `./.github/workflows/ffmpeg.yml` 是同一提交内的本地 reusable workflow 引用，不带 SHA：

| Action | 固定版本 |
| :--- | :--- |
| `actions/checkout` | `v7.0.1` |
| `actions/cache` | `v6.1.0` |
| `actions/upload-artifact` | `v7.0.2` |
| `actions/download-artifact` | `v8.0.2` |
| `msys2/setup-msys2` | `v2.33.0` |
| `ilammy/msvc-dev-cmd` | `v1.13.0` |
| `Swatinem/rust-cache` | `v2.9.3` |
| `taiki-e/install-action` | `v2.90.11` |
| `dtolnay/rust-toolchain` | `v1`（注释规范为 `v1.0.0`） |

---

## 在 macOS 上本地复现 CI 检查

```bash
# 1. 快速结构反漂移门禁 + 规则变异自测（首次编译 xtask）
bash scripts/guardrails.sh --selftest

# 2. FFmpeg 构建脚本与打包许可校验（支持 /bin/bash 3.2 与 Homebrew bash 5）
bash scripts/build-ffmpeg/tests/test-build-scripts.sh
bash scripts/build-ffmpeg/tests/test-configure-stamp.sh
python3 licenses/check-bundle-resources.py

# 3. 推送前门禁（pre-push 钩子运行的同一命令）：所有严格 Clippy 组合，含 x86_64-pc-windows-gnu 交叉检查，以及 cargo machete
bash scripts/guardrails.sh --lint

# 4. 完整 Rust 工作区门禁（--lint + cargo deny + nextest/doctests + rendering + rustdoc + FFmpeg 检查）
bash scripts/guardrails.sh --full

# 5. 离屏 GPU 像素探针验证（Metal 无头渲染）
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked -p rv-ui --features test-support --test rendering

# 5. 锁定依赖的 Release 构建（CI 中仅 main 执行）
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo build --release --locked

# 6. （可选）本地构建并校验 Apple Silicon LGPL FFmpeg sidecar
scripts/build-ffmpeg/build.sh aarch64-apple-darwin
scripts/build-ffmpeg/verify.sh aarch64-apple-darwin
```

`--full` 检测 `cargo nextest --version`：可用时运行与 CI 完全一致的 nextest 命令，再执行 doctests；不可用时明确打印原因并回退到 `cargo test --locked --workspace`，随后仍执行 doctests。日志说明实际选择的路径；nextest 测试失败直接使门禁失败，不会改走 fallback。离屏渲染与 FFmpeg 脚本检查保留。供应链检查 `cargo deny check` 与 `--selftest` 仍需单独运行。

## 在本地验证另一平台（verify another platform locally）

以下命令已在这台 macOS 开发机验证可用。它们是 **developer convenience（开发便利工具），不是权威验证**。权威结果来自 GitHub Actions 的原生 runner 矩阵：GNU cross target 无法复现 MSVC CRT 行为，容器也没有 GPU、音频设备或 runner 字体。

Linux 容器使用独立的命名 volume 保存 Cargo 产物：

```bash
docker run --rm -v "$PWD":/w -v rv-linux-target:/tmp/lt -w /w \
  -e CARGO_TARGET_DIR=/tmp/lt -e CARGO_PROFILE_DEV_DEBUG=0 \
  -e CARGO_PROFILE_TEST_DEBUG=0 -e CARGO_INCREMENTAL=0 rust:1.100-bookworm bash -c '
  export PATH=/usr/local/cargo/bin:$PATH
  apt-get update -qq >/dev/null 2>&1
  apt-get install -y -qq cmake ninja-build pkg-config g++ ffmpeg \
    libasound2-dev libfontconfig1-dev libfreetype-dev libxkbcommon-dev \
    libxkbcommon-x11-dev libxcb1-dev libx11-dev libwayland-dev \
    libvulkan1 mesa-vulkan-drivers >/dev/null 2>&1
  cargo test --workspace --lib
'
```

Windows GNU cross-target Clippy（使用本机已安装的 target 与交叉 C/C++ 工具链）：

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0
CARGO_TARGET_DIR=/tmp/wingnu-target cargo clippy \
  --target x86_64-pc-windows-gnu --workspace --all-targets -- -D warnings
```

容器以 **root** 身份运行，而 root 绕过文件权限，所以断言「权限拒绝」的测试在那里会误报失败（`rv-secrets` 的 `try_prune_logs_propagates_permission_denied_and_ignores_not_found`、`rv-taglib` 的 `unicode_paths_multiple_pictures_and_read_only_failures_preserve_existing_tags`）。

跑测试时用 `setpriv` 去掉 DAC 覆盖能力，容器里的权限语义就和 CI 的 `runner` 用户一致了：

```
setpriv --bounding-set=-dac_override,-dac_read_search \
  /usr/local/cargo/bin/cargo test --workspace --lib
```

这样全量单元测试应当 0 失败。看到权限类失败先确认是不是 root 造成的，**不要据此改测试**。

## 许可合规提醒

公开分发安装包前，请确保随包附带与实际二进制一致的第三方许可及源码获取说明：
- TagLib 2.3.2（MPL 1.1）与 utfcpp（BSL 1.0）：见 `licenses/taglib/`（`NOTICE.txt`、`MPL-1.1.txt`、`UTFCPP-LICENSE.txt`）。
- 纯音频 FFmpeg 9.0.2（LGPL 2.1+）、LAME 3.100（macOS 与 Windows `build-windows.sh` 均剔除内嵌 `mpglib` 解码器；Windows 路径仍需在 `windows-latest` 上通过 `ffmpeg.yml` 实测确认）与 Opus 1.6.1：固定版本与校验和见 `scripts/build-ffmpeg/versions.env`，组件白名单见 `scripts/build-ffmpeg/components.env`，随包源码说明见 `scripts/build-ffmpeg/LICENSES/SOURCE_OFFER.md`（仅 macOS/Windows 安装包附带；Linux 使用系统 FFmpeg）。
