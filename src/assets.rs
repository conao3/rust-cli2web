use anyhow::{Context, Result, anyhow, bail};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tar::Archive;
use ureq::Agent;

pub const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy)]
pub struct NpmAssetSpec {
    pub id: &'static str,
    pub package_name: &'static str,
    pub version: &'static str,
    pub tarball_url: &'static str,
    pub sha256: &'static str,
}

pub const UNKERNEL_ASSET: NpmAssetSpec = NpmAssetSpec {
    id: "unkernel",
    package_name: "unkernel",
    version: "0.3.0-261211-8c60aa6",
    tarball_url: "https://registry.npmjs.org/unkernel/-/unkernel-0.3.0-261211-8c60aa6.tgz",
    sha256: "8171889657a74a951d824f1bc9ab8b0347b3f124aa313a3cf4f6acd64ec75a74",
};

pub const UNKERNEL_LINUX_VERSION: &str = "7.3";
pub const UNKERNEL_BUSYBOX_VERSION: &str = "1.37.0";

pub const XTERM_ASSET: NpmAssetSpec = NpmAssetSpec {
    id: "xterm",
    package_name: "@xterm/xterm",
    version: "6.0.0",
    tarball_url: "https://registry.npmjs.org/@xterm/xterm/-/xterm-6.0.0.tgz",
    sha256: "908e66e04af6c8dc6b00dd3b54de088e2e81e5ed866284fd6c2fb3c2d1c7a3f6",
};

pub const XTERM_FIT_ASSET: NpmAssetSpec = NpmAssetSpec {
    id: "xterm-addon-fit",
    package_name: "@xterm/addon-fit",
    version: "0.11.0",
    tarball_url: "https://registry.npmjs.org/@xterm/addon-fit/-/addon-fit-0.11.0.tgz",
    sha256: "26003b4517a132b64e4ff228fd88a5fda3fff5e606c76093f6dcff772e9ecec0",
};

pub const COI_ASSET: NpmAssetSpec = NpmAssetSpec {
    id: "coi-serviceworker",
    package_name: "coi-serviceworker",
    version: "0.1.7",
    tarball_url: "https://registry.npmjs.org/coi-serviceworker/-/coi-serviceworker-0.1.7.tgz",
    sha256: "6a546d4748e215220de923cf5dbb887104cec1aa7bb9afc2e925ba376a229616",
};

pub struct ResolvedAssets {
    pub unkernel_dir: PathBuf,
    pub xterm_dir: PathBuf,
    pub xterm_fit_dir: PathBuf,
    pub coi_dir: Option<PathBuf>,
}

fn required_package_files(asset_id: &str) -> &'static [&'static str] {
    match asset_id {
        "unkernel" => &[
            "dist/unkernel.wasm",
            "dist/web.mjs",
            "LICENSE",
            "LICENSE-MIT",
        ],
        "xterm" => &["lib/xterm.mjs", "css/xterm.css"],
        "xterm-addon-fit" => &["lib/addon-fit.mjs"],
        "coi-serviceworker" => &["coi-serviceworker.min.js"],
        _ => &[],
    }
}

fn has_required_package_files(package_dir: &Path, asset_id: &str) -> bool {
    package_dir.is_dir()
        && required_package_files(asset_id)
            .iter()
            .all(|rel| package_dir.join(rel).is_file())
}

fn validate_unkernel_package_dir(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        bail!(
            "unkernel directory does not exist or is not a directory: {}",
            dir.display()
        );
    }
    for rel in required_package_files("unkernel") {
        let candidate = dir.join(rel);
        if !candidate.is_file() {
            bail!(
                "unkernel directory {} is missing required file `{rel}`",
                dir.display()
            );
        }
    }
    Ok(())
}

