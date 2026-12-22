# rust-cli2web

Rust edition 2024, clap derive (AWS CLI grammar), serde, leanfran, flake-parts, and treefmt-nix.
Follow shared `personal/notes/new-project-stack.md` and `personal/notes/lang/rust.md`.
Run `nix develop --command make check` and `nix build` before committing, and `nix develop --command make audit` after editing Lean definitions or theorems.

## Stack and conventions

- Repository name: `conao3/rust-cli2web`; crate and binary name: `cli2web`; license: `Apache-2.0`.
- Default branch: `master` (no branch protection; `--delete-branch-on-merge` enabled).
- License boundary: `cli2web` itself ships zero GPL code. Runtime assets (`unkernel`, `@xterm/xterm`, `@xterm/addon-fit`, `coi-serviceworker`) are downloaded from pinned npm tarballs with SHA-256 verification at `cli2web bundle build-bundle` runtime and documented in the generated `THIRD-PARTY.md` and `licenses/`.
- CLI grammar: `<cli> [--output json|text|table] [--debug] <command> <subcommand> [--kebab-case ...]`, PascalCase JSON keys, exit codes `0` / `252` / `254` / `255`.

## Lean and Rust

Pure rules that do not perform I/O live in Lean 4 blocks embedded via `leanfran::lean!` and generated into Rust. Rust modules call the generated functions directly without duplicating logic.

- `src/policy.rs` (`pub mod model`):
  - `locate`: classifies `file:///dev/stdin`, `file://<path>`, and literal strings. Theorems: `locate_stdin`, `locate_stdin_iff`, `locate_file_iff`, `locate_literal_iff`.
  - `resolveRange`: resolves RFC 9110 HTTP byte ranges (suffix, open-ended, bounded) and enforces bounds. Theorems: `resolveRange_bounds`, `resolveRange_zero`, `resolveRange_suffix`, `resolveRange_open`, `resolveRange_bounded`, `resolveRange_none_when_empty_flags`.
  - `ext4SizeKib`: computes 64 KiB-aligned ext4 image sizes in KiB. Theorems: `ext4SizeKib_min`, `ext4SizeKib_aligned`, `ext4SizeKib_covers`, `ext4SizeKib_minimal`.
  - `resolveWorker`: resolves effective worker mode, `coi-serviceworker` enablement, and clamped CPU count (`1..=16`). Theorems: `resolveWorker_coi_iff`, `resolveWorker_mode_auto_nocoi`, `resolveWorker_mode_worker_nocoi`, `resolveWorker_mode_preserved`, `resolveWorker_cpus_bounds`, `resolveWorker_cpus_exact`.
  - `isAarch64Elf`: validates 64-bit little-endian `EM_AARCH64` ELF header fields. Theorem: `isAarch64Elf_iff`.
- Audit coverage (`audit/Audit/Policy.lean`, run via `make audit` using [leanassay](https://github.com/conao3/lean-leanassay)): covers `locate`, `resolveRange`, `ext4SizeKib`, `resolveWorker`, and `isAarch64Elf` (117 mutants total: 69 killed, 0 holes, 48 equivalent, 0 untested). Constant helpers (`usageExitCode`, `domainExitCode`, `fatalExitCode`) are excluded from `#assay` because they are scalar exit-code constants.

## Verification commands

Leankeel checks `.leanfran/rust/workspace/LeanRustGen/Embed` against `leankeel.toml` in
`make check`. Keep all six rules at `deny` for the proofs. `make audit` pins leanassay
to `da091b2d76c449ecb2894de1e7f9650c5a2edb0f` and treats warnings as errors.

- `nix develop --command make check`: runs `nix fmt -- --ci`, `leanfran --lang rust sync`, `lake -d .leanfran/rust/workspace build LeanRustEmbed --wfail`, Leankeel, `cargo clippy --all-targets -- -D warnings` (including `examples/demo-tui`), clean diff/untracked check on `.leanfran` and `leanfran.manifest.json`, and `cargo test`.
- `nix develop --command make audit`: runs `leanfran --lang rust sync` and `lake -d audit build --wfail` (leanassay `#assay` mutation checks; local only, not in CI).
- `nix build`: builds the offline `buildRustPackage` derivation.
