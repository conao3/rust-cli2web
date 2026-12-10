use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

pub const TARGET_TRIPLE: &str = "aarch64-unknown-linux-musl";

#[derive(Debug, Clone)]
pub struct ResolvedBinary {
    pub path: PathBuf,
    pub name: String,
    pub is_static: bool,
}

#[derive(Debug, Clone)]
pub struct FileMapping {
    pub src: PathBuf,
    pub dest_rel: PathBuf,
}

pub fn parse_file_mapping(spec: &str) -> Result<FileMapping> {
    let (src_str, dest_str) = match spec.split_once(':') {
        Some((s, d)) => (s, Some(d)),
        None => (spec, None),
    };
    let src = PathBuf::from(src_str);
    if !src.exists() {
        bail!("input file or directory does not exist: {}", src.display());
    }
    let dest_rel = match dest_str {
        Some(d) => {
            let trimmed = d.trim_start_matches('/');
            if trimmed.is_empty() || trimmed.split('/').any(|p| p == "..") {
                bail!("invalid destination path in --files mapping: {spec}");
            }
            PathBuf::from(trimmed)
        }
        None => {
            let name = src.file_name().ok_or_else(|| {
                anyhow::anyhow!("cannot determine filename for {}", src.display())
            })?;
            PathBuf::from(name)
        }
    };
    Ok(FileMapping { src, dest_rel })
}

pub fn validate_aarch64_elf(path: &Path) -> Result<bool> {
    let mut f = fs::File::open(path).with_context(|| format!("open binary {}", path.display()))?;
    let mut hdr = [0u8; 64];
    f.read_exact(&mut hdr)
        .with_context(|| format!("read ELF header from {}", path.display()))?;

    if !crate::policy::check_aarch64_elf_header(&hdr) {
        let e_machine = u16::from_le_bytes([hdr[18], hdr[19]]);
        bail!(
            "{} is not a 64-bit little-endian AArch64 ELF binary (magic={:?}, class={}, endian={}, e_machine={}). Build for {}",
            path.display(),
            &hdr[0..4],
            hdr[4],
            hdr[5],
            e_machine,
            TARGET_TRIPLE
        );
    }

    let e_phoff = u64::from_le_bytes(hdr[32..40].try_into().unwrap());
    let e_phentsize = u16::from_le_bytes([hdr[54], hdr[55]]) as usize;
    let e_phnum = u16::from_le_bytes([hdr[56], hdr[57]]) as usize;

    let mut is_static = true;
    if e_phoff > 0 && e_phentsize >= 4 && e_phnum > 0 {
        let data = fs::read(path)?;
        if let Ok(ph_start) = usize::try_from(e_phoff) {
            for i in 0..e_phnum {
                let Some(off) = i
                    .checked_mul(e_phentsize)
                    .and_then(|delta| ph_start.checked_add(delta))
                else {
                    break;
                };
                let Some(end) = off.checked_add(4) else {
                    break;
                };
                if let Some(slice) = data.get(off..end) {
                    let p_type = u32::from_le_bytes(slice.try_into().unwrap());
                    // PT_INTERP == 3 indicates a dynamically linked ELF binary.
                    if p_type == 3 {
                        is_static = false;
                        break;
                    }
                }
            }
        }
    }

    Ok(is_static)
}

fn validate_bin_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        bail!("invalid binary name (must be a single filename without path separators): {name:?}");
    }
    Ok(())
}

pub fn resolve_or_build_binary(
    bin_path: Option<&Path>,
    cargo_dir: Option<&Path>,
    bin_name_override: Option<&str>,
) -> Result<ResolvedBinary> {
    if let Some(path) = bin_path {
        let is_static = validate_aarch64_elf(path)?;
        if !is_static {
            eprintln!(
                "[cli2web] WARNING: {} appears dynamically linked (PT_INTERP found). \
                 unkernel's minimal base rootfs only supports static binaries; prefer target {}.",
                path.display(),
                TARGET_TRIPLE
            );
        }
        let name = bin_name_override
            .map(ToOwned::to_owned)
            .or_else(|| path.file_name().map(|s| s.to_string_lossy().into_owned()))
            .ok_or_else(|| {
                anyhow::anyhow!("cannot determine binary name for {}", path.display())
            })?;
        validate_bin_name(&name)?;
        return Ok(ResolvedBinary {
            path: path.to_path_buf(),
            name,
            is_static,
        });
    }

    let project_dir = cargo_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let manifest_path = project_dir.join("Cargo.toml");
    if !manifest_path.exists() {
        bail!(
            "no --bin provided and no Cargo.toml found in {}. Pass --bin <aarch64-binary> or --cargo-dir <dir>.",
            project_dir.display()
        );
    }

    cross_build_cargo(&project_dir, bin_name_override)
}