pub fn default_cache_dir() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("CLI2WEB_CACHE_DIR")
        && !dir.trim().is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.trim().is_empty()
    {
        return Ok(PathBuf::from(xdg).join("cli2web"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return Ok(PathBuf::from(home).join(".cache").join("cli2web"));
    }
    Ok(std::env::temp_dir().join("cli2web-cache"))
}

pub fn ensure_asset(cache_dir: &Path, spec: NpmAssetSpec) -> Result<PathBuf> {
    ensure_asset_with_limit(cache_dir, spec, MAX_ASSET_BYTES)
}

pub fn ensure_asset_with_limit(
    cache_dir: &Path,
    spec: NpmAssetSpec,
    max_bytes: u64,
) -> Result<PathBuf> {
    let target = cache_dir.join(format!("{}-{}", spec.id, spec.version));
    let marker = target.join(".cli2web-verified");
    let package = target.join("package");
    let cache_hit = || {
        has_required_package_files(&package, spec.id)
            && fs::read_to_string(&marker).is_ok_and(|value| value.trim() == spec.sha256)
    };
    if cache_hit() {
        return Ok(package);
    }

    fs::create_dir_all(cache_dir)
        .with_context(|| format!("create cache dir {}", cache_dir.display()))?;

    let lock_path = cache_dir.join(format!(".lock-{}-{}", spec.id, spec.version));
    let lock_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open cache lock {}", lock_path.display()))?;
    lock_file
        .lock()
        .with_context(|| format!("lock cache file {}", lock_path.display()))?;

    if cache_hit() {
        return Ok(package);
    }

    eprintln!(
        "[cli2web] Downloading {}@{} from npm registry...",
        spec.package_name, spec.version
    );

    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .build()
        .into();
    let mut resp = agent
        .get(spec.tarball_url)
        .call()
        .map_err(|err| anyhow!("download {}: {err}", spec.tarball_url))?;
    let mut bytes = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| anyhow!("read response body for {}: {err}", spec.tarball_url))?;
    if bytes.len() as u64 > max_bytes {
        bail!(
            "asset {}@{} exceeds maximum download size ({} bytes > {} bytes)",
            spec.package_name,
            spec.version,
            bytes.len(),
            max_bytes
        );
    }

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual_sha = hex::encode(hasher.finalize());
    if actual_sha != spec.sha256 {
        bail!(
            "SHA-256 mismatch for {}@{}: expected {}, got {}",
            spec.package_name,
            spec.version,
            spec.sha256,
            actual_sha
        );
    }

    let tmp = tempfile::Builder::new()
        .prefix(&format!(".tmp-{}-", spec.id))
        .tempdir_in(cache_dir)
        .context("create temp dir in cache")?;

    let decoder = GzDecoder::new(&bytes[..]);
    let mut archive = Archive::new(decoder);
    archive
        .unpack(tmp.path())
        .with_context(|| format!("extract {}@{}", spec.package_name, spec.version))?;

    let tmp_package = tmp.path().join("package");
    if !tmp_package.is_dir() {
        bail!(
            "{}@{} has no npm package directory",
            spec.package_name,
            spec.version
        );
    }
    if !has_required_package_files(&tmp_package, spec.id) {
        bail!(
            "{}@{} is missing required runtime files",
            spec.package_name,
            spec.version
        );
    }
    fs::write(
        tmp.path().join(".cli2web-verified"),
        format!("{actual_sha}\n"),
    )?;

    if target.exists() {
        let trash_holder = tempfile::Builder::new()
            .prefix(&format!(".trash-{}-", spec.id))
            .tempdir_in(cache_dir)
            .context("create trash holder in cache")?;
        let trash_dest = trash_holder.path().join("stale");
        fs::rename(&target, &trash_dest)
            .with_context(|| format!("move invalid cache entry {}", target.display()))?;
        drop(trash_holder);
    }

    let tmp_path = tmp.keep();
    if let Err(err) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_dir_all(&tmp_path);
        return Err(err).with_context(|| format!("move cache dir to {}", target.display()));
    }

    Ok(package)
}

