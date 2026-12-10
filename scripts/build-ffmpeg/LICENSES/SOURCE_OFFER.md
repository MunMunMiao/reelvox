# Audio sidecars: source and build information

Reelvox ships `ffmpeg` and `ffprobe` as separate executables for `macos-arm64`, `windows-amd64`, and `linux-amd64`. Its audio-only FFmpeg configuration disables FFmpeg's optional GPL and version-3 components. The bundled `LGPL-2.1.txt` is FFmpeg's `COPYING.LGPLv2.1`; FFmpeg's own license notice permits LGPL 2.1 or later. The executables also link LAME and Opus. Read `LAME-NOTICE.md` (including the mpglib licensing caveat) and `libopus-NOTICE.md` for those components. The application's MIT license does not cover any of them.

## Matching upstream source

| Component | Release archive | SHA-256 |
|---|---|---|
| FFmpeg 9.0.2 | https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz | 8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e |
| LAME 3.100 | https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz | ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e |
| Opus 1.6.1 | https://downloads.xiph.org/releases/opus/opus-1.6.1.tar.gz | 6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1 |

The macOS and Linux builds configure the unmodified upstream archives; `build-windows.sh` applies local build-flag patches to LAME's `configMS.h` and `Makefile.MSVC` to strip `mpglib` before running `nmake`. `scripts/build-ffmpeg/versions.env` pins the upstream versions, hashes, `MACOS_MIN`, and `ALPINE_IMAGE`, and `scripts/build-ffmpeg/components.env` defines the shared audio-only component allowlist. `build-macos.sh` (`macos-arm64`), `build-windows.sh` (`windows-amd64`), and `build-linux.sh` (`linux-amd64`, Alpine/musl static x86_64 ELF) contain the build commands for each target. On macOS and Linux, `--disable-decoder` is a LAME configure option, not an FFmpeg option: the LAME encoder and FFmpeg's native MP3 decoding remain enabled. The Windows build uses LAME's MSVC makefile with `mpglib` stripped. Do not pair one target's build metadata (`BUILD_INFO.txt` / `SHA256SUMS`) with another target's binaries. All three build scripts, `versions.env`, `components.env`, and `LICENSES/` are included in the application resources; all three build scripts always verify archive SHA-256 hashes and verify the FFmpeg archive signature when `gpg` is available.

## Redistribution

Prebuilt sidecar archives (`reelvox-ffmpeg-macos-arm64.tar.gz`, `reelvox-ffmpeg-windows-amd64.zip`, `reelvox-ffmpeg-linux-amd64.tar.gz`), `SHA256SUMS.txt`, and the matching source bundle `reelvox-ffmpeg-sources.tar.gz` (containing the verified FFmpeg, LAME, and Opus upstream source archives plus `scripts/build-ffmpeg/{build-macos.sh,build-windows.sh,build-linux.sh,versions.env,components.env,LICENSES/}`) are hosted together on the same GitHub Release in `MunMunMiao/reelvox` (tagged `ffmpeg-<FFMPEG_VERSION>-r<REV>`).

Provide recipients with the matching source archives (`reelvox-ffmpeg-sources.tar.gz`), these build scripts, the target's `BUILD_INFO.txt` and `SHA256SUMS`, and any patches used, on the same medium or from the same download location as the binaries. Match the actual sidecar hashes before pairing an installer with source. The installed notices are not substitutes for corresponding source, and the upstream links above are not a written offer to provide it later. For TagLib and its nested utfcpp checkout, see `licenses/taglib/NOTICE.txt`.

FFmpeg's upstream sources include JPEG DCT routines by Thomas G. Lane. For those routines: this software is based in part on the work of the Independent JPEG Group. Consult FFmpeg's `LICENSE.md` and the individual source notices when changing the components included in a build.
