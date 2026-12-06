#![forbid(unsafe_code)]
//! Embeds `resources/icons/icon.ico` as Win32 PE resource ID `1` on Windows builds.

use std::env;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_windres(tool: &str, out_dir: &Path) -> Result<bool, io::Error> {
    let status = Command::new(tool)
        .current_dir(out_dir)
        .args(["-O", "coff", "-i", "reelvox.rc", "-o", "reelvox.res.o"])
        .status();
    match status {
        Ok(code) if code.success() => Ok(true),
        Ok(code) => Err(io::Error::other(format!(
            "{tool} exited with status {code}"
        ))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn compile_windows_icon(out_dir: &Path, ico_source: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let ico_dest = out_dir.join("icon.ico");
    fs::copy(ico_source, &ico_dest)?;
    let rc_path = out_dir.join("reelvox.rc");
    // Numeric resource ID `1` satisfies both Windows Explorer and GPUI's `LoadImageW(..., 1, ...)`.
    fs::write(&rc_path, "1 ICON \"icon.ico\"\n")?;

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    match target_env.as_str() {
        "msvc" => {
            let rc_tool = env::var("RC").unwrap_or_else(|_| "rc.exe".to_owned());
            let res_path = out_dir.join("reelvox.res");
            let status = Command::new(&rc_tool)
                .current_dir(out_dir)
                .arg("/nologo")
                .arg("/fo")
                .arg(&res_path)
                .arg(&rc_path)
                .status()?;
            if !status.success() {
                return Err(format!("{rc_tool} failed with status {status}").into());
            }
            Ok(res_path)
        }
        "gnu" => {
            let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
            let mut candidates = Vec::new();
            if let Ok(explicit) = env::var("WINDRES")
                && !explicit.is_empty()
            {
                candidates.push(explicit);
            } else {
                match arch.as_str() {
                    "x86_64" => candidates.push("x86_64-w64-mingw32-windres".to_owned()),
                    "aarch64" => candidates.push("aarch64-w64-mingw32-windres".to_owned()),
                    _ => {}
                }
                candidates.push("windres".to_owned());
            }
            for tool in &candidates {
                if run_windres(tool, out_dir)? {
                    return Ok(out_dir.join("reelvox.res.o"));
                }
            }
            Err(format!(
                "no GNU windres tool found (tried: {})",
                candidates.join(", ")
            )
            .into())
        }
        other => Err(format!("unsupported Windows target env for icon resource: {other}").into()),
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../resources/icons/icon.ico");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WINDRES");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let ico_source = manifest_dir.join("../../resources/icons/icon.ico");
    if !ico_source.is_file() {
        return Err(format!("missing Windows icon asset: {}", ico_source.display()).into());
    }

    let artifact = compile_windows_icon(&out_dir, &ico_source)?;
    println!("cargo:rustc-link-arg-bin=reelvox={}", artifact.display());
    Ok(())
}
