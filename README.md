<p align="center"><img src="docs/assets/banner.png" alt="cli2web: Turn CLI and TUI tools into zero-server browser demos" width="880"></p>
<p align="center"><strong>Turn CLI and TUI tools into zero-server browser demos</strong></p>
<p align="center"><a href="https://github.com/conao3/rust-cli2web/actions/workflows/ci.yml"><img src="https://github.com/conao3/rust-cli2web/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a> <a href="https://crates.io/crates/cli2web"><img src="https://img.shields.io/crates/v/cli2web" alt="crates.io"></a> <a href="LICENSE"><img src="https://img.shields.io/github/license/conao3/rust-cli2web" alt="License: Apache-2.0"></a> <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-edition%202024-orange" alt="Rust edition 2024"></a> <a href="https://github.com/conao3/rust-cli2web/stargazers"><img src="https://img.shields.io/github/stars/conao3/rust-cli2web?style=flat" alt="GitHub stars"></a></p>
<p align="center"><a href="#quick-start">Quick start</a> | <a href="#live-demo">Live demo</a> | <a href="#capabilities">Capabilities</a> | <a href="#license">License</a></p>
<h1>cli2web</h1>

Sharing an interactive CLI or TUI tool on the web usually forces a trade-off between paying for hosted container backends, recording passive GIFs, or rewriting code for WASI without `fork` or PTY support. `cli2web` compiles interactive command-line and terminal applications into static browser demos that execute directly in the visitor's browser. Deploy the generated directory on any static host with zero server runtime.

## Quick start

### Run with Nix (all-in-one)

Nix bundles the cross-compilation toolchain and filesystem utilities automatically:

```bash
nix run github:conao3/rust-cli2web -- --help
```

### Install from crates.io

`cli2web` 0.1.2 is published on crates.io. Install the Linux musl target and ensure `mkfs.ext4` (from `e2fsprogs`) is available on your `PATH`:

```bash
rustup target add aarch64-unknown-linux-musl
cargo install cli2web
cli2web --help
```

## Live demo

Try the browser demo hosted on GitHub Pages at [conao3.github.io/rust-cli2web](https://conao3.github.io/rust-cli2web/).

### Preview card

<p align="center"><img src="docs/assets/preview-card.png" alt="cli2web preview card" width="760"></p>

### Interactive terminal

<p align="center"><img src="docs/assets/demo-terminal.png" alt="cli2web interactive browser terminal" width="760"></p>

## Capabilities

| Capability | Details |
| --- | --- |
| Zero-server hosting | Outputs a self-contained static bundle ready for GitHub Pages, S3, or any CDN. |
| Full PTY and `fork` | Runs real `aarch64-unknown-linux-musl` binaries in the browser with interactive terminal support. |
| Interactive TUI support | Preserves keyboard navigation, colors, and screen redraws for terminal user interfaces. |
| Reproducible packaging | Supports single-command Nix execution or Cargo installation with `mkfs.ext4`. |
| Embeddable presentation | Generates a preview card alongside the full interactive terminal view. |

### Requirements for local Cargo builds

- Rust toolchain (edition 2024) with the `aarch64-unknown-linux-musl` target installed via `rustup`.
- `mkfs.ext4` available on `PATH` for assembling the root filesystem image.

## License

`cli2web` itself is licensed under the Apache License 2.0. See [LICENSE](LICENSE) for full terms.

Generated web bundles include third-party components licensed under GPL-2.0 and MIT. Each generated bundle includes `THIRD-PARTY.md` and a `licenses/` directory documenting those upstream licenses.
