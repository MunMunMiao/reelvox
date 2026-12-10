#!/usr/bin/env python3
"""Verify bundled license, notice, and FFmpeg source-offer resources.

Default mode (no --stage):
  1. Verifies repository license files, TagLib/utfcpp submodule byte-equality,
     versions.env <-> SOURCE_OFFER.md / libopus-NOTICE.md parity, and
     licenses/taglib/NOTICE.txt path accuracy.
  2. Statically audits scripts/bundle-macos.sh and .github/workflows/bundle.yml
     so macOS, Windows, and Linux packaging stay aligned with these rules.

Staged-bundle mode (--stage <dir> --platform macos|windows|linux [--require-sidecars]):
  1. Runs the repository integrity checks above.
  2. Verifies every required resource is present inside <dir> and byte-identical
     to the repository source, forbids shipping licenses/check-bundle-resources.py
     or removed legacy dedication/notice files, verifies sidecars on macOS/Windows
     when --require-sidecars is passed, and enforces that Linux bundles omit
     scripts/build-ffmpeg/ and FFmpeg binaries.
"""

import argparse
import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

BASE_FILES = (
    "licenses/taglib/MPL-1.1.txt",
    "licenses/taglib/UTFCPP-LICENSE.txt",
    "licenses/taglib/NOTICE.txt",
    "LICENSE",
)

FFMPEG_FILES = (
    "scripts/build-ffmpeg/LICENSES/LGPL-2.0.txt",
    "scripts/build-ffmpeg/LICENSES/LGPL-2.1.txt",
    "scripts/build-ffmpeg/LICENSES/OPUS-COPYING.txt",
    "scripts/build-ffmpeg/LICENSES/LAME-NOTICE.md",
    "scripts/build-ffmpeg/LICENSES/libopus-NOTICE.md",
    "scripts/build-ffmpeg/LICENSES/SOURCE_OFFER.md",
    "scripts/build-ffmpeg/build-macos.sh",
    "scripts/build-ffmpeg/build-windows.sh",
    "scripts/build-ffmpeg/build-linux.sh",
    "scripts/build-ffmpeg/versions.env",
    "scripts/build-ffmpeg/components.env",
)

SUBMODULE_ORIGINS = {
    "licenses/taglib/MPL-1.1.txt": ROOT / "taglib" / "COPYING.MPL",
    "licenses/taglib/UTFCPP-LICENSE.txt": ROOT / "taglib" / "3rdparty" / "utfcpp" / "LICENSE",
}

REQUIRED_ENV_KEYS = (
    "FFMPEG_VERSION",
    "FFMPEG_SHA256",
    "LAME_VERSION",
    "LAME_SHA256",
    "OPUS_VERSION",
    "OPUS_SHA256",
)

SIDECARS_BY_PLATFORM = {
    "macos": (
        "binaries/ffmpeg-aarch64-apple-darwin",
        "binaries/ffprobe-aarch64-apple-darwin",
    ),
    "windows": (
        "resources/binaries/ffmpeg-x86_64-pc-windows-msvc.exe",
        "resources/binaries/ffprobe-x86_64-pc-windows-msvc.exe",
    ),
}

FORBIDDEN_STAGED_FILES = (
    "licenses/check-bundle-resources.py",
    "CC0-1.0.txt",
    "PUBLIC-DOMAIN.md",
)


class Checker:
    def __init__(self) -> None:
        self.failures = 0

    def fail(self, message: str) -> None:
        self.failures += 1
        print(f"FAIL {message}", file=sys.stderr)

    def ok(self, message: str) -> None:
        print(f"ok   {message}")


def parse_versions_env(path: Path) -> dict[str, str]:
    pins: dict[str, str] = {}
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        pins[key.strip()] = value.strip()
    return pins


