use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use cli2web::assets::{copy_vendor_assets, default_cache_dir, resolve_all};
use cli2web::builder::{
    parse_file_mapping, resolve_or_build_binary, stage_demo_tree, validate_bin_name,
};
use cli2web::clean::{check_clean_target, clean_out_dir, remove_managed_path};
use cli2web::disk::{BuiltDiskFormat, DiskFormatArg, build_disk_image};
use cli2web::error::{UsageError, exit_code};
use cli2web::licenses::write_licenses;
use cli2web::policy::{model as policy_model, nat_from_u64, nat_to_u64};
use cli2web::preview::{PreviewConfig, generate_preview_and_snippet};
use cli2web::server::{ServeOptions, serve};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use walkdir::WalkDir;

const INDEX_HTML_TEMPLATE: &str = include_str!("../assets/index.html");
const APP_JS_TEMPLATE: &str = include_str!("../assets/app.js");
const STYLE_CSS_TEMPLATE: &str = include_str!("../assets/style.css");

const COI_SCRIPT_BLOCK: &str = r#"<script>
    (() => {
      if (window.crossOriginIsolated) {
        try { sessionStorage.removeItem("cli2web_coi_reloaded"); } catch {}
      }
      let alreadyReloaded = false;
      try { alreadyReloaded = sessionStorage.getItem("cli2web_coi_reloaded") === "1"; } catch {}
      const canRegister = window.crossOriginIsolated === false && !alreadyReloaded && window.isSecureContext && !!navigator.serviceWorker;
      let resolvePending;
      if (canRegister) {
        window.__cli2webCoiPending = new Promise((resolve) => {
          resolvePending = resolve;
          setTimeout(resolve, 1500);
        });
      }
      let reloadScheduled = false;
      window.coi = {
        shouldRegister: () => canRegister,
        doReload: () => {
          if (reloadScheduled) return;
          reloadScheduled = true;
          try { sessionStorage.setItem("cli2web_coi_reloaded", "1"); } catch {}
          const finishReload = () => window.location.reload();
          if (navigator.serviceWorker && !navigator.serviceWorker.controller) {
            let reloaded = false;
            const once = () => {
              if (reloaded) return;
              reloaded = true;
              finishReload();
            };
            navigator.serviceWorker.addEventListener("controllerchange", once, { once: true });
            setTimeout(once, 800);
          } else {
            finishReload();
          }
        },
        quiet: true
      };
      if (canRegister) {
        navigator.serviceWorker.ready.then(() => {
          if (!reloadScheduled && resolvePending) setTimeout(resolvePending, 150);
        }).catch(() => {
          if (resolvePending) resolvePending();
        });
      }
    })();
  </script>
  <script src="./coi-serviceworker.min.js"></script>"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    Json,
    Text,
    Table,
}

#[derive(Debug, Parser)]
#[command(
    name = "cli2web",
    version,
    about = "Convert CLI/TUI tools into zero-server GitHub Pages browser demos powered by unkernel (Linux on WebAssembly)"
)]
struct Cli {
    /// Output format (json, text, or table); server start-server always prints one JSON line
    #[arg(long, global = true, value_enum, default_value_t = OutputFormat::Json)]
    output: OutputFormat,

    /// Emit verbose diagnostic output to stderr
    #[arg(long, global = true, overrides_with = "no_debug")]
    debug: bool,

    /// Turn off --debug
    #[arg(long, global = true, overrides_with = "debug")]
    no_debug: bool,

    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Build browser demo bundles from CLI/TUI tools
    Bundle {
        #[command(subcommand)]
        subcommand: BundleSubcommand,
    },
    /// Serve generated browser demo bundles locally
    Server {
        #[command(subcommand)]
        subcommand: ServerSubcommand,
    },
}

#[derive(Debug, Subcommand)]
enum BundleSubcommand {
    /// Build a static browser demo bundle, preview SVG, and GitHub README snippet
    BuildBundle(Box<BuildBundleArgs>),
}

