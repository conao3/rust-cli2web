use crate::error::UsageError;
use anyhow::{Context, Result, bail};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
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

/// Splits `SRC[:DEST]`. An existing path wins over a split, and the longest existing SRC wins
/// among splits, so sources may contain colons.
fn split_file_mapping(spec: &str) -> Option<(&str, Option<&str>)> {
    if Path::new(spec).exists() {
        return Some((spec, None));
    }
    spec.rmatch_indices(':')
        .map(|(at, _)| (&spec[..at], &spec[at + 1..]))
        .find(|(src, _)| Path::new(src).exists())
        .map(|(src, dest)| (src, Some(dest)))
}

fn normalize_dest(src: &Path, dest: &str) -> Option<PathBuf> {
    if dest.contains(['\\', '\0']) {
        return None;
    }
    let mut normalized = PathBuf::new();
    for comp in Path::new(dest.trim_start_matches('/')).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => normalized.push(seg),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if src.is_file() && dest.ends_with('/') && !dest.trim_start_matches('/').is_empty() {
        normalized.push(src.file_name()?);
    }
    (normalized.components().count() > 0).then_some(normalized)
}

pub fn parse_file_mapping(spec: &str) -> Result<FileMapping> {
    let Some((src, dest)) = split_file_mapping(spec) else {
        bail!("input file or directory does not exist: {spec}");
    };
    let src = PathBuf::from(src);
    let dest_rel = match dest {
        Some(dest) => normalize_dest(&src, dest).ok_or_else(|| {
            UsageError::new(format!(
                "invalid destination path in --files mapping: {spec}"
            ))
        })?,
        None => src.file_name().map(PathBuf::from).ok_or_else(|| {
            UsageError::new(format!("cannot determine filename for {}", src.display()))
        })?,
    };
    Ok(FileMapping { src, dest_rel })
}

pub fn validate_aarch64_elf(path: &Path) -> Result<bool> {
    let mut f = fs::File::open(path).with_context(|| format!("open binary {}", path.display()))?;
    let mut hdr = [0u8; 64];
    if let Err(err) = f.read_exact(&mut hdr) {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            bail!(
                "{} is too small to be a 64-bit AArch64 ELF executable (< 64 bytes). Build a static binary for {TARGET_TRIPLE}",
                path.display()
            );
        }
        return Err(err).with_context(|| format!("read ELF header from {}", path.display()));
    }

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

    const ELF64_PHDR_SIZE: usize = 56;
    const ET_EXEC: u16 = 2;
    const ET_DYN: u16 = 3;
    const PT_LOAD: u32 = 1;
    const PT_INTERP: u32 = 3;

    let object_type = u16::from_le_bytes([hdr[16], hdr[17]]);
    if !matches!(object_type, ET_EXEC | ET_DYN) {
        bail!(
            "{} is an AArch64 ELF object, not an executable. Build for {TARGET_TRIPLE} or pass the compiled executable with --bin",
            path.display()
        );
    }

    let phoff = u64::from_le_bytes(hdr[32..40].try_into().unwrap());
    let phentsize = u16::from_le_bytes([hdr[54], hdr[55]]) as usize;
    let phnum = u16::from_le_bytes([hdr[56], hdr[57]]);
    let phend = phoff.checked_add(u64::from(phnum) * ELF64_PHDR_SIZE as u64);
    let file_len = f.metadata()?.len();
    if phoff < hdr.len() as u64
        || phentsize != ELF64_PHDR_SIZE
        || phnum == 0
        || phnum == u16::MAX
        || phend.is_none_or(|end| end > file_len)
    {
        bail!(
            "{} has a missing, truncated, or unsupported ELF program header table",
            path.display()
        );
    }

    f.seek(SeekFrom::Start(phoff))?;
    let mut phdr = [0u8; ELF64_PHDR_SIZE];
    let mut has_load = false;
    let mut has_interp = false;
    for _ in 0..phnum {
        f.read_exact(&mut phdr)
            .with_context(|| format!("read ELF program headers from {}", path.display()))?;
        match u32::from_le_bytes(phdr[..4].try_into().unwrap()) {
            PT_LOAD => has_load = true,
            PT_INTERP => has_interp = true,
            _ => {}
        }
    }
    if !has_load {
        bail!("{} has no loadable ELF segment", path.display());
    }
    Ok(!has_interp)
}

