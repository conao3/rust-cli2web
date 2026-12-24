use crate::error::UsageError;
use anyhow::{Context, Result, bail};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const BUNDLE_MARKERS: [&str; 3] = ["index.html", "config.json", "README-SNIPPET.md"];

pub fn remove_managed_path(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() {
                fs::remove_dir_all(path)
                    .with_context(|| format!("remove stale directory {}", path.display()))?;
            } else {
                fs::remove_file(path)
                    .with_context(|| format!("remove stale file {}", path.display()))?;
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("inspect {}", path.display())),
    }
}

/// Entries that `--clean` removes. A top-level `.git` stays so a `gh-pages` worktree survives.
fn removable_entries(out_dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(out_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(err).with_context(|| format!("read output dir {}", out_dir.display()));
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("read output dir {}", out_dir.display()))?;
        if entry.file_name() != ".git" {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

/// Rejects `--clean` unless `out_dir` is empty or a generated bundle that holds none of `protected`.
pub fn check_clean_target(out_dir: &Path, protected: &[PathBuf]) -> Result<()> {
    if removable_entries(out_dir)?.is_empty() {
        return Ok(());
    }
    let out_real = out_dir
        .canonicalize()
        .with_context(|| format!("resolve output dir {}", out_dir.display()))?;
    for path in protected {
        if let Ok(real) = path.canonicalize()
            && real.starts_with(&out_real)
        {
            return Err(UsageError::new(format!(
                "--clean refuses --out {}: it contains {}",
                out_dir.display(),
                real.display()
            ))
            .into());
        }
    }
    if let Some(missing) = BUNDLE_MARKERS
        .iter()
        .find(|name| !out_dir.join(name).is_file())
    {
        bail!(
            "--clean refuses --out {}: it is not a generated bundle (missing {missing}). Remove the directory yourself or choose another --out",
            out_dir.display()
        );
    }
    Ok(())
}

pub fn clean_out_dir(out_dir: &Path) -> Result<()> {
    for path in removable_entries(out_dir)? {
        remove_managed_path(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn bundle(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        for name in BUNDLE_MARKERS {
            fs::write(dir.join(name), "x").unwrap();
        }
    }

    #[test]
    fn clean_target_must_be_a_bundle_without_protected_paths() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("dist");
        assert!(check_clean_target(&out, &[]).is_ok());

        fs::create_dir(&out).unwrap();
        fs::write(out.join("notes.txt"), "mine").unwrap();
        assert!(check_clean_target(&out, &[]).is_err());

        bundle(&out);
        assert!(check_clean_target(&out, &[dir.path().to_path_buf()]).is_ok());
        for protected in [out.clone(), out.join("notes.txt")] {
            let err = check_clean_target(&out, &[protected]).unwrap_err();
            assert!(err.is::<UsageError>(), "{err}");
        }
    }

    #[test]
    fn clean_removes_unknown_entries_but_keeps_git_and_symlink_targets() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        let out = dir.path().join("dist");
        bundle(&out);
        fs::create_dir(out.join(".git")).unwrap();
        fs::create_dir(out.join("old")).unwrap();
        symlink(&outside, out.join("link")).unwrap();

        clean_out_dir(&out).unwrap();
        let left: Vec<_> = fs::read_dir(&out)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, [".git"]);
        assert!(outside.join("keep.txt").is_file());
    }
}
