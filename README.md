# cli2web

Convert Rust (or any Linux `aarch64`) CLI and TUI tools into a **zero-server, GitHub Pages-ready interactive browser demo** + **GitHub README preview card & 1-line Markdown snippet**, powered by [pithings/unkernel](https://github.com/pithings/unkernel) (Linux 7.x on WebAssembly).

## Features

- **1-command build**: Cross-builds your Cargo project to `aarch64-unknown-linux-musl` (or accepts a pre-built static binary with `--bin`) and packs sample files into a lightweight read-only `ext4` disk image (fetched lazily over HTTP Range requests with `ignoreValidator: true` for GitHub Pages) mounted under a writable `tmpfs` OverlayFS. Falls back to pure-Rust `demo.tar` + 9p/tmpfs if `mkfs.ext4` is unavailable.
- **Real Linux PTY in the browser**: Full `fork`/`exec`, `Ctrl-C`, `SIGWINCH` resize, 24-bit ANSI colors, and alternate screen (`ratatui`, `crossterm`, etc.) via `xterm.js` + `unkernel`.
- **Execution modes**: Web Worker + `coi-serviceworker` (`auto` / `worker`), Web Worker without reload (`worker-no-coi`), or main thread (`main`).
- **README assets included**: Generates `preview.svg` (terminal card with Play button overlay) and `README-SNIPPET.md` (1-line Markdown embed).
- **Clean license separation**: `cli2web` itself is dual-licensed **MIT OR Apache-2.0** and ships zero GPL code. Runtime assets (`unkernel.wasm`, `web.mjs`, `@xterm/xterm`, `@xterm/addon-fit`, `coi-serviceworker`) are fetched from pinned npm tarballs (SHA-256 verified and cached locally) at build time, and the generated `dist/` includes `THIRD-PARTY.md`, `licenses/GPL-2.0.txt`, `licenses/UNKERNEL-MIT.txt`, and UI footer attribution.
- **Built-in local server**: `cli2web serve ./dist` serves static files with full HTTP Range (`206 Partial Content`) support.

## Quick Start

```bash
# Build from a Cargo project (auto cross-builds for aarch64-unknown-linux-musl)
cli2web build \
  --cargo-dir ./examples/demo-tui \
  --files ./examples/demo-tui/samples/welcome.md \
  --files ./examples/demo-tui/samples/server.log \
  --files ./examples/demo-tui/samples/config.json \
  --title "demo-tui" \
  --description "Interactive ratatui TUI running on Linux 7.x in WebAssembly" \
  --url "https://<user>.github.io/<repo>/" \
  --out ./dist

# Or bundle a pre-built static aarch64-unknown-linux-musl binary
cli2web build --bin ./target/aarch64-unknown-linux-musl/release/mytool -f ./samples -o ./dist

# Preview locally (HTTP Range enabled)
cli2web serve ./dist
```

## Generated Output (`./dist`)

| File | Description |
| --- | --- |
| `index.html`, `app.js`, `style.css`, `config.json` | Self-contained terminal UI (Run / Shell / Reset buttons, status pill, license footer) |
| `demo.ext4` (or `demo.tar`) | Guest disk image containing `/demo/bin/<tool>` and `/demo/work/<samples>` |
| `coi-serviceworker.min.js` | Enables COOP/COEP cross-origin isolation on GitHub Pages for `SharedArrayBuffer` transport |
| `vendor/unkernel/` | Pinned `unkernel.wasm` (GPL-2.0-or-later) and browser SDK (`web.mjs`, MIT) |
| `vendor/xterm/` | Pinned `@xterm/xterm` and `@xterm/addon-fit` (MIT) |
| `preview.svg`, `README-SNIPPET.md` | Clickable GitHub README preview card and copy-paste Markdown snippet |
| `THIRD-PARTY.md`, `licenses/` | Full third-party license notices and GPL-2.0 text |

## License

- `cli2web` source code and crate: **MIT OR Apache-2.0** ([LICENSE-MIT](./LICENSE-MIT), [LICENSE-APACHE](./LICENSE-APACHE))
- Generated output bundles include third-party runtime assets governed by their respective licenses (notably `unkernel.wasm` under GPL-2.0-or-later); see `THIRD-PARTY.md` in each generated bundle.