#[derive(Debug, Subcommand)]
enum ServerSubcommand {
    /// Start an HTTP/1.1 static server with HTTP Range (206) support
    StartServer(StartServerArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum WorkerMode {
    /// Run in Web Worker with coi-serviceworker (fallback to main thread if needed)
    Auto,
    /// Run in Web Worker with coi-serviceworker
    Worker,
    /// Run in Web Worker without coi-serviceworker (no first-visit reload)
    WorkerNoCoi,
    /// Run on browser main thread (no service worker, single CPU)
    Main,
}

impl WorkerMode {
    fn to_model(self) -> policy_model::WorkerKind {
        match self {
            WorkerMode::Auto => policy_model::WorkerKind::Auto,
            WorkerMode::Worker => policy_model::WorkerKind::Worker,
            WorkerMode::WorkerNoCoi => policy_model::WorkerKind::WorkerNoCoi,
            WorkerMode::Main => policy_model::WorkerKind::Main,
        }
    }
}

fn worker_kind_str(kind: &policy_model::WorkerKind) -> &'static str {
    match kind {
        policy_model::WorkerKind::Auto => "auto",
        policy_model::WorkerKind::Worker => "worker",
        policy_model::WorkerKind::WorkerNoCoi => "worker-no-coi",
        policy_model::WorkerKind::Main => "main",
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
struct BuildBundleArgs {
    /// Path to a pre-built aarch64-unknown-linux-musl static ELF binary
    #[arg(long, conflicts_with = "cargo_dir")]
    bin: Option<PathBuf>,

    /// Cargo project directory to cross-build when --bin is omitted
    #[arg(long)]
    cargo_dir: Option<PathBuf>,

    /// Guest filename in /demo/bin when used with --bin, or Cargo binary target name when used with --cargo-dir
    #[arg(long)]
    bin_name: Option<String>,

    /// Additional aarch64 static binaries to install into /demo/bin
    #[arg(long, num_args = 1..)]
    extra_bins: Vec<PathBuf>,

    /// Sample files or directories to bundle into /demo/work (SRC or SRC:DEST)
    #[arg(long, num_args = 1..)]
    files: Vec<String>,

    /// Startup command executed inside the Linux PTY (supports file:// and file:///dev/stdin)
    #[arg(long, conflicts_with = "guest_args")]
    cmd: Option<String>,

    /// Pass one literal argument to the primary binary (repeatable; use --arg=VALUE for leading hyphens)
    #[arg(long = "arg", value_name = "VALUE")]
    guest_args: Vec<String>,

    /// Set a public guest environment variable for demo and shell sessions (repeatable)
    #[arg(long = "env", value_name = "KEY=VALUE")]
    guest_env: Vec<String>,

    /// Behavior after the startup command exits
    #[arg(long, value_enum, default_value_t = AfterExitMode::Shell)]
    after_exit: AfterExitMode,

    /// Page and preview title (default: primary binary name; supports file://)
    #[arg(long)]
    title: Option<String>,

    /// Short description shown in the header and README preview image (supports file://)
    #[arg(
        long,
        default_value = "Interactive CLI/TUI demo running on real Linux in WebAssembly"
    )]
    description: String,

    /// Public demo URL (e.g. https://<user>.github.io/<repo>/) for README-SNIPPET.md
    #[arg(long)]
    url: Option<String>,

    /// Optional repository URL linked from the top bar
    #[arg(long)]
    repo: Option<String>,

    /// Output directory for the static site bundle
    #[arg(long, default_value = "dist")]
    out: PathBuf,

    /// Remove everything except .git from an existing bundle in --out before writing
    #[arg(long, overrides_with = "no_clean")]
    clean: bool,

    /// Keep files in --out that cli2web does not manage (default)
    #[arg(long, overrides_with = "clean")]
    no_clean: bool,

    /// Guest disk image format (ext4 with HTTP Range + OverlayFS, or pure-Rust tar via 9p)
    #[arg(long, value_enum, default_value_t = DiskFormatArg::Auto)]
    disk_format: DiskFormatArg,

    /// Browser execution mode
    #[arg(long, value_enum, default_value_t = WorkerMode::Auto)]
    worker: WorkerMode,

    /// Enable coi-serviceworker (default for --worker auto and worker; rejected for worker-no-coi and main)
    #[arg(long, overrides_with = "no_coi")]
    coi: bool,

    /// Disable coi-serviceworker even when using worker mode
    #[arg(long, overrides_with = "coi")]
    no_coi: bool,

    /// Guest memory size in MiB (64..=4096)
    #[arg(long, default_value_t = 256, value_parser = clap::value_parser!(u32).range(64..=4096))]
    memory: u32,

    /// Guest CPU count (1..=16; >1 active when cross-origin isolated in worker mode)
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=16))]
    cpus: u32,

    /// Override local cache directory for downloaded runtime assets
    #[arg(long)]
    cache_dir: Option<PathBuf>,

    /// Use an existing extracted unkernel npm package directory instead of downloading
    #[arg(long)]
    unkernel_dir: Option<PathBuf>,
}