def check_repo_integrity(checker: Checker, skip_submodule_check: bool) -> None:
    all_files = BASE_FILES + FFMPEG_FILES
    missing_or_empty = []
    for rel in all_files:
        path = ROOT / rel
        if not path.is_file() or path.stat().st_size == 0:
            missing_or_empty.append(rel)
    if missing_or_empty:
        for rel in missing_or_empty:
            checker.fail(f"missing or empty repository resource: {rel}")
    else:
        checker.ok(f"all {len(all_files)} repository license and FFmpeg resource files exist")

    if not skip_submodule_check:
        sub_ok = True
        for rel, origin in SUBMODULE_ORIGINS.items():
            repo_file = ROOT / rel
            if not origin.is_file():
                checker.fail(
                    f"missing submodule origin {origin.relative_to(ROOT)} "
                    "(run `git submodule update --init --recursive` or pass --skip-submodule-check)"
                )
                sub_ok = False
                continue
            if repo_file.is_file() and repo_file.read_bytes() != origin.read_bytes():
                checker.fail(f"{rel} != {origin.relative_to(ROOT)}")
                sub_ok = False
        if sub_ok:
            checker.ok("TagLib MPL-1.1 and utfcpp BSL-1.0 copies match submodule sources")

    versions_path = ROOT / "scripts/build-ffmpeg/versions.env"
    offer_path = ROOT / "scripts/build-ffmpeg/LICENSES/SOURCE_OFFER.md"
    opus_notice_path = ROOT / "scripts/build-ffmpeg/LICENSES/libopus-NOTICE.md"
    if versions_path.is_file() and offer_path.is_file():
        pins = parse_versions_env(versions_path)
        offer_text = offer_path.read_text(encoding="utf-8")
        offer_ok = True
        for key in REQUIRED_ENV_KEYS:
            value = pins.get(key, "")
            if not value:
                checker.fail(f"versions.env missing {key}")
                offer_ok = False
            elif value not in offer_text:
                checker.fail(f"SOURCE_OFFER.md missing {key}={value}")
                offer_ok = False
        if "components.env" not in offer_text:
            checker.fail("SOURCE_OFFER.md does not mention components.env")
            offer_ok = False
        if offer_ok:
            checker.ok("SOURCE_OFFER.md matches versions.env versions, SHA-256s, and components.env")

        if opus_notice_path.is_file():
            opus_text = opus_notice_path.read_text(encoding="utf-8")
            opus_ok = True
            for key in ("OPUS_VERSION", "OPUS_SHA256"):
                value = pins.get(key, "")
                if value and value not in opus_text:
                    checker.fail(f"libopus-NOTICE.md missing {key}={value}")
                    opus_ok = False
            if opus_ok:
                checker.ok("libopus-NOTICE.md matches versions.env OPUS version and SHA-256")

    notice_path = ROOT / "licenses/taglib/NOTICE.txt"
    if notice_path.is_file():
        notice_text = notice_path.read_text(encoding="utf-8")
        notice_ok = True
        if "crates/taglib/" in notice_text:
            checker.fail("licenses/taglib/NOTICE.txt still references stale crates/taglib/ path")
            notice_ok = False
        for expected_ref, is_dir in (
            ("crates/rv-taglib/build.rs", False),
            ("crates/rv-taglib/native/", True),
        ):
            if expected_ref not in notice_text:
                checker.fail(f"licenses/taglib/NOTICE.txt missing reference to {expected_ref}")
                notice_ok = False
            target = ROOT / expected_ref.rstrip("/")
            if is_dir and not target.is_dir():
                checker.fail(f"referenced directory missing: {expected_ref}")
                notice_ok = False
            if not is_dir and not target.is_file():
                checker.fail(f"referenced file missing: {expected_ref}")
                notice_ok = False
        if notice_ok:
            checker.ok("licenses/taglib/NOTICE.txt references live crates/rv-taglib paths")


def extract_workflow_jobs(text: str) -> dict[str, str]:
    """Split a GitHub Actions workflow YAML by top-level 2-space job keys."""
    jobs: dict[str, list[str]] = {}
    in_jobs = False
    current_job: str | None = None
    for line in text.splitlines():
        if re.match(r"^jobs:\s*$", line):
            in_jobs = True
            current_job = None
            continue
        if in_jobs and re.match(r"^[A-Za-z0-9_-]+:", line):
            break
        if not in_jobs:
            continue
        job_match = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", line)
        if job_match:
            current_job = job_match.group(1)
            jobs[current_job] = []
            continue
        if current_job is not None:
            jobs[current_job].append(line)
    return {name: "\n".join(lines) for name, lines in jobs.items()}


def has_full_licenses_copy(text: str) -> bool:
    """Detect `cp -R licenses ...` or `cp -R "$REPO_ROOT/licenses" ...` (without /taglib)."""
    return bool(
        re.search(
            r'cp\s+-[rR]\s+(?:"?\$REPO_ROOT/)?licenses"?(?:\s|$)',
            text,
        )
    )


def has_license_reference(text: str) -> bool:
    """Detect standalone `LICENSE` token (so `LICENSES` never satisfies `LICENSE`)."""
    non_comments = "\n".join(
        line for line in text.splitlines() if not line.lstrip().startswith("#")
    )
    return bool(re.search(r"(?<![A-Za-z0-9_])LICENSE(?![A-Za-z0-9_])", non_comments))