fn find_rust_lld_in_sysroot() -> Option<(PathBuf, bool)> {
    let sysroot_out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    if !sysroot_out.status.success() {
        return None;
    }
    let sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot_out.stdout).trim());
    let has_musl_target = sysroot
        .join("lib")
        .join("rustlib")
        .join(TARGET_TRIPLE)
        .exists();

    let rustlib = sysroot.join("lib").join("rustlib");
    let entries = fs::read_dir(rustlib).ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path().join("bin").join("rust-lld");
        if candidate.exists() {
            return Some((candidate, has_musl_target));
        }
    }
    None
}

fn cross_build_cargo(
    project_dir: &Path,
    bin_name_override: Option<&str>,
) -> Result<ResolvedBinary> {
    let manifest_path = project_dir.join("Cargo.toml");
    let meta_out = Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest_path)
        .output()
        .context("run `cargo metadata` (is cargo on PATH?)")?;
    if !meta_out.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&meta_out.stderr)
        );
    }
    let meta: serde_json::Value =
        serde_json::from_slice(&meta_out.stdout).context("parse cargo metadata JSON")?;
    let target_dir = PathBuf::from(
        meta["target_directory"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing target_directory in cargo metadata"))?,
    );

    let mut bin_targets: Vec<String> = Vec::new();
    if let Some(packages) = meta["packages"].as_array() {
        for pkg in packages {
            if let Some(targets) = pkg["targets"].as_array() {
                for t in targets {
                    let is_bin = t["kind"]
                        .as_array()
                        .map(|kinds| kinds.iter().any(|k| k.as_str() == Some("bin")))
                        .unwrap_or(false);
                    if is_bin && let Some(name) = t["name"].as_str() {
                        bin_targets.push(name.to_owned());
                    }
                }
            }
        }
    }

    let chosen_bin = match bin_name_override {
        Some(name) => name.to_owned(),
        None => match bin_targets.len() {
            0 => bail!("no binary target found in {}", manifest_path.display()),
            1 => bin_targets[0].clone(),
            _ => bail!(
                "multiple binary targets found ({}): pass --bin-name <NAME>",
                bin_targets.join(", ")
            ),
        },
    };

    let mut cmd = Command::new("cargo");
    cmd.args([
        "build",
        "--release",
        "--target",
        TARGET_TRIPLE,
        "--bin",
        &chosen_bin,
        "--manifest-path",
    ])
    .arg(&manifest_path);

    let has_linker_env = std::env::var("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER").is_ok();
    if !has_linker_env && let Some((lld_path, has_target)) = find_rust_lld_in_sysroot() {
        if !has_target {
            bail!(
                "Rust target `{TARGET_TRIPLE}` is not installed. Install it with: rustup target add {TARGET_TRIPLE}"
            );
        }
        eprintln!("[cli2web] Cross-building `{chosen_bin}` for {TARGET_TRIPLE} using rust-lld...");
        cmd.env("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER", &lld_path);
        let existing_flags =
            std::env::var("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS").unwrap_or_default();
        let flags = if existing_flags.is_empty() {
            "-C target-feature=+crt-static -C link-self-contained=yes".to_string()
        } else {
            format!("{existing_flags} -C target-feature=+crt-static -C link-self-contained=yes")
        };
        cmd.env("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS", flags);
    } else {
        eprintln!("[cli2web] Cross-building `{chosen_bin}` for {TARGET_TRIPLE}...");
    }

    let status = cmd.status().context("execute cargo build")?;
    if !status.success() {
        bail!(
            "cargo build --release --target {TARGET_TRIPLE} failed with status {status}. \
             Make sure `{TARGET_TRIPLE}` target is installed or pass a pre-built binary with --bin."
        );
    }

    let built_path = target_dir
        .join(TARGET_TRIPLE)
        .join("release")
        .join(&chosen_bin);
    if !built_path.exists() {
        bail!(
            "expected built binary not found at {}",
            built_path.display()
        );
    }

    let is_static = validate_aarch64_elf(&built_path)?;
    Ok(ResolvedBinary {
        path: built_path,
        name: chosen_bin,
        is_static,
    })
}

