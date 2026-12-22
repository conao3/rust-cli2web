.PHONY: check
check:
	nix fmt -- --ci
	leanfran --lang rust sync
	lake -d .leanfran/rust/workspace build LeanRustEmbed --wfail
	leankeel --output text source check-source --config leankeel.toml --paths .leanfran/rust/workspace/LeanRustGen/Embed
	cargo clippy --all-targets -- -D warnings
	cargo clippy --manifest-path examples/demo-tui/Cargo.toml --locked --all-targets -- -D warnings
	git diff --exit-code -- .leanfran leanfran.manifest.json
	test -z "$$(git ls-files --others --exclude-standard -- .leanfran leanfran.manifest.json)"
	cargo test

.PHONY: audit
audit:
	leanfran --lang rust sync
	lake -d audit build --wfail

.PHONY: format
format:
	nix fmt