def check_packaging_definitions(checker: Checker) -> None:
    bundle_macos = ROOT / "scripts/bundle-macos.sh"
    bundle_yml = ROOT / ".github/workflows/bundle.yml"

    if not bundle_macos.is_file():
        checker.fail("missing scripts/bundle-macos.sh")
    else:
        macos_script = bundle_macos.read_text(encoding="utf-8")
        macos_ok = True
        if not has_license_reference(macos_script):
            checker.fail("scripts/bundle-macos.sh missing required reference: LICENSE")
            macos_ok = False
        for needle in (
            "licenses/taglib",
            "scripts/build-ffmpeg/build-macos.sh",
            "scripts/build-ffmpeg/build-windows.sh",
            "scripts/build-ffmpeg/build-linux.sh",
            "scripts/build-ffmpeg/versions.env",
            "scripts/build-ffmpeg/components.env",
            "scripts/build-ffmpeg/LICENSES",
            "check-bundle-resources.py",
            "--platform macos",
        ):
            if needle not in macos_script:
                checker.fail(f"scripts/bundle-macos.sh missing required reference: {needle}")
                macos_ok = False
        if has_full_licenses_copy(macos_script):
            checker.fail("scripts/bundle-macos.sh copies entire licenses/ instead of licenses/taglib/")
            macos_ok = False
        if "<string>0.1.0</string>" in macos_script:
            checker.fail("scripts/bundle-macos.sh hardcodes 0.1.0 in Info.plist")
            macos_ok = False
        if macos_ok:
            checker.ok("scripts/bundle-macos.sh stages MIT/TagLib/FFmpeg notices and runs --stage validation")

    if not bundle_yml.is_file():
        checker.fail("missing .github/workflows/bundle.yml")
        return

    jobs = extract_workflow_jobs(bundle_yml.read_text(encoding="utf-8"))
    for job_name in ("macos", "windows", "linux"):
        if job_name not in jobs:
            checker.fail(f".github/workflows/bundle.yml missing job: {job_name}")

    macos_job = jobs.get("macos", "")
    if macos_job:
        ok = True
        if "scripts/bundle-macos.sh" not in macos_job:
            checker.fail("bundle.yml macos job does not delegate staging to scripts/bundle-macos.sh")
            ok = False
        if "--require-sidecars" not in macos_job:
            checker.fail("bundle.yml macos job must pass --require-sidecars to scripts/bundle-macos.sh")
            ok = False
        if "<string>0.1.0</string>" in macos_job:
            checker.fail("bundle.yml macos job still hardcodes 0.1.0 in Info.plist")
            ok = False
        if has_full_licenses_copy(macos_job):
            checker.fail("bundle.yml macos job copies entire licenses/ directory")
            ok = False
        if ok:
            checker.ok("bundle.yml macos job delegates to scripts/bundle-macos.sh --require-sidecars")

    windows_job = jobs.get("windows", "")
    if windows_job:
        ok = True
        if not has_license_reference(windows_job):
            checker.fail("bundle.yml windows job missing required reference: LICENSE")
            ok = False
        for needle in (
            "licenses/taglib",
            "scripts/build-ffmpeg/build-macos.sh",
            "scripts/build-ffmpeg/build-windows.sh",
            "scripts/build-ffmpeg/build-linux.sh",
            "scripts/build-ffmpeg/versions.env",
            "scripts/build-ffmpeg/components.env",
            "scripts/build-ffmpeg/LICENSES",
            "check-bundle-resources.py",
            "--platform windows",
            "--require-sidecars",
        ):
            if needle not in windows_job:
                checker.fail(f"bundle.yml windows job missing required reference: {needle}")
                ok = False
        if has_full_licenses_copy(windows_job):
            checker.fail("bundle.yml windows job copies entire licenses/ instead of licenses/taglib/")
            ok = False
        if ok:
            checker.ok("bundle.yml windows job stages MIT/TagLib/FFmpeg notices and validates --stage")

    linux_job = jobs.get("linux", "")
    if linux_job:
        ok = True
        if not has_license_reference(linux_job):
            checker.fail("bundle.yml linux job missing required reference: LICENSE")
            ok = False
        for needle in (
            "licenses/taglib",
            "check-bundle-resources.py",
            "--platform linux",
        ):
            if needle not in linux_job:
                checker.fail(f"bundle.yml linux job missing required reference: {needle}")
                ok = False
        if has_full_licenses_copy(linux_job):
            checker.fail("bundle.yml linux job copies entire licenses/ instead of licenses/taglib/")
            ok = False
        # Strip YAML comments before checking that Linux does not copy scripts/build-ffmpeg.
        linux_code = "\n".join(
            line for line in linux_job.splitlines() if not line.lstrip().startswith("#")
        )
        if "scripts/build-ffmpeg" in linux_code:
            checker.fail("bundle.yml linux job must not stage scripts/build-ffmpeg/ (Linux uses system FFmpeg)")
            ok = False
        if ok:
            checker.ok("bundle.yml linux job stages MIT/TagLib notices only and validates --stage")


