use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use tar::Archive;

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
    version: "0.3.0-261208-e33fa0c",
    tarball_url: "https://registry.npmjs.org/unkernel/-/unkernel-0.3.0-261208-e33fa0c.tgz",
    sha256: "0b150f2c66cba963174b7a90ff82a08b4a1e536b022313e19a893f5f78a24926",
};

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
    let target = cache_dir.join(format!("{}-{}", spec.id, spec.version));
    let marker = target.join(".cli2web-verified");
    let package = target.join("package");
    let cache_hit = || {
        package.is_dir()
            && fs::read_to_string(&marker).is_ok_and(|value| value.trim() == spec.sha256)
    };
    if cache_hit() {
        return Ok(package);
    }

    fs::create_dir_all(cache_dir)
        .with_context(|| format!("create cache dir {}", cache_dir.display()))?;

    eprintln!(
        "[cli2web] Downloading {}@{} from npm registry...",
        spec.package_name, spec.version
    );

    let mut resp = ureq::get(spec.tarball_url)
        .call()
        .with_context(|| format!("download {}", spec.tarball_url))?;
    let mut bytes = Vec::new();
    resp.body_mut()
        .as_reader()
        .read_to_end(&mut bytes)
        .with_context(|| format!("read response body for {}", spec.tarball_url))?;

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

    if !tmp.path().join("package").is_dir() {
        bail!(
            "{}@{} has no npm package directory",
            spec.package_name,
            spec.version
        );
    }
    fs::write(
        tmp.path().join(".cli2web-verified"),
        format!("{actual_sha}\n"),
    )?;

    if cache_hit() {
        return Ok(package);
    }
    if target.exists() {
        fs::remove_dir_all(&target)
            .with_context(|| format!("replace invalid cache entry {}", target.display()))?;
    }
    let tmp_path = tmp.keep();
    if let Err(err) = fs::rename(&tmp_path, &target) {
        // Another process may have populated the cache concurrently.
        let _ = fs::remove_dir_all(&tmp_path);
        if !cache_hit() {
            return Err(err).with_context(|| format!("move cache dir to {}", target.display()));
        }
    }

    Ok(package)
}

pub fn resolve_all(
    cache_dir: &Path,
    unkernel_override: Option<&Path>,
    include_coi: bool,
) -> Result<ResolvedAssets> {
    let unkernel_dir = match unkernel_override {
        Some(path) => path.to_path_buf(),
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

pub fn copy_vendor_assets(assets: &ResolvedAssets, out_dir: &Path) -> Result<()> {
    let unkernel_out = out_dir.join("vendor").join("unkernel");
    let unkernel_chunks_out = unkernel_out.join("_chunks");
    fs::create_dir_all(&unkernel_chunks_out)?;

    let unkernel_dist = assets.unkernel_dir.join("dist");
    for rel in [
        "unkernel.wasm",
        "web.mjs",
        "_chunks/core.mjs",
        "_chunks/rolldown-runtime.mjs",
    ] {
        let src = unkernel_dist.join(rel);
        let dst = unkernel_out.join(rel);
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