pub fn read_unkernel_package_version(dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(dir.join("package.json")).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    parsed["version"].as_str().map(str::to_owned)
}

pub fn is_verified_pinned_unkernel_dir(dir: &Path) -> bool {
    dir.parent()
        .and_then(|parent| fs::read_to_string(parent.join(".cli2web-verified")).ok())
        .is_some_and(|sha| sha.trim() == UNKERNEL_ASSET.sha256)
}

pub fn resolve_all(
    cache_dir: &Path,
    unkernel_override: Option<&Path>,
    include_coi: bool,
) -> Result<ResolvedAssets> {
    let unkernel_dir = match unkernel_override {
        Some(path) => {
            validate_unkernel_package_dir(path)?;
            match read_unkernel_package_version(path) {
                Some(ref ver) if ver != UNKERNEL_ASSET.version => {
                    eprintln!(
                        "[cli2web] WARNING: --unkernel-dir package version `{ver}` differs from pinned `unkernel@{}`.",
                        UNKERNEL_ASSET.version
                    );
                }
                None => {
                    eprintln!(
                        "[cli2web] WARNING: --unkernel-dir at {} has no readable package.json version (pinned default is `unkernel@{}`).",
                        path.display(),
                        UNKERNEL_ASSET.version
                    );
                }
                Some(_) => {}
            }
            path.to_path_buf()
        }
        None => ensure_asset(cache_dir, UNKERNEL_ASSET)?,
    };
    let xterm_dir = ensure_asset(cache_dir, XTERM_ASSET)?;
    let xterm_fit_dir = ensure_asset(cache_dir, XTERM_FIT_ASSET)?;
    let coi_dir = if include_coi {
        Some(ensure_asset(cache_dir, COI_ASSET)?)
    } else {
        None
    };

    Ok(ResolvedAssets {
        unkernel_dir,
        xterm_dir,
        xterm_fit_dir,
        coi_dir,
    })
}