#[derive(Debug, Parser)]
struct StartServerArgs {
    /// Directory to serve
    #[arg(long, default_value = "dist")]
    dir: PathBuf,

    /// Bind host
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Bind port
    #[arg(long, default_value_t = 8080)]
    port: u16,

    /// Emit Cross-Origin-Opener-Policy and Cross-Origin-Embedder-Policy directly from server
    #[arg(long, overrides_with = "no_coi")]
    coi: bool,

    /// Do not emit COOP/COEP headers from server (simulate GitHub Pages)
    #[arg(long, overrides_with = "coi")]
    no_coi: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DemoConfig {
    title: String,
    description: String,
    command: String,
    env: BTreeMap<String, String>,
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

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct BuildBundleOutput {
    output_dir: String,
    binary_name: String,
    binary_path: String,
    static_binary: bool,
    startup_command: String,
    guest_disk_path: String,
    guest_disk_format: String,
    guest_disk_bytes: u64,
    sample_file_count: usize,
    worker_mode: String,
    coi_enabled: bool,
    cpus: u32,
    memory_mib: u32,
    bundle_raw_bytes: u64,
    bundle_gzip_bytes: u64,
    preview_svg_path: String,
    readme_snippet_path: String,
    third_party_path: String,
}

fn load_value(raw: &str) -> Result<String> {
    match policy_model::locate(raw) {
        policy_model::Location::Stdin => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .context("read value from stdin")?;
            Ok(buf.trim_end_matches(['\r', '\n']).to_owned())
        }
        policy_model::Location::File { path } => {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("read value from file://{path}"))?;
            Ok(content.trim_end_matches(['\r', '\n']).to_owned())
        }
        policy_model::Location::Literal { text } => Ok(text),
    }
}

fn check_worker_flags(worker: WorkerMode, coi: bool) -> Result<()> {
    let mode = worker.to_model();
    let name = worker_kind_str(&mode);
    if policy_model::coi_conflicts(mode, coi) {
        return Err(UsageError::new(format!("--coi cannot be used with --worker {name}")).into());
    }
    Ok(())
}

fn check_single_stdin(values: &[(&str, Option<&str>)]) -> Result<()> {
    let readers: Vec<&str> = values
        .iter()
        .filter(|(_, value)| {
            value.is_some_and(|raw| policy_model::locate(raw) == policy_model::Location::Stdin)
        })
        .map(|(flag, _)| *flag)
        .collect();
    if readers.len() > 1 {
        return Err(UsageError::new(format!(
            "only one parameter can read file:///dev/stdin, got {}",
            readers.join(", ")
        ))
        .into());
    }
    Ok(())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn shell_word(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn build_guest_command(name: &str, args: &[String]) -> String {
    let program = format!("/demo/bin/{name}");
    std::iter::once(&program)
        .chain(args)
        .map(|s| shell_word(s))
        .collect::<Vec<_>>()
        .join(" ")
}

fn validate_http_url(flag: &str, raw: &str) -> Result<()> {
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"));
    let Some(rest) = rest else {
        return Err(UsageError::new(format!(
            "invalid {flag} value {raw:?}: must start with http:// or https://"
        ))
        .into());
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(UsageError::new(format!(
            "invalid {flag} value {raw:?}: must be a valid http:// or https:// URL without whitespace or control characters"
        )).into());
    }
    Ok(())
}

fn parse_guest_env(entries: &[String]) -> Result<BTreeMap<String, String>> {
    let mut env = BTreeMap::new();
    for entry in entries {
        let Some((key, value)) = entry.split_once('=') else {
            return Err(UsageError::new("--env must be KEY=VALUE").into());
        };
        let mut key_bytes = key.bytes();
        if !key_bytes
            .next()
            .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
            || !key_bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
        {
            return Err(UsageError::new(format!(
                "invalid guest environment variable name: {key:?}"
            ))
            .into());
        }
        if env.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(
                UsageError::new(format!("duplicate guest environment variable: {key}")).into(),
            );
        }
    }
    Ok(env)
}

fn render_index(title: &str, description: &str, coi_block: &str) -> String {
    let title = html_escape(title);
    let description = html_escape(description);
    let mut parts = INDEX_HTML_TEMPLATE.split("{{");
    let mut rendered = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        if let Some((key, rest)) = part.split_once("}}") {
            let value = match key {
                "TITLE" => Some(title.as_str()),
                "DESCRIPTION" => Some(description.as_str()),
                "COI_SCRIPT" => Some(coi_block),
                _ => None,
            };
            if let Some(value) = value {
                rendered.push_str(value);
                rendered.push_str(rest);
                continue;
            }
        }
        rendered.push_str("{{");
        rendered.push_str(part);
    }
    rendered
}

