.PHONY: check
check:
	nix fmt -- --ci
	leanfran --lang rust check
	cargo clippy --all-targets -- -D warnings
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
