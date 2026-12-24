<p align="center">
  <img src="docs/assets/banner.png" alt="cli2web: Turn CLI and TUI tools into zero-server browser demos" width="880">
</p>

<p align="center"><strong>Turn CLI and TUI tools into zero-server browser demos</strong></p>

<p align="center">
  <a href="https://github.com/conao3/rust-cli2web/actions/workflows/ci.yml"><img src="https://github.com/conao3/rust-cli2web/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a>
  <a href="https://crates.io/crates/cli2web"><img src="https://img.shields.io/crates/v/cli2web" alt="crates.io"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/conao3/rust-cli2web" alt="License: Apache-2.0"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-edition%202024-orange" alt="Rust edition 2024"></a>
  <a href="lean-toolchain"><img src="https://img.shields.io/badge/Lean-v4.35.0-blue" alt="Lean v4.35.0"></a>
  <a href="https://github.com/conao3/rust-cli2web/stargazers"><img src="https://img.shields.io/github/stars/conao3/rust-cli2web?style=flat" alt="GitHub stars"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> |
  <a href="#live-demo">Live demo</a> |
  <a href="#cli">CLI</a> |
  <a href="#generated-bundle">Generated bundle</a> |
  <a href="#license-separation">License separation</a> |
  <a href="#formal-verification">Formal verification</a> |
  <a href="#development">Development</a>
</p>

# cli2web

Shipping an interactive demo for a CLI or TUI tool normally requires hosting a container backend, recording static GIFs that visitors cannot interact with, or rewriting the program for WASI without `fork`, `exec`, or real PTY signals.