fn collect_managed_bundle_files(
    out_dir: &Path,
    disk_filename: &str,
    include_coi: bool,
) -> Result<Vec<PathBuf>> {
    let mut files = vec![
        out_dir.join(disk_filename),
        out_dir.join("index.html"),
        out_dir.join("app.js"),
        out_dir.join("style.css"),
        out_dir.join("config.json"),
        out_dir.join("preview.svg"),
        out_dir.join("README-SNIPPET.md"),
        out_dir.join("THIRD-PARTY.md"),
    ];
    if include_coi {
        files.push(out_dir.join("coi-serviceworker.min.js"));
    }
    for subdir in ["vendor", "licenses"] {
        for entry in WalkDir::new(out_dir.join(subdir)).sort_by_file_name() {
            let entry = entry?;
            if entry.file_type().is_file() {
                files.push(entry.into_path());
            }
        }
    }
    Ok(files)
}

fn gzip_size(path: &Path) -> Result<u64> {
    #[derive(Default)]
    struct CompressedSize(u64);

    impl Write for CompressedSize {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len() as u64;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut enc = GzEncoder::new(CompressedSize::default(), Compression::default());
    io::copy(&mut fs::File::open(path)?, &mut enc)?;
    Ok(enc.finish()?.0)
}

fn emit_output(out: &BuildBundleOutput, format: OutputFormat) -> Result<()> {
    match format {
        OutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(out)?);
        }
        OutputFormat::Text => {
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                out.output_dir,
                out.binary_name,
                out.guest_disk_format,
                out.bundle_raw_bytes,
                out.bundle_gzip_bytes,
                out.worker_mode
            );
        }
        OutputFormat::Table => {
            let rows = [
                ("OutputDir", out.output_dir.clone()),
                ("BinaryName", out.binary_name.clone()),
                ("BinaryPath", out.binary_path.clone()),
                ("StaticBinary", out.static_binary.to_string()),
                ("StartupCommand", out.startup_command.clone()),
                ("GuestDiskPath", out.guest_disk_path.clone()),
                ("GuestDiskFormat", out.guest_disk_format.clone()),
                ("GuestDiskBytes", out.guest_disk_bytes.to_string()),
                ("SampleFileCount", out.sample_file_count.to_string()),
                ("WorkerMode", out.worker_mode.clone()),
                ("CoiEnabled", out.coi_enabled.to_string()),
                ("Cpus", out.cpus.to_string()),
                ("MemoryMib", out.memory_mib.to_string()),
                ("BundleRawBytes", out.bundle_raw_bytes.to_string()),
                ("BundleGzipBytes", out.bundle_gzip_bytes.to_string()),
                ("PreviewSvgPath", out.preview_svg_path.clone()),
                ("ReadmeSnippetPath", out.readme_snippet_path.clone()),
                ("ThirdPartyPath", out.third_party_path.clone()),
            ];
            for (k, v) in rows {
                println!("{k:20} {v}");
            }
        }
    }
    Ok(())
}

