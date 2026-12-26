# CI execution time

## One measured opportunity

CI runs Cargo in the Nix development shell without restoring the Cargo registry or target directory. With dependencies downloaded, two consecutive runs of `time cargo test --locked --offline --no-run` against the same initially empty CARGO_TARGET_DIR in this VM take **54.813 s empty and 0.117 s populated**. Both exit 0. The difference is **54.696 execution seconds** for an unchanged test build, excluding queue time. This is a local reuse estimate. Actual Actions savings depend on cache transfer, source changes and artifacts already built by Clippy.

Measure a cache for the registry and compatible build artifacts in ci.yml. Key by OS, architecture, compiler, flake.lock and both Cargo lockfiles. Restrict cache writes to trusted runs. Compare total step time including restore and save before enabling. Keep the separate Nix package build for offline packaging and wrapper checks.

## Workflow inventory

- ci.yml has a 30 minute timeout and no PR concurrency group. A per-PR group could cancel superseded checks. Each canceled job saves only its remaining runtime. The check and audit targets both sync Leanfran, but proof checks and mutation checks differ.
- audit.yml runs weekly or manually with a 30 minute timeout. It has no explicit Nix store cache.
- deploy-pages.yml serializes deployments. Build and deploy both lack explicit timeouts. The build uses nix run with no explicit store or demo Cargo cache.
- release.yml serializes releases. All four jobs have timeouts. The check and publish jobs install Nix independently. Dry-run verification and publication have distinct effects.
- All four use tagged actions. No explicit single-job limit or cargo install step appears. The Nix installer alone does not persist local build outputs between runners. No workflow changes are required for this audit.
