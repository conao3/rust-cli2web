use crate::ext4;
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DiskFormatArg {
    Auto,
    Ext4,
    Tar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltDiskFormat {
    Ext4,
    Tar,
}

impl BuiltDiskFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            BuiltDiskFormat::Ext4 => "ext4",
            BuiltDiskFormat::Tar => "tar",
        }
    }
}

pub struct BuiltDisk {
    pub format: BuiltDiskFormat,
    pub filename: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

fn has_mkfs_ext4() -> bool {
    Command::new("mkfs.ext4")
        .arg("-V")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn dir_data_bytes(root: &Path) -> Result<(u64, u64)> {
    let mut total_bytes = 0u64;
    let mut entry_count = 0u64;
    for entry in WalkDir::new(root) {
        let entry = entry?;
        entry_count += 1;
        if entry.file_type().is_file() {
            let len = entry.metadata()?.len();
            // Round each file up to 4 KiB ext4 block granularity.
            total_bytes += len.div_ceil(4096) * 4096;
        }
    }
    Ok((total_bytes, entry_count))
}

fn is_mkfs_out_of_space(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    [
        "enospc",
        "no space left",
        "could not allocate",
        "not enough space",
        "filesystem too small",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn run_mkfs_ext4(
    staging_dir: &Path,
    out_path: &Path,
    size_kib: u64,
) -> Result<std::process::Output> {
    if out_path.exists() {
        fs::remove_file(out_path)
            .with_context(|| format!("remove existing {}", out_path.display()))?;
    }
    Command::new("mkfs.ext4")
        .env("LC_ALL", "C")
        .env("SOURCE_DATE_EPOCH", ext4::TIMESTAMP.to_string())
        .args([
            "-q",
            "-F",
            "-L",
            "cli2web",
            "-b",
            "4096",
            "-m",
            "0",
            "-U",
            ext4::FILESYSTEM_UUID,
            "-E",
            &format!("root_owner=0:0,hash_seed={}", ext4::HASH_SEED),
            "-O",
            "^has_journal,^metadata_csum",
            "-d",
        ])
        .arg(staging_dir)
        .arg(out_path)
        .arg(format!("{size_kib}K"))
        .output()
        .context("execute mkfs.ext4")
}

fn build_ext4(staging_dir: &Path, out_dir: &Path) -> Result<BuiltDisk> {
    let (data_bytes, entries) = dir_data_bytes(staging_dir)?;
    let size_kib = crate::policy::compute_ext4_size_kib(data_bytes, entries);

    let out_path = out_dir.join("demo.ext4");
    let output = run_mkfs_ext4(staging_dir, &out_path, size_kib)?;
    if !output.status.success() {
        let first_stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if !is_mkfs_out_of_space(&first_stderr) {
            bail!("mkfs.ext4 failed: {first_stderr}");
        }
        // Retry once with 2x headroom in case of many small files or deep directories.
        let retry_kib = (size_kib * 2).max(4096);
        let retry_output = run_mkfs_ext4(staging_dir, &out_path, retry_kib)?;
        if !retry_output.status.success() {
            let retry_stderr = String::from_utf8_lossy(&retry_output.stderr)
                .trim()
                .to_owned();
            bail!(
                "mkfs.ext4 failed on initial attempt ({size_kib} KiB): {first_stderr}; retry ({retry_kib} KiB) also failed: {retry_stderr}"
            );
        }
    }

    ext4::normalize_metadata(&out_path)?;

    let size_bytes = fs::metadata(&out_path)?.len();
    Ok(BuiltDisk {
        format: BuiltDiskFormat::Ext4,
        filename: "demo.ext4".to_string(),
        path: out_path,
        size_bytes,
    })
}

fn build_tar(staging_dir: &Path, out_dir: &Path) -> Result<BuiltDisk> {
    let out_path = out_dir.join("demo.tar");
    let file =
        fs::File::create(&out_path).with_context(|| format!("create {}", out_path.display()))?;
    let mut builder = tar::Builder::new(file);
    builder.mode(tar::HeaderMode::Deterministic);

    for entry in WalkDir::new(staging_dir).sort_by_file_name() {
        let entry = entry?;
        let rel = entry.path().strip_prefix(staging_dir)?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        if entry.file_type().is_dir() {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_mode(0o755);
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            header.set_cksum();
            builder.append_data(&mut header, rel, &mut std::io::empty())?;
        } else if entry.file_type().is_file() {
            let mut f = fs::File::open(entry.path())?;
            let meta = f.metadata()?;
            let mut header = tar::Header::new_gnu();
            header.set_size(meta.len());
            let mode = meta.permissions().mode() & 0o777;
            header.set_mode(if rel.starts_with("bin") { 0o755 } else { mode });
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            header.set_cksum();
            builder.append_data(&mut header, rel, &mut f)?;
        }
    }
    builder.finish()?;

    let size_bytes = fs::metadata(&out_path)?.len();
    Ok(BuiltDisk {
        format: BuiltDiskFormat::Tar,
        filename: "demo.tar".to_string(),
        path: out_path,
        size_bytes,
    })
}

pub fn build_disk_image(
    staging_dir: &Path,
    out_dir: &Path,
    requested: DiskFormatArg,
) -> Result<BuiltDisk> {
    match requested {
        DiskFormatArg::Ext4 => {
            if !has_mkfs_ext4() {
                bail!("--disk-format ext4 requested, but `mkfs.ext4` was not found on PATH");
            }
            build_ext4(staging_dir, out_dir)
        }
        DiskFormatArg::Tar => build_tar(staging_dir, out_dir),
        DiskFormatArg::Auto => {
            if has_mkfs_ext4() {
                build_ext4(staging_dir, out_dir)
            } else {
                eprintln!(
                    "[cli2web] `mkfs.ext4` not found on PATH; falling back to pure-Rust demo.tar (9p/tmpfs overlay)."
                );
                build_tar(staging_dir, out_dir)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mkfs_out_of_space_classifier_matches_capacity_errors_only() {
        assert!(is_mkfs_out_of_space(
            "populate_fs: Could not allocate block in ext2 filesystem"
        ));
        assert!(is_mkfs_out_of_space("mkfs.ext4: No space left on device"));
        assert!(is_mkfs_out_of_space("ENOSPC while writing inode"));
        assert!(!is_mkfs_out_of_space("mkfs.ext4: Permission denied"));
        assert!(!is_mkfs_out_of_space("mkfs.ext4: invalid option -- z"));
    }
}