fn run_build(args: BuildBundleArgs, output_format: OutputFormat, debug: bool) -> Result<()> {
    if let Some(ref url) = args.url {
        validate_http_url("--url", url)?;
    }
    if let Some(ref repo) = args.repo {
        validate_http_url("--repo", repo)?;
    }
    if let Some(ref name) = args.bin_name {
        validate_bin_name(name)?;
    }
    check_worker_flags(args.worker, args.coi)?;
    let env = parse_guest_env(&args.guest_env)?;
    let text_values = [
        ("--title", args.title.as_deref()),
        ("--description", Some(args.description.as_str())),
        ("--cmd", args.cmd.as_deref()),
    ];
    check_single_stdin(&text_values)?;
    let mappings: Vec<_> = args
        .files
        .iter()
        .map(|s| parse_file_mapping(s))
        .collect::<Result<Vec<_>>>()?;
    let cache_dir = match args.cache_dir {
        Some(ref dir) => dir.clone(),
        None => default_cache_dir()?,
    };
    if args.clean {
        let mut protected = vec![std::env::current_dir().context("read current directory")?];
        protected.extend(std::env::var_os("HOME").map(PathBuf::from));
        protected.push(cache_dir.clone());
        protected.extend(args.bin.clone());
        protected.extend(args.cargo_dir.clone());
        protected.extend(args.unkernel_dir.clone());
        protected.extend(args.extra_bins.iter().cloned());
        protected.extend(mappings.iter().map(|mapping| mapping.src.clone()));
        for (_, value) in text_values {
            if let Some(policy_model::Location::File { path }) = value.map(policy_model::locate) {
                protected.push(PathBuf::from(path));
            }
        }
        check_clean_target(&args.out, &protected)?;
    }

    let description = load_value(&args.description)?;
    let title = args.title.as_deref().map(load_value).transpose()?;
    let command = args.cmd.as_deref().map(load_value).transpose()?;
    let resolved_bin = resolve_or_build_binary(
        args.bin.as_deref(),
        args.cargo_dir.as_deref(),
        args.bin_name.as_deref(),
    )?;
    let title = title.unwrap_or_else(|| resolved_bin.name.clone());
    let command =
        command.unwrap_or_else(|| build_guest_command(&resolved_bin.name, &args.guest_args));

    let plan = policy_model::resolve_worker(
        args.worker.to_model(),
        args.no_coi,
        nat_from_u64(args.cpus as u64),
    );
    let include_coi = plan.include_coi;
    let effective_worker_mode = worker_kind_str(&plan.effective_mode).to_string();
    let effective_cpus = nat_to_u64(&plan.cpus) as u32;

    if debug {
        eprintln!(
            "[cli2web] worker={effective_worker_mode} coi={include_coi} cpus={effective_cpus}"
        );
    }

    let staging = tempfile::Builder::new()
        .prefix("cli2web-stage-")
        .tempdir()
        .context("create staging tempdir")?;
    let sample_files = stage_demo_tree(staging.path(), &resolved_bin, &args.extra_bins, &mappings)?;
    let assets = resolve_all(&cache_dir, args.unkernel_dir.as_deref(), include_coi)?;

    if args.clean {
        clean_out_dir(&args.out)?;
    }
    fs::create_dir_all(&args.out)
        .with_context(|| format!("create output dir {}", args.out.display()))?;
    let built_disk = build_disk_image(staging.path(), &args.out, args.disk_format)?;
    let stale_disk = match built_disk.format {
        BuiltDiskFormat::Ext4 => args.out.join("demo.tar"),
        BuiltDiskFormat::Tar => args.out.join("demo.ext4"),
    };
    remove_managed_path(&stale_disk)?;
    if !include_coi {
        remove_managed_path(&args.out.join("coi-serviceworker.min.js"))?;
    }
    remove_managed_path(&args.out.join("vendor"))?;
    remove_managed_path(&args.out.join("licenses"))?;
    copy_vendor_assets(&assets, &args.out)?;
    write_licenses(&assets, &args.out)?;

    let coi_block = if include_coi { COI_SCRIPT_BLOCK } else { "" };
    let rendered_html = render_index(&title, &description, coi_block);

    fs::write(args.out.join("index.html"), rendered_html).context("write index.html")?;
    fs::write(args.out.join("app.js"), APP_JS_TEMPLATE).context("write app.js")?;
    fs::write(args.out.join("style.css"), STYLE_CSS_TEMPLATE).context("write style.css")?;

    let demo_cfg = DemoConfig {
        title: title.clone(),
        description: description.clone(),
        command: command.clone(),
        env,
        after_exit: args.after_exit.as_str().to_string(),
        worker_mode: effective_worker_mode.clone(),
        coi_enabled: include_coi,
        memory_mib: args.memory,
        cpus: effective_cpus,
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
            description: &description,
            command: &command,
            demo_url: args.url.as_deref(),
            sample_files: &sample_files,
            disk_format: built_disk.format,
            include_coi,
        },
        &args.out,
    )?;

    let managed_files = collect_managed_bundle_files(&args.out, &built_disk.filename, include_coi)?;
    let mut total_raw = 0u64;
    let mut total_gz = 0u64;
    for path in &managed_files {
        total_raw += fs::metadata(path)
            .with_context(|| format!("stat {}", path.display()))?
            .len();
        total_gz += gzip_size(path)?;
    }

    let report = BuildBundleOutput {
        output_dir: args.out.display().to_string(),
        binary_name: resolved_bin.name,
        binary_path: resolved_bin.path.display().to_string(),
        static_binary: resolved_bin.is_static,
        startup_command: command,
        guest_disk_path: built_disk.path.display().to_string(),
        guest_disk_format: built_disk.format.as_str().to_string(),
        guest_disk_bytes: built_disk.size_bytes,
        sample_file_count: sample_files.len(),
        worker_mode: effective_worker_mode,
        coi_enabled: include_coi,
        cpus: effective_cpus,
        memory_mib: args.memory,
        bundle_raw_bytes: total_raw,
        bundle_gzip_bytes: total_gz,
        preview_svg_path: args.out.join("preview.svg").display().to_string(),
        readme_snippet_path: args.out.join("README-SNIPPET.md").display().to_string(),
        third_party_path: args.out.join("THIRD-PARTY.md").display().to_string(),
    };
    emit_output(&report, output_format)?;
    Ok(())
}

