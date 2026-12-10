mod assets;
mod builder;
mod disk;
mod licenses;
mod preview;
mod server;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::assets::{copy_vendor_assets, default_cache_dir, resolve_all};
use crate::builder::{parse_file_mapping, resolve_or_build_binary, stage_demo_tree};
use crate::disk::{DiskFormatArg, build_disk_image};
use crate::licenses::write_licenses;
use crate::preview::{PreviewConfig, generate_preview_and_snippet};
use crate::server::{ServeOptions, serve};

const INDEX_HTML_TEMPLATE: &str = include_str!("../assets/index.html");
const APP_JS_TEMPLATE: &str = include_str!("../assets/app.js");
const STYLE_CSS_TEMPLATE: &str = include_str!("../assets/style.css");

const COI_SCRIPT_BLOCK: &str = r#"<script>
    window.coi = {
      shouldRegister: () => !window.crossOriginIsolated && sessionStorage.getItem("cli2web_coi_reloaded") !== "1",
      doReload: () => {
        sessionStorage.setItem("cli2web_coi_reloaded", "1");
        window.location.reload();
      },
      quiet: true
    };
  </script>
  <script src="./coi-serviceworker.min.js"></script>"#;

#[derive(Debug, Parser)]
#[command(
    name = "cli2web",
    version,
    about = "Convert CLI/TUI tools into zero-server GitHub Pages browser demos powered by unkernel (Linux on WebAssembly)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Build a static browser demo bundle + GitHub README preview card & Markdown snippet
    Build(Box<BuildArgs>),
    /// Serve a generated bundle locally with HTTP Range (206) support
    Serve(ServeArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum WorkerMode {
    /// Run in Web Worker with coi-serviceworker (graceful fallback to main thread if needed)
    Auto,
    /// Run in Web Worker with coi-serviceworker
    Worker,
    /// Run in Web Worker without coi-serviceworker (no first-visit reload, postMessage transport)
    WorkerNoCoi,
    /// Run on browser main thread (no service worker, single CPU)
    Main,
}

impl WorkerMode {
    fn as_str(&self) -> &'static str {
        match self {
            WorkerMode::Auto => "auto",
            WorkerMode::Worker => "worker",
            WorkerMode::WorkerNoCoi => "worker-no-coi",
            WorkerMode::Main => "main",
        }
    }

    fn uses_coi(&self) -> bool {
        matches!(self, WorkerMode::Auto | WorkerMode::Worker)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum AfterExitMode {
    /// Print exit status and drop into an interactive /bin/sh in /demo/work
    Shell,
    /// Automatically restart the demo command after 1 second
    Restart,
}

impl AfterExitMode {
    fn as_str(&self) -> &'static str {
        match self {
            AfterExitMode::Shell => "shell",
            AfterExitMode::Restart => "restart",
        }
    }
}

#[derive(Debug, Parser)]
struct BuildArgs {
    /// Path to a pre-built aarch64-unknown-linux-musl static ELF binary.
    /// If omitted, cross-builds the Cargo project in --cargo-dir (default: current directory).
    #[arg(long)]
    bin: Option<PathBuf>,

    /// Cargo project directory to cross-build when --bin is not specified
    #[arg(long)]
    cargo_dir: Option<PathBuf>,

    /// Binary target name (for multi-binary Cargo projects or custom name inside /demo/bin)
    #[arg(long)]
    bin_name: Option<String>,

    /// Additional aarch64 static binaries to install into /demo/bin
    #[arg(long = "extra-bin")]
    extra_bins: Vec<PathBuf>,

    /// Sample files or directories to bundle into /demo/work (SRC or SRC:DEST; repeatable)
    #[arg(short = 'f', long = "files")]
    files: Vec<String>,

    /// Startup command executed inside the Linux PTY (default: primary binary name)
    #[arg(long)]
    cmd: Option<String>,

    /// Behavior after the startup command exits
    #[arg(long, value_enum, default_value_t = AfterExitMode::Shell)]
    after_exit: AfterExitMode,

    /// Page and preview title (default: primary binary name)
    #[arg(long)]
    title: Option<String>,

    /// Short description shown in the header and README preview image
    #[arg(long, default_value = "Interactive CLI/TUI demo running on real Linux in WebAssembly")]
    description: String,

    /// Public demo URL (e.g. https://<user>.github.io/<repo>/) for README-SNIPPET.md
    #[arg(long)]
    url: Option<String>,

    /// Optional repository URL linked from the top bar
    #[arg(long)]
    repo: Option<String>,

    /// Output directory for the static site bundle
    #[arg(short = 'o', long, default_value = "dist")]
    out: PathBuf,

    /// Guest disk image format (ext4 with HTTP Range + OverlayFS, or pure-Rust tar via 9p)
    #[arg(long, value_enum, default_value_t = DiskFormatArg::Auto)]
    disk_format: DiskFormatArg,

    /// Browser execution mode
    #[arg(long, value_enum, default_value_t = WorkerMode::Auto)]
    worker: WorkerMode,

    /// Disable coi-serviceworker even when using worker mode
    #[arg(long)]
    no_coi: bool,

    /// Guest memory size in MiB
    #[arg(long, default_value_t = 256)]
    memory: u32,

    /// Guest CPU count (effective > 1 only in cross-origin isolated worker mode)
    #[arg(long, default_value_t = 1)]
    cpus: u32,

    /// Override local cache directory for downloaded runtime assets
    #[arg(long)]
    cache_dir: Option<PathBuf>,

    /// Use an existing extracted unkernel npm package directory instead of downloading
    #[arg(long)]
    unkernel_dir: Option<PathBuf>,
}

#[derive(Debug, Parser)]
struct ServeArgs {
    /// Directory to serve
    #[arg(default_value = "dist")]
    dir: PathBuf,

    /// Bind host
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Bind port
    #[arg(short = 'p', long, default_value_t = 8080)]
    port: u16,

    /// Emit Cross-Origin-Opener-Policy and Cross-Origin-Embedder-Policy directly from server
    #[arg(long)]
    coi: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DemoConfig {
    title: String,
    description: String,
    command: String,
    after_exit: String,
    worker_mode: String,
    coi_enabled: bool,
    memory_mib: u32,
    cpus: u32,
    repo_url: Option<String>,
    disk: DiskConfig,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiskConfig {
    format: String,
    url: String,
    size_bytes: u64,
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn format_bytes(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.2} MiB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{:.1} KiB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn gzip_size(path: &Path) -> Result<u64> {
    let data = fs::read(path)?;
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&data)?;
    let out = enc.finish()?;
    Ok(out.len() as u64)
}

fn run_build(args: BuildArgs) -> Result<()> {
    let resolved_bin = resolve_or_build_binary(
        args.bin.as_deref(),
        args.cargo_dir.as_deref(),
        args.bin_name.as_deref(),
    )?;

    let mappings: Vec<_> = args
        .files
        .iter()
        .map(|s| parse_file_mapping(s))
        .collect::<Result<Vec<_>>>()?;

    let title = args.title.unwrap_or_else(|| resolved_bin.name.clone());
    let command = args.cmd.unwrap_or_else(|| resolved_bin.name.clone());
    let include_coi = args.worker.uses_coi() && !args.no_coi;
    let effective_worker_mode = if args.no_coi && args.worker.uses_coi() {
        WorkerMode::WorkerNoCoi
    } else {
        args.worker
    };

    let cache_dir = match args.cache_dir {
        Some(p) => p,
        None => default_cache_dir()?,
    };

    let assets = resolve_all(&cache_dir, args.unkernel_dir.as_deref(), include_coi)?;

    fs::create_dir_all(&args.out)
        .with_context(|| format!("create output dir {}", args.out.display()))?;

    let staging = tempfile::Builder::new()
        .prefix("cli2web-stage-")
        .tempdir()
        .context("create staging tempdir")?;
    let sample_files = stage_demo_tree(staging.path(), &resolved_bin, &args.extra_bins, &mappings)?;

    let built_disk = build_disk_image(staging.path(), &args.out, args.disk_format)?;
    copy_vendor_assets(&assets, &args.out)?;
    write_licenses(&assets, &args.out)?;

    let coi_block = if include_coi { COI_SCRIPT_BLOCK } else { "" };
    let rendered_html = INDEX_HTML_TEMPLATE
        .replace("{{TITLE}}", &html_escape(&title))
        .replace("{{DESCRIPTION}}", &html_escape(&args.description))
        .replace("{{COI_SCRIPT}}", coi_block);

    fs::write(args.out.join("index.html"), rendered_html).context("write index.html")?;
    fs::write(args.out.join("app.js"), APP_JS_TEMPLATE).context("write app.js")?;
    fs::write(args.out.join("style.css"), STYLE_CSS_TEMPLATE).context("write style.css")?;

    let demo_cfg = DemoConfig {
        title: title.clone(),
        description: args.description.clone(),
        command: command.clone(),
        after_exit: args.after_exit.as_str().to_string(),
        worker_mode: effective_worker_mode.as_str().to_string(),
        coi_enabled: include_coi,
        memory_mib: args.memory,
        cpus: args.cpus.max(1),
        repo_url: args.repo.clone(),
        disk: DiskConfig {
            format: built_disk.format.as_str().to_string(),
            url: format!("./{}", built_disk.filename),
            size_bytes: built_disk.size_bytes,
        },
    };
    fs::write(
        args.out.join("config.json"),
        serde_json::to_string_pretty(&demo_cfg)?,
    )
    .context("write config.json")?;

    generate_preview_and_snippet(
        &PreviewConfig {
            title: &title,
            description: &args.description,
            command: &command,
            demo_url: args.url.as_deref(),
            sample_files: &sample_files,
        },
        &args.out,
    )?;

    // Compute bundle size summary.
    let mut total_raw = 0u64;
    let mut total_gz = 0u64;
    for entry in WalkDir::new(&args.out) {
        let entry = entry?;
        if entry.file_type().is_file() {
            total_raw += entry.metadata()?.len();
            total_gz += gzip_size(entry.path())?;
        }
    }

    println!();
    println!("cli2web build complete -> {}", args.out.display());
    println!(
        "  Binary:       {} ({}, {})",
        resolved_bin.name,
        resolved_bin.path.display(),
        if resolved_bin.is_static { "static aarch64" } else { "dynamic aarch64" }
    );
    println!("  Startup cmd:  {}", command);
    println!(
        "  Guest disk:   {} ({}, {})",
        built_disk.path.display(),
        built_disk.format.as_str(),
        format_bytes(built_disk.size_bytes)
    );
    println!("  Sample files: {}", sample_files.len());
    println!(
        "  Worker mode:  {} (coi-serviceworker: {})",
        effective_worker_mode.as_str(),
        if include_coi { "enabled" } else { "disabled" }
    );
    println!(
        "  Bundle size:  {} raw / ~{} gzipped",
        format_bytes(total_raw),
        format_bytes(total_gz)
    );
    println!("  Preview card: {}", args.out.join("preview.svg").display());
    println!("  README copy:  {}", args.out.join("README-SNIPPET.md").display());
    println!("  Licenses:     {}", args.out.join("THIRD-PARTY.md").display());
    println!();
    println!("Test locally:");
    println!("  cli2web serve {}", args.out.display());

    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Build(args) => run_build(*args),
        Commands::Serve(args) => serve(ServeOptions {
            dir: args.dir,
            host: args.host,
            port: args.port,
            coi_headers: args.coi,
        }),
    }
}