pub fn validate_bin_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(UsageError::new(format!(
            "invalid binary name (must be a single filename without path separators): {name:?}"
        ))
        .into());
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

fn extract_pkg_bins(pkg: &serde_json::Value) -> Vec<String> {
    let mut bins = Vec::new();
    if let Some(targets) = pkg["targets"].as_array() {
        for t in targets {
            let is_bin = t["kind"]
                .as_array()
                .map(|kinds| kinds.iter().any(|k| k.as_str() == Some("bin")))
                .unwrap_or(false);
            if is_bin && let Some(name) = t["name"].as_str() {
                bins.push(name.to_owned());
            }
        }
    }
    bins
}

fn select_cargo_bin_target(
    meta: &serde_json::Value,
    manifest_path: &Path,
    bin_name_override: Option<&str>,
) -> Result<(Option<String>, String)> {
    if let Some(override_name) = bin_name_override {
        validate_bin_name(override_name)?;
    }

    let canonical_manifest = manifest_path
        .canonicalize()
        .unwrap_or_else(|_| manifest_path.to_path_buf());
    let packages = meta["packages"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing packages array in cargo metadata"))?;

    let direct_pkg = packages.iter().find(|pkg| {
        pkg["manifest_path"].as_str().is_some_and(|mp| {
            let p = PathBuf::from(mp);
            p.canonicalize().unwrap_or(p) == canonical_manifest
        })
    });

    if let Some(pkg) = direct_pkg {
        let bin_targets = extract_pkg_bins(pkg);
        let chosen_bin = match bin_name_override {
            Some(name) => {
                if !bin_targets.iter().any(|b| b == name) {
                    let available = if bin_targets.is_empty() {
                        "none".to_string()
                    } else {
                        bin_targets.join(", ")
                    };
                    bail!(
                        "binary target {name:?} not found in {} (available: {available})",
                        manifest_path.display()
                    );
                }
                name.to_owned()
            }
            None => match bin_targets.len() {
                0 => bail!("no binary target found in {}", manifest_path.display()),
                1 => bin_targets[0].clone(),
                _ => bail!(
                    "multiple binary targets found ({}): pass --bin-name <NAME>",
                    bin_targets.join(", ")
                ),
            },
        };
        validate_bin_name(&chosen_bin)?;
        return Ok((None, chosen_bin));
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    for pkg in packages {
        let Some(pkg_name) = pkg["name"].as_str() else {
            continue;
        };
        for bin in extract_pkg_bins(pkg) {
            pairs.push((pkg_name.to_owned(), bin));
        }
    }

    let (pkg_name, chosen_bin) = match bin_name_override {
        Some(name) => {
            let matches: Vec<&(String, String)> =
                pairs.iter().filter(|(_, bin)| bin == name).collect();
            match matches.len() {
                0 => {
                    let available = if pairs.is_empty() {
                        "none".to_string()
                    } else {
                        pairs
                            .iter()
                            .map(|(_, b)| b.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    bail!(
                        "binary target {name:?} not found in workspace {} (available: {available})",
                        manifest_path.display()
                    );
                }
                1 => (matches[0].0.clone(), matches[0].1.clone()),
                _ => bail!(
                    "multiple workspace packages define binary target {name:?}; pass --cargo-dir for a specific member crate"
                ),
            }
        }
        None => match pairs.len() {
            0 => bail!("no binary target found in {}", manifest_path.display()),
            1 => pairs[0].clone(),
            _ => {
                let names = pairs
                    .iter()
                    .map(|(_, b)| b.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                bail!("multiple binary targets found ({names}): pass --bin-name <NAME>");
            }
        },
    };
    validate_bin_name(&chosen_bin)?;
    Ok((Some(pkg_name), chosen_bin))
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

    let (selected_package, chosen_bin) =
        select_cargo_bin_target(&meta, &manifest_path, bin_name_override)?;

    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release", "--target", TARGET_TRIPLE]);
    if let Some(ref pkg_name) = selected_package {
        cmd.args(["-p", pkg_name]);
    }
    cmd.args(["--bin", &chosen_bin, "--manifest-path"])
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

fn copy_sample(src: &Path, dst: &Path) -> Result<()> {
    if dst.exists() {
        bail!(
            "multiple --files inputs resolve to the same guest destination: {}",
            dst.display()
        );
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(src, dst)
        .with_context(|| format!("copy sample {} to {}", src.display(), dst.display()))?;
    let src_mode = fs::metadata(src)
        .with_context(|| format!("stat sample {}", src.display()))?
        .permissions()
        .mode();
    let normalized_mode = if src_mode & 0o111 != 0 { 0o755 } else { 0o644 };
    fs::set_permissions(dst, fs::Permissions::from_mode(normalized_mode))
        .with_context(|| format!("set permissions on {}", dst.display()))?;
    Ok(())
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
        if dst.exists() {
            bail!("multiple binaries use the guest name {:?}", name);
        }
        fs::copy(extra, &dst)?;
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o755))?;
    }

    let mut staged_samples = Vec::new();
    for mapping in files {
        let target_base = work_dir.join(&mapping.dest_rel);
        if mapping.src.is_file() {
            copy_sample(&mapping.src, &target_base)?;
            staged_samples.push(mapping.dest_rel.to_string_lossy().replace('\\', "/"));
        } else if mapping.src.is_dir() {
            for entry in WalkDir::new(&mapping.src).sort_by_file_name() {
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
                    copy_sample(entry.path(), &dst)?;
                    let display_rel = if rel.as_os_str().is_empty() {
                        mapping.dest_rel.clone()
                    } else {
                        mapping.dest_rel.join(rel)
                    };
                    staged_samples.push(display_rel.to_string_lossy().replace('\\', "/"));
                } else if entry.file_type().is_symlink() {
                    eprintln!(
                        "[cli2web] WARNING: skipping symlink in --files directory: {}",
                        entry.path().display()
                    );
                } else {
                    eprintln!(
                        "[cli2web] WARNING: skipping non-regular entry in --files directory: {}",
                        entry.path().display()
                    );
                }
            }
        } else {
            eprintln!(
                "[cli2web] WARNING: skipping non-regular --files input: {}",
                mapping.src.display()
            );
        }
    }

    staged_samples.sort();
    Ok(staged_samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aarch64_elf() -> Vec<u8> {
        let mut elf = vec![0u8; 120];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2; // ELFCLASS64
        elf[5] = 1; // ELFDATA2LSB
        elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        elf[18..20].copy_from_slice(&183u16.to_le_bytes()); // EM_AARCH64
        elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
        elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
        elf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
        elf[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        elf
    }

    #[test]
    fn validate_elf_accepts_static_aarch64_and_rejects_x86_64() {
        let dir = tempfile::tempdir().unwrap();

        let aarch64 = aarch64_elf();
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
        let mut elf = aarch64_elf();
        elf[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        let path = dir.path().join("huge_phoff");
        fs::write(&path, &elf).unwrap();
        assert!(validate_aarch64_elf(&path).is_err());
    }

    #[test]
    fn validate_elf_detects_interpreter_and_rejects_truncated_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("linked");
        let mut elf = aarch64_elf();
        elf[56..58].copy_from_slice(&2u16.to_le_bytes());
        fs::write(&path, &elf).unwrap();
        assert!(validate_aarch64_elf(&path).is_err());

        elf.resize(176, 0);
        elf[120..124].copy_from_slice(&3u32.to_le_bytes());
        fs::write(&path, &elf).unwrap();
        assert!(!validate_aarch64_elf(&path).unwrap());
    }

    #[test]
    fn bin_name_rejects_path_components() {
        let dir = tempfile::tempdir().unwrap();
        let aarch64 = aarch64_elf();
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

    #[test]
    fn validate_elf_reports_clear_error_for_short_non_elf_files() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("short.sh");
        fs::write(&script, b"#!/bin/sh\necho hi\n").unwrap();
        let err = validate_aarch64_elf(&script).unwrap_err().to_string();
        assert!(
            err.contains("too small to be a 64-bit AArch64 ELF"),
            "{err}"
        );
    }

    #[test]
    fn parse_file_mapping_normalizes_destinations_and_rejects_invalid_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "hello").unwrap();

        let trailing = parse_file_mapping(&format!("{}:sub/", file.display())).unwrap();
        assert_eq!(trailing.dest_rel, PathBuf::from("sub/a.txt"));

        let root_slash = parse_file_mapping(&format!("{}:./", file.display())).unwrap();
        assert_eq!(root_slash.dest_rel, PathBuf::from("a.txt"));

        let dot_seg = parse_file_mapping(&format!("{}:./nested/./b.txt", file.display())).unwrap();
        assert_eq!(dot_seg.dest_rel, PathBuf::from("nested/b.txt"));

        let colons = dir.path().join("log-12:00:00.txt");
        fs::write(&colons, "log").unwrap();
        let whole = parse_file_mapping(&colons.display().to_string()).unwrap();
        assert_eq!(whole.src, colons);
        assert_eq!(whole.dest_rel, PathBuf::from("log-12:00:00.txt"));
        let mapped = parse_file_mapping(&format!("{}:logs/a:b.txt", colons.display())).unwrap();
        assert_eq!(mapped.src, colons);
        assert_eq!(mapped.dest_rel, PathBuf::from("logs/a:b.txt"));
        let missing = format!("{}/missing:x", dir.path().display());
        assert!(!parse_file_mapping(&missing).unwrap_err().is::<UsageError>());

        for bad_dest in ["", ".", "..", "sub/../b.txt", "/", "sub\\b.txt", "a\0b"] {
            let spec = format!("{}:{bad_dest}", file.display());
            assert!(
                parse_file_mapping(&spec).unwrap_err().is::<UsageError>(),
                "expected invalid destination error for {spec:?}"
            );
        }
    }

    #[test]
    fn select_cargo_bin_scopes_member_manifest_and_virtual_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let member_a = dir.path().join("crates").join("member-a");
        let member_b = dir.path().join("crates").join("member-b");
        fs::create_dir_all(&member_a).unwrap();
        fs::create_dir_all(&member_b).unwrap();
        let manifest_a = member_a.join("Cargo.toml");
        let manifest_b = member_b.join("Cargo.toml");
        let root_manifest = dir.path().join("Cargo.toml");
        fs::write(&manifest_a, "[package]\nname = \"member-a\"\n").unwrap();
        fs::write(&manifest_b, "[package]\nname = \"member-b\"\n").unwrap();
        fs::write(&root_manifest, "[workspace]\n").unwrap();

        let meta = serde_json::json!({
            "packages": [
                {
                    "name": "member-a",
                    "manifest_path": manifest_a.display().to_string(),
                    "targets": [{ "name": "tool-a", "kind": ["bin"] }]
                },
                {
                    "name": "member-b",
                    "manifest_path": manifest_b.display().to_string(),
                    "targets": [{ "name": "tool-b", "kind": ["bin"] }]
                }
            ]
        });

        let (pkg, bin) = select_cargo_bin_target(&meta, &manifest_a, None).unwrap();
        assert_eq!(pkg, None);
        assert_eq!(bin, "tool-a");

        assert!(select_cargo_bin_target(&meta, &manifest_a, Some("tool-b")).is_err());
        assert!(select_cargo_bin_target(&meta, &manifest_a, Some("../bad")).is_err());

        assert!(select_cargo_bin_target(&meta, &root_manifest, None).is_err());
        let (ws_pkg, ws_bin) =
            select_cargo_bin_target(&meta, &root_manifest, Some("tool-b")).unwrap();
        assert_eq!(ws_pkg.as_deref(), Some("member-b"));
        assert_eq!(ws_bin, "tool-b");
    }
}