/// The last flag wins. clap resolves `overrides_with` only within one command level, while these
/// global flags can appear on both sides of the subcommand.
fn debug_enabled(args: impl DoubleEndedIterator<Item = OsString>) -> bool {
    args.rev()
        .find(|arg| arg == "--debug" || arg == "--no-debug")
        .is_some_and(|arg| arg == "--debug")
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        TopCommand::Bundle {
            subcommand: BundleSubcommand::BuildBundle(args),
        } => run_build(*args, cli.output, cli.debug),
        TopCommand::Server {
            subcommand: ServerSubcommand::StartServer(args),
        } => serve(ServeOptions {
            dir: args.dir,
            host: args.host,
            port: args.port,
            coi_headers: args.coi && !args.no_coi,
            debug: cli.debug,
        }),
    }
}

fn main() -> ExitCode {
    let mut cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(err) => {
            let is_help_or_version = matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            );
            let _ = err.print();
            return if is_help_or_version {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(nat_to_u64(&policy_model::usage_exit_code()) as u8)
            };
        }
    };

    let debug = debug_enabled(std::env::args_os());
    cli.debug = debug;
    match std::panic::catch_unwind(AssertUnwindSafe(|| run(cli))) {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(err)) => {
            if debug {
                eprintln!("{err:?}");
            } else {
                eprintln!("error: {err:#}");
            }
            ExitCode::from(exit_code(&err))
        }
        // The default panic hook has already printed the message.
        Err(_) => ExitCode::from(nat_to_u64(&policy_model::fatal_exit_code()) as u8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_dotted_keys(src: &str, prefix: &str) -> Vec<String> {
        let mut keys = Vec::new();
        let mut rest = src;
        while let Some(idx) = rest.find(prefix) {
            let after = &rest[idx + prefix.len()..];
            let key: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                .collect();
            if !key.is_empty() && !keys.contains(&key) {
                keys.push(key);
            }
            rest = after;
        }
        keys
    }

    #[test]
    fn last_debug_flag_wins_across_command_levels() {
        for (line, expected) in [
            ("cli2web bundle", false),
            ("cli2web --debug bundle", true),
            ("cli2web --debug bundle --no-debug", false),
            ("cli2web --no-debug bundle --debug", true),
        ] {
            let args: Vec<OsString> = line.split(' ').map(OsString::from).collect();
            assert_eq!(debug_enabled(args.into_iter()), expected, "{line}");
        }
    }

    #[test]
    fn worker_and_stdin_conflicts_are_usage_errors() {
        for (worker, coi, ok) in [
            (WorkerMode::Auto, true, true),
            (WorkerMode::Worker, true, true),
            (WorkerMode::WorkerNoCoi, true, false),
            (WorkerMode::Main, true, false),
            (WorkerMode::Main, false, true),
        ] {
            assert_eq!(check_worker_flags(worker, coi).is_ok(), ok, "{worker:?}");
        }

        let stdin = Some("file:///dev/stdin");
        assert!(check_single_stdin(&[("--title", stdin), ("--cmd", Some("ls"))]).is_ok());
        let err = check_single_stdin(&[("--title", stdin), ("--cmd", stdin)]).unwrap_err();
        assert_eq!(exit_code(&err), 252);
        assert!(err.to_string().contains("--title, --cmd"), "{err}");
    }

    #[test]
    fn guest_args_are_literal_shell_words() {
        let args = ["", "hello world", "O'Reilly", "--help"].map(str::to_owned);
        assert_eq!(
            build_guest_command("my tool", &args),
            "'/demo/bin/my tool' '' 'hello world' 'O'\\''Reilly' --help"
        );
    }

    #[test]
    fn guest_env_accepts_empty_values_and_rejects_invalid_names_and_duplicates() {
        let entries = ["GREETING=hello=world", "_MAYBE="].map(str::to_owned);
        assert_eq!(
            parse_guest_env(&entries).unwrap()["GREETING"],
            "hello=world"
        );
        assert_eq!(parse_guest_env(&entries).unwrap()["_MAYBE"], "");
        for entries in [vec!["NO_VALUE"], vec!["1BAD=x"], vec!["A=1", "A=2"]] {
            assert!(
                parse_guest_env(&entries.into_iter().map(str::to_owned).collect::<Vec<_>>())
                    .is_err()
            );
        }
    }

    #[test]
    fn index_rendering_does_not_interpret_placeholders_from_user_text() {
        let html = render_index("{{DESCRIPTION}} & demo", "{{COI_SCRIPT}}", "");
        assert!(html.contains("<title>{{DESCRIPTION}} &amp; demo - Browser Demo</title>"));
        assert!(html.contains(r#"content="{{COI_SCRIPT}}""#));
    }

    #[test]
    fn http_url_validation_rejects_non_http_schemes_and_whitespace() {
        assert!(validate_http_url("--url", "https://example.com/demo/").is_ok());
        assert!(validate_http_url("--repo", "http://localhost:8080/repo").is_ok());
        assert!(validate_http_url("--url", "https://example.com?q=1#frag").is_ok());
        assert!(validate_http_url("--repo", "http://localhost:8080#frag").is_ok());
        for bad in [
            "javascript:alert(1)",
            "data:text/html,hi",
            "ftp://example.com",
            "https://",
            "https:///path",
            "https://?q",
            "http://#frag",
            "https://example.com/a b",
            "https://example.com/a\nb",
        ] {
            assert!(
                validate_http_url("--url", bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn demo_config_keys_match_app_js() {
        let cfg = DemoConfig {
            title: "demo".to_string(),
            description: "desc".to_string(),
            command: "demo".to_string(),
            env: BTreeMap::new(),
            after_exit: "shell".to_string(),
            worker_mode: "auto".to_string(),
            coi_enabled: true,
            memory_mib: 512,
            cpus: 2,
            repo_url: Some("https://example.com/repo".to_string()),
            disk: DiskConfig {
                format: "tar".to_string(),
                url: "./demo.tar".to_string(),
                size_bytes: 1024,
            },
        };
        let json = serde_json::to_value(&cfg).unwrap();

        let mut refs = extract_dotted_keys(APP_JS_TEMPLATE, "cfg.");
        refs.extend(extract_dotted_keys(APP_JS_TEMPLATE, "state.config."));
        assert!(refs.contains(&"memoryMib".to_string()), "{refs:?}");
        assert!(refs.contains(&"workerMode".to_string()), "{refs:?}");
        assert!(refs.contains(&"afterExit".to_string()), "{refs:?}");
        assert!(refs.contains(&"cpus".to_string()), "{refs:?}");
        assert!(refs.contains(&"disk.url".to_string()), "{refs:?}");
        assert!(refs.contains(&"disk.format".to_string()), "{refs:?}");
        assert!(refs.contains(&"repoUrl".to_string()), "{refs:?}");
        assert!(refs.contains(&"command".to_string()), "{refs:?}");

        for path in refs {
            let mut cur = &json;
            for part in path.split('.') {
                cur = cur.get(part).unwrap_or_else(|| {
                    panic!(
                        "app.js references `{path}` which is missing from DemoConfig JSON: {json}"
                    )
                });
            }
        }
    }
}