fn normalize_dist_rel(base_dir_rel: &Path, spec: &str) -> Result<PathBuf> {
    let joined = base_dir_rel.join(spec);
    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => normalized.push(part),
            Component::ParentDir => {
                if !normalized.pop() {
                    bail!("relative import `{spec}` escapes unkernel dist directory");
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                bail!("unexpected non-relative import `{spec}` in unkernel module");
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        bail!("empty module path from `{spec}`");
    }
    Ok(normalized)
}

fn extract_relative_chunk_imports(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut specs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' {
            let start = i + 1;
            let mut end = start;
            let mut escaped = false;
            while end < bytes.len() {
                let b = bytes[end];
                if escaped {
                    escaped = false;
                    end += 1;
                    continue;
                }
                if b == b'\\' {
                    escaped = true;
                    end += 1;
                    continue;
                }
                if b == quote || b == b'\n' || b == b'\r' {
                    break;
                }
                end += 1;
            }
            if end < bytes.len() && bytes[end] == quote {
                let literal = &source[start..end];
                if (literal.starts_with("./") || literal.starts_with("../"))
                    && literal.ends_with(".mjs")
                    && !literal.chars().any(|c| c.is_whitespace())
                {
                    specs.push(literal.to_owned());
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    specs
}

fn resolve_reachable_unkernel_modules(unkernel_dist: &Path) -> Result<Vec<PathBuf>> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let entry = PathBuf::from("web.mjs");
    visited.insert(entry.clone());
    queue.push_back(entry);

    while let Some(rel) = queue.pop_front() {
        let full_path = unkernel_dist.join(&rel);
        let content = fs::read_to_string(&full_path)
            .with_context(|| format!("read unkernel module {}", full_path.display()))?;
        let parent = rel.parent().unwrap_or_else(|| Path::new(""));
        for spec in extract_relative_chunk_imports(&content) {
            let Ok(target_rel) = normalize_dist_rel(parent, &spec) else {
                continue;
            };
            if !target_rel.starts_with("_chunks") {
                continue;
            }
            let target_full = unkernel_dist.join(&target_rel);
            if !target_full.is_file() {
                bail!(
                    "unkernel module {} imports missing chunk `{}` (resolved to {})",
                    full_path.display(),
                    spec,
                    target_full.display()
                );
            }
            if visited.insert(target_rel.clone()) {
                queue.push_back(target_rel);
            }
        }
    }

    Ok(visited.into_iter().collect())
}

pub fn copy_vendor_assets(assets: &ResolvedAssets, out_dir: &Path) -> Result<()> {
    let unkernel_out = out_dir.join("vendor").join("unkernel");
    fs::create_dir_all(&unkernel_out)?;

    let unkernel_dist = assets.unkernel_dir.join("dist");
    let wasm_src = unkernel_dist.join("unkernel.wasm");
    let wasm_dst = unkernel_out.join("unkernel.wasm");
    fs::copy(&wasm_src, &wasm_dst)
        .with_context(|| format!("copy {} -> {}", wasm_src.display(), wasm_dst.display()))?;

    for rel in resolve_reachable_unkernel_modules(&unkernel_dist)? {
        let src = unkernel_dist.join(&rel);
        let dst = unkernel_out.join(&rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dst)
            .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
    }

    let xterm_out = out_dir.join("vendor").join("xterm");
    fs::create_dir_all(&xterm_out)?;
    fs::copy(
        assets.xterm_dir.join("lib").join("xterm.mjs"),
        xterm_out.join("xterm.mjs"),
    )
    .context("copy xterm.mjs")?;
    fs::copy(
        assets.xterm_dir.join("css").join("xterm.css"),
        xterm_out.join("xterm.css"),
    )
    .context("copy xterm.css")?;
    fs::copy(
        assets.xterm_fit_dir.join("lib").join("addon-fit.mjs"),
        xterm_out.join("addon-fit.mjs"),
    )
    .context("copy addon-fit.mjs")?;

    if let Some(coi_dir) = &assets.coi_dir {
        fs::copy(
            coi_dir.join("coi-serviceworker.min.js"),
            out_dir.join("coi-serviceworker.min.js"),
        )
        .context("copy coi-serviceworker.min.js")?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_reachable_chunks_from_web_mjs() {
        let dir = tempfile::tempdir().unwrap();
        let dist = dir.path().join("dist");
        fs::create_dir_all(dist.join("_chunks")).unwrap();
        fs::write(dist.join("unkernel.wasm"), b"wasm").unwrap();
        fs::write(
            dist.join("web.mjs"),
            r#"
            import { a } from "./_chunks/core.mjs";
            const gl = new URL("./virgl.mjs", import.meta.url);
            const unrelated = "../outside.mjs";
            async function vk() { return import('./_chunks/vk-host.mjs'); }
            "#,
        )
        .unwrap();
        fs::write(
            dist.join("_chunks").join("core.mjs"),
            r#"export const a = () => import("./client.mjs");"#,
        )
        .unwrap();
        fs::write(
            dist.join("_chunks").join("client.mjs"),
            "export default 1;\n",
        )
        .unwrap();
        fs::write(
            dist.join("_chunks").join("vk-host.mjs"),
            r#"import { a } from "./core.mjs"; export const b = a;"#,
        )
        .unwrap();
        fs::write(dist.join("_chunks").join("node.mjs"), "import 'node:fs';\n").unwrap();
        fs::write(dist.join("virgl.mjs"), "export {};\n").unwrap();

        let modules = resolve_reachable_unkernel_modules(&dist).unwrap();
        let names: Vec<String> = modules
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "_chunks/client.mjs",
                "_chunks/core.mjs",
                "_chunks/vk-host.mjs",
                "web.mjs",
            ]
        );
    }
}