pub fn stage_demo_tree(
    staging_root: &Path,
    primary_bin: &ResolvedBinary,
    extra_bins: &[PathBuf],
    files: &[FileMapping],
) -> Result<Vec<String>> {
    let bin_dir = staging_root.join("bin");
    let work_dir = staging_root.join("work");
    fs::create_dir_all(&bin_dir)?;
    fs::create_dir_all(&work_dir)?;

    validate_bin_name(&primary_bin.name)?;
    let dst_primary = bin_dir.join(&primary_bin.name);
    fs::copy(&primary_bin.path, &dst_primary).with_context(|| {
        format!(
            "copy primary binary {} -> {}",
            primary_bin.path.display(),
            dst_primary.display()
        )
    })?;
    fs::set_permissions(&dst_primary, fs::Permissions::from_mode(0o755))?;

    for extra in extra_bins {
        let is_static = validate_aarch64_elf(extra)?;
        if !is_static {
            eprintln!(
                "[cli2web] WARNING: extra binary {} appears dynamically linked.",
                extra.display()
            );
        }
        let name = extra
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("invalid extra binary path {}", extra.display()))?;
        let dst = bin_dir.join(name);
        fs::copy(extra, &dst)?;
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o755))?;
    }

    let mut staged_samples = Vec::new();
    for mapping in files {
        let target_base = work_dir.join(&mapping.dest_rel);
        if mapping.src.is_file() {
            if let Some(parent) = target_base.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&mapping.src, &target_base)?;
            staged_samples.push(mapping.dest_rel.to_string_lossy().replace('\\', "/"));
        } else if mapping.src.is_dir() {
            for entry in WalkDir::new(&mapping.src) {
                let entry = entry?;
                let rel = entry.path().strip_prefix(&mapping.src)?;
                let dst = if rel.as_os_str().is_empty() {
                    target_base.clone()
                } else {
                    target_base.join(rel)
                };
                if entry.file_type().is_dir() {
                    fs::create_dir_all(&dst)?;
                } else if entry.file_type().is_file() {
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(entry.path(), &dst)?;
                    let display_rel = if rel.as_os_str().is_empty() {
                        mapping.dest_rel.clone()
                    } else {
                        mapping.dest_rel.join(rel)
                    };
                    staged_samples.push(display_rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }

    staged_samples.sort();
    Ok(staged_samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_elf_accepts_static_aarch64_and_rejects_x86_64() {
        let dir = tempfile::tempdir().unwrap();

        let mut aarch64 = vec![0u8; 64];
        aarch64[0..4].copy_from_slice(b"\x7fELF");
        aarch64[4] = 2; // 64-bit
        aarch64[5] = 1; // little endian
        aarch64[18..20].copy_from_slice(&183u16.to_le_bytes()); // EM_AARCH64
        let p_ok = dir.path().join("ok_arm64");
        fs::write(&p_ok, &aarch64).unwrap();
        assert!(validate_aarch64_elf(&p_ok).unwrap());

        let mut x86 = aarch64.clone();
        x86[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        let p_bad = dir.path().join("bad_x86");
        fs::write(&p_bad, &x86).unwrap();
        assert!(validate_aarch64_elf(&p_bad).is_err());
    }

    #[test]
    fn validate_elf_rejects_huge_phoff_without_panic() {
        let dir = tempfile::tempdir().unwrap();
        let mut crafted = vec![0u8; 64];
        crafted[0..4].copy_from_slice(b"\x7fELF");
        crafted[4] = 2; // 64-bit
        crafted[5] = 1; // little endian
        crafted[18..20].copy_from_slice(&183u16.to_le_bytes()); // EM_AARCH64
        crafted[32..40].copy_from_slice(&0xFFFF_FFFF_FFFF_FFFEu64.to_le_bytes()); // e_phoff
        crafted[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
        crafted[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
        let path = dir.path().join("huge_phoff");
        fs::write(&path, &crafted).unwrap();
        assert!(validate_aarch64_elf(&path).unwrap());
    }

    #[test]
    fn bin_name_rejects_path_components() {
        let dir = tempfile::tempdir().unwrap();
        let mut aarch64 = vec![0u8; 64];
        aarch64[0..4].copy_from_slice(b"\x7fELF");
        aarch64[4] = 2;
        aarch64[5] = 1;
        aarch64[18..20].copy_from_slice(&183u16.to_le_bytes());
        let bin = dir.path().join("tool");
        fs::write(&bin, &aarch64).unwrap();

        for bad in ["../x", "/tmp/x", "", ".", "..", "a/b", "a\0b"] {
            assert!(
                resolve_or_build_binary(Some(&bin), None, Some(bad)).is_err(),
                "expected error for bin_name={bad:?}"
            );
        }

        let ok = resolve_or_build_binary(Some(&bin), None, Some("my-tool")).unwrap();
        assert_eq!(ok.name, "my-tool");
    }
}