def check_staged_directory(
    checker: Checker, stage_dir: Path, platform: str, require_sidecars: bool
) -> None:
    if not stage_dir.is_dir():
        checker.fail(f"staged directory does not exist: {stage_dir}")
        return

    expected_files = BASE_FILES + (FFMPEG_FILES if platform in ("macos", "windows") else ())
    files_ok = True
    for rel in expected_files:
        staged = stage_dir / rel
        repo = ROOT / rel
        if not staged.is_file() or staged.stat().st_size == 0:
            checker.fail(f"staged {platform} bundle missing or empty file: {rel}")
            files_ok = False
            continue
        if repo.is_file() and staged.read_bytes() != repo.read_bytes():
            checker.fail(f"staged {platform} file differs from repository copy: {rel}")
            files_ok = False
    if files_ok:
        checker.ok(f"staged {platform} bundle contains all {len(expected_files)} required resource files")

    for forbidden in FORBIDDEN_STAGED_FILES:
        if (stage_dir / forbidden).exists():
            checker.fail(f"staged {platform} bundle must not include {forbidden}")

    if platform in ("macos", "windows"):
        if require_sidecars:
            sidecars_ok = True
            for rel in SIDECARS_BY_PLATFORM[platform]:
                binary = stage_dir / rel
                if not binary.is_file() or binary.stat().st_size == 0:
                    checker.fail(f"staged {platform} bundle missing required sidecar: {rel}")
                    sidecars_ok = False
                elif platform == "macos" and not os.access(binary, os.X_OK):
                    checker.fail(f"staged macOS sidecar is not executable: {rel}")
                    sidecars_ok = False
            if sidecars_ok:
                checker.ok(f"staged {platform} bundle contains required FFmpeg/FFprobe sidecars")
    elif platform == "linux":
        linux_clean = True
        ffmpeg_scripts = stage_dir / "scripts" / "build-ffmpeg"
        if ffmpeg_scripts.exists():
            checker.fail("staged linux bundle must not include scripts/build-ffmpeg/")
            linux_clean = False
        for path in stage_dir.rglob("*"):
            if not path.is_file():
                continue
            name = path.name.lower()
            if name.startswith(("ffmpeg", "ffprobe")):
                checker.fail(
                    f"staged linux bundle must not ship FFmpeg sidecar binary: {path.relative_to(stage_dir)}"
                )
                linux_clean = False
        if linux_clean:
            checker.ok("staged linux bundle omits scripts/build-ffmpeg/ and FFmpeg sidecars")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify Reelvox bundled license, notice, and FFmpeg source-offer resources."
    )
    parser.add_argument(
        "--stage",
        type=Path,
        default=None,
        help="Verify a staged bundle resource directory instead of static workflow definitions.",
    )
    parser.add_argument(
        "--platform",
        choices=("macos", "windows", "linux"),
        default=None,
        help="Target platform for --stage verification.",
    )
    parser.add_argument(
        "--require-sidecars",
        action="store_true",
        help="Require platform FFmpeg/FFprobe sidecar binaries inside --stage (macOS/Windows).",
    )
    parser.add_argument(
        "--skip-submodule-check",
        action="store_true",
        help="Skip comparing licenses/taglib/* against taglib/ submodule files.",
    )
    args = parser.parse_args(argv)

    if args.stage is not None and args.platform is None:
        parser.error("--stage requires --platform (macos|windows|linux)")
    if args.stage is None and args.platform is not None:
        parser.error("--platform is only valid together with --stage")
    if args.require_sidecars and args.stage is None:
        parser.error("--require-sidecars is only valid together with --stage")

    checker = Checker()
    check_repo_integrity(checker, skip_submodule_check=args.skip_submodule_check)

    if args.stage is not None:
        check_staged_directory(
            checker,
            stage_dir=args.stage.resolve(),
            platform=args.platform,
            require_sidecars=args.require_sidecars,
        )
    else:
        check_packaging_definitions(checker)

    if checker.failures:
        print(f"{checker.failures} bundle resource check(s) failed", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