`cli2web` compiles or packages an unmodified `aarch64-unknown-linux-musl` binary and sample files into a static site powered by [pithings/unkernel](https://github.com/pithings/unkernel) (Linux 7.x on WebAssembly) plus a GitHub README preview card and Markdown snippet. Deploy the output directory to GitHub Pages for zero server cost, and visitors can launch a real Linux terminal (PTY, `fork/exec`, `Ctrl-C`, and `SIGWINCH` resize) in one click.

The name `cli2web` pairs `cli` (command-line and terminal tools) with `2web` (to the web), describing the single-step conversion from a Linux CLI binary to a static web bundle.

## Quick start

Clone your Cargo project (or clone this repository to try `./examples/demo-tui`) and run one command. The Nix package bundles Cargo, the `aarch64-unknown-linux-musl` target, `rust-lld`, and `mkfs.ext4` (about 1.5 GiB in total), so it needs no Rust installation on the host:

```sh
nix run github:conao3/rust-cli2web -- bundle build-bundle \
  --cargo-dir ./examples/demo-tui \
  --files ./examples/demo-tui/samples/welcome.md ./examples/demo-tui/samples/server.log ./examples/demo-tui/samples/config.json \
  --title "demo-tui" \
  --url "https://<user>.github.io/<repo>/" \
  --out ./dist
```

Before: visitors only see static terminal screenshots in your `README.md` and must install your tool locally to try it.

After: `cli2web` writes a static GitHub Pages bundle and a one-line Markdown snippet (`./dist/README-SNIPPET.md`):

```json
{
  "OutputDir": "./dist",
  "BinaryName": "demo-tui",
  "BinaryPath": "./examples/demo-tui/target/aarch64-unknown-linux-musl/release/demo-tui",
  "StaticBinary": true,
  "StartupCommand": "/demo/bin/demo-tui",
  "GuestDiskPath": "./dist/demo.ext4",
  "GuestDiskFormat": "ext4",
  "GuestDiskBytes": 2883584,
  "SampleFileCount": 3,
  "WorkerMode": "auto",
  "CoiEnabled": true,
  "Cpus": 1,
  "MemoryMib": 256,
  "BundleRawBytes": 17638400,
  "BundleGzipBytes": 5998000,
  "PreviewSvgPath": "./dist/preview.svg",
  "ReadmeSnippetPath": "./dist/README-SNIPPET.md",
  "ThirdPartyPath": "./dist/THIRD-PARTY.md"
}
```

Without Nix, install from [crates.io](https://crates.io/crates/cli2web) and run the same `cli2web bundle build-bundle ...` command. `--cargo-dir` then uses the Rust toolchain on your `PATH`, and `demo.ext4` needs `mkfs.ext4`:

```sh
cargo install cli2web
rustup target add aarch64-unknown-linux-musl
```

Preview locally with HTTP Range (`206 Partial Content`) support:

```sh
nix run github:conao3/rust-cli2web -- server start-server --dir ./dist --port 8080
```

## Live demo

Click the generated preview card below to launch `examples/demo-tui` (a `ratatui` TUI running on Linux 7.x in WebAssembly) directly on GitHub Pages:

<p align="center">
  <a href="https://conao3.github.io/rust-cli2web/">
    <img src="docs/assets/preview-card.png" alt="Try demo-tui live in your browser" width="760">
  </a>
</p>

Browser terminal UI running `demo-tui` inside xterm.js with sample data (`examples/demo-tui/samples/`, default dark theme):

<p align="center">
  <img src="docs/assets/demo-terminal.png" alt="cli2web generated browser terminal running demo-tui" width="840">
</p>

## CLI

`cli2web` follows AWS CLI style grammar (`cli2web [global options] <command> <subcommand> [--parameter value ...]`) with PascalCase JSON output by default (`--output json|text|table`, `--debug` / `--no-debug`, `--version`).

| Exit code | Meaning |
| --- | --- |
| `0` | Success |
| `252` | Usage error: unknown, conflicting, malformed, or out-of-range parameters |
| `254` | Domain or runtime error: missing files, an unsupported binary, a failed build or download, a port in use |
| `255` | Unexpected failure: an unclassified I/O error or a panic |

### `bundle build-bundle`

Builds the static demo bundle, guest disk image, README preview card (`preview.svg`), and `README-SNIPPET.md`.

Key parameters:

- `--bin <PATH>`: Pre-built static `aarch64-unknown-linux-musl` ELF executable. The builder checks the 64-bit little-endian AArch64 header and program header table, and warns if a dynamic interpreter is present. Cannot be combined with `--cargo-dir`.
- `--cargo-dir <DIR>`: Cross-build a Cargo project for `aarch64-unknown-linux-musl` when `--bin` is omitted (default: the current directory; uses `rust-lld` automatically when available). The Nix package builds with its bundled stable toolchain. To use another toolchain, build the binary yourself and pass `--bin`.
- `--bin-name <NAME>`: Guest filename inside `/demo/bin` when used with `--bin`, or Cargo binary target name when used with `--cargo-dir`.
- `--extra-bins <PATH...>`: Additional static AArch64 binaries to place in `/demo/bin`.
- `--files <SRC[:DEST]...>`: Sample files or directories placed under `/demo/work`. An argument that names an existing path is used whole, so `log-12:00:00.txt` works. Otherwise the longest existing path before a `:` is `SRC`. A symlink passed as `SRC` is followed, and symlinks inside a directory are skipped with a warning.
- `--cmd <COMMAND>`: Startup shell command executed in the guest PTY (supports `file://` and `file:///dev/stdin`).
- `--arg <VALUE>`: Pass a literal argument to the primary binary. Repeat the flag for each argument, using `--arg=--help` for values that start with a hyphen. Cannot be combined with `--cmd`.
- `--env <KEY=VALUE>`: Set a guest environment variable for demo and shell sessions. Repeat for multiple variables. Values are public in `config.json`; do not use this option for secrets.
- `--after-exit shell|restart`: Drop into `/bin/sh` after exit (default) or restart the command.
- `--disk-format auto|ext4|tar`: Generate a compact journal-less `demo.ext4` (fetched lazily via HTTP Range with `ignoreValidator: true` for GitHub Pages and mounted under a writable `tmpfs` OverlayFS), or pure-Rust `demo.tar` via 9p when `mkfs.ext4` is unavailable. Both images use fixed timestamps and root ownership, and `demo.ext4` also uses a fixed UUID and hash seed, so the same inputs and the same `mkfs.ext4` version give the same bytes.
- `--worker auto|worker|worker-no-coi|main`, `--coi` / `--no-coi`: Configure Web Worker execution and `coi-serviceworker` cross-origin isolation. `--coi` is the default for `auto` and `worker`, and is rejected with `worker-no-coi` and `main`.
- `--memory <MIB>`, `--cpus <N>`: Guest memory (`64..=4096`, default 256 MiB) and CPU count (`1..=16`, default 1).
- `--title <TEXT|file://...>`, `--description <TEXT|file://...>`, `--url <URL>`, `--repo <URL>`, `--out <DIR>`: Metadata and output options (`--title` and `--description` accept `file://` and `file:///dev/stdin`; only one of `--title`, `--description`, and `--cmd` can read stdin; `--url` and `--repo` must start with `http://` or `https://`).
- `--clean` / `--no-clean`: Remove everything except `.git` from an existing bundle in `--out` before writing. The default keeps files that `cli2web` does not manage, such as `CNAME`. `--clean` refuses a directory that is not a generated bundle or that contains the current directory, the home directory, the cache, or an input.
- `--cache-dir <DIR>`: Override the asset cache directory (precedence: `--cache-dir`, `CLI2WEB_CACHE_DIR`, `$XDG_CACHE_HOME/cli2web`, `$HOME/.cache/cli2web`, then `<temp_dir>/cli2web-cache`).
- `--unkernel-dir <DIR>`: Use a local extracted `unkernel` npm package directory instead of downloading the pinned tarball.

### `server start-server`

Serves a generated directory over HTTP/1.1 with single-byte-range `GET` support (`206 Partial Content`) and prints a single PascalCase JSON line with the bound URL, whatever `--output` is. `--debug` logs every request with its status code to stderr. Dotfiles and dot directories such as `.git` return `404`.

- `--dir <DIR>`: Directory to serve (default `dist`).
- `--host <HOST>`, `--port <PORT>`: Listen address (default `127.0.0.1:8080`).
- `--coi` / `--no-coi`: Emit COOP/COEP headers directly from the server or leave them to `coi-serviceworker.min.js` (default `--no-coi` simulates GitHub Pages).

## Generated bundle

| File | Purpose |
| --- | --- |
| `index.html`, `app.js`, `style.css`, `config.json` | Self-contained terminal UI with `Restart demo`, `Shell`, and `Reset VM` buttons, boot status, and license links |
| `demo.ext4` or `demo.tar` | Guest disk image holding `/demo/bin/<tool>` and `/demo/work/<samples>` |
| `coi-serviceworker.min.js` | Enables COOP/COEP headers on GitHub Pages for `SharedArrayBuffer` transport |
| `vendor/unkernel/` | Pinned `unkernel.wasm` (Linux 7.3 + BusyBox 1.37.0, GPL-2.0-only; unkernel glue GPL-2.0-or-later) and `web.mjs` SDK (MIT) |
| `vendor/xterm/` | Pinned `@xterm/xterm` and `@xterm/addon-fit` ES modules (MIT) |
| `preview.svg`, `README-SNIPPET.md` | Clickable terminal preview card with play button overlay and one-line README snippet |
| `THIRD-PARTY.md`, `licenses/` | Full third-party license texts and upstream source references |

## License separation

- `cli2web` source code and crate are licensed under **Apache-2.0** ([LICENSE](LICENSE)) and contain zero GPL-licensed code or binaries.
- At build time, `cli2web` downloads pinned npm tarballs (`unkernel`, `@xterm/xterm`, `@xterm/addon-fit`, `coi-serviceworker`), verifies their SHA-256 digests, caches them in the local asset cache (`CLI2WEB_CACHE_DIR`, `$XDG_CACHE_HOME/cli2web`, `$HOME/.cache/cli2web`, or `<temp_dir>/cli2web-cache`), and writes `THIRD-PARTY.md`, `licenses/GPL-2.0.txt`, and `licenses/UNKERNEL-MIT.txt` into the generated output directory alongside footer links in `index.html`.

## Formal verification

Pure decision and sizing logic in `src/policy.rs` is written in Lean 4, compiled to Rust with [leanfran](https://github.com/conao3/lean-leanfran), and audited for mutant coverage with [leanassay](https://github.com/conao3/lean-leanassay) (`make audit`):

- `failureExitCode`: usage, unexpected, and domain failure exit codes.
- `locate`: `file:///dev/stdin`, `file://<path>`, and literal input classification.
- `resolveRange`: RFC 9110 byte-range clamping, bounds (`startPos <= endPos < total`), and empty-file rejection.
- `ext4SizeKib`: minimum 2 MiB floor, 64 KiB alignment, capacity coverage, and minimality.
- `resolveWorker`: COI enablement equivalence, `--no-coi` downgrade, and CPU clamping (`1..=16`).
- `coiConflicts`: worker modes that reject `--coi`.
- `isHiddenSegment`: dotfile path segments that the local server hides.
- `isAarch64Elf`: exact 64-bit little-endian AArch64 ELF header predicate.

## Development

CI runs `make check`. After Lake builds the proofs with `--wfail`,
[Leankeel](https://github.com/conao3/rust-leankeel) checks `.leanfran/rust/workspace/LeanRustGen/Embed`
using [leankeel.toml](leankeel.toml). It rejects `sorry`, custom axioms, dependencies on
nonstandard axioms, unsafe declarations, external declarations and `implemented_by`.
The `Audit` workflow runs `make audit` weekly and on demand.

```sh
nix develop --command make check
nix develop --command make audit
nix build
```
