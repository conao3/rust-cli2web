# Stage 2 independent disproof

Stage 1 commit 193f8e9eec4c59bb46c77e3749a86b19a20c9ff4

4 survived / 5 disproved / 0 vetoed

Reviewed all six Stage 1 files and traced the nine numbered findings. Disproved includes changes rejected for insufficient evidence or low value. No intentional timeout or cancellation victim sleep is targeted. No source, tests, workflows, public exports, generated bindings or CLI contracts change.

## F01 survived - Hostless HTTP inputs

src/main.rs:428-445,593-598,706,724,911-929. After stripping the scheme, splitting only at slash leaves ?q or #frag as a nonempty host with no whitespace. Both flags pass. The snippet embeds the demo URL (src/preview.rs:193-207) and the browser attempts to parse repoUrl (assets/app.js:553-561). Neither consumer enforces CLI usage errors. Cover both flags with exit 252 while preserving valid hosts, ports, queries and fragments. Existing tests cover empty and slash-prefixed remainders and FTP.

## F02 survived - Startup stdout is truncated by the test

tests/server.rs:340-374. A valid startup JSON line followed immediately by a second line passes because read_line stops at the first newline and its temporary reader is dropped. Parsing Url already excludes empty input. The debug run discards startup entirely. Keep the reader through shutdown, include remaining stdout in the count for both runs and retain stderr checks. The single println in src/server.rs:595 currently meets README.md:139. This is a test defect.

## F03 disproved - No proven deterministic 503 speedup

tests/server.rs:246-258 holds 64 incomplete connections. The 80 ms pause is in the test thread, so no victim veto applies. src/server.rs:510-556 increments on accept before spawning, but client writes do not acknowledge admission. The public serve_on interface exposes no occupancy barrier. The 10 s read timeout and earlier requests also affect slot lifetime. No verified delay-free run or portable ordering guarantee establishes safe deletion. Preserve the 503 assertion and all timeouts.

## F04 survived - Git failure silently skips the inventory

tests/bundle.rs:907-960 maps both spawn failure and nonzero exit to an empty vector. The loop then runs zero times and the empty violations list passes even in a checkout. The pinned index has 58 tracked paths. Fail on unavailable or empty inventory in a checkout, including a worktree with a .git file. Allow an explicit skip for a source archive without Git metadata, including Nix builds. Preserve existing exclusions.

## F05 survived - Missing JSON counters compare equal

tests/bundle.rs:481-621 runs only with mkfs.ext4. Two empty JSON objects pass both counter comparisons because serde_json indexing yields Null for each absent field. README.md:66-67 and src/main.rs:333-351 specify numeric counters. Require each value to decode as u64 before comparing. Retain stale file and CNAME checks. Equal totals also survive swapping two files since src/main.rs:732-740 sums independent lengths. Avoid unconditional tree equality. The two dist paths normally yield the same preview link outside cwd but can differ under cwd (src/preview.rs:35-46,193-200). Control the URL before any byte comparison and exclude unmanaged CNAME.

## F06 disproved - Separate ELF fixtures serve distinct callers

src/builder.rs:557-605 returns mutable bytes for machine, offset and interpreter variations under cfg(test). tests/bundle.rs:27-39 writes a file for eight integration callers. The 120-byte layouts match but the integration crate cannot import private unit helpers. A shared source include adds coupling without fixing drift or a demonstrated failure. Keep validate_aarch64_elf and the public builder API intact.

## F07 disproved - Tar arguments already match

tests/bundle.rs:546-595 supplies identical bin, files, tar, no-coi, cache and runtime arguments with different output directories. Both statuses are checked and reports parsed. A local closure would address hypothetical drift only. No current mismatch or measured gain.

## F08 disproved - 431 responses already share a writer

src/server.rs:200-290 uses write_simple_response for all three exits. The request-line limit precedes method parsing and passes false. The byte and count limits after parsing pass head_only. tests/server.rs:282-293 covers a large GET header only. Repeated literals do not establish a defect. Avoid another wrapper and preserve HEAD, COI, logging and all limits.

## F09 disproved - Table section label

tests/bundle.rs:738-763 switches from text and snippet checks to a table command and checks OutputDir, BundleRawBytes and ThirdPartyPath. The short label is accurate and separates modes. Removing it alone is cosmetic.

## Gzip benchmark

Recomputing the ten paired log ratios in 10wh.md gives a 3.104x geometric mean and 2.753x lower 95% endpoint (t with 9 df). The synthetic kernel clears 1.5x. Twelve equal incompressible files favor four equal chunks. The managed list starts with one disk and mixes templates and vendor files (src/main.rs:498-545). A dominant disk remains serial. No representative end-to-end result or independent timing rerun supports a production change. Preserve ordered errors and totals.

## CI evidence

ci.yml runs make check, make audit and nix build. Clippy precedes tests in Makefile. The local 54.813 s versus 0.117 s comparison omits cache transfers and cannot predict Actions savings. Proof and mutation checks differ. deploy-pages.yml:14 already limits build to 30 minutes. Only deploy lacks an explicit timeout there. No workflow or actions.lock change recommended.

## Verification

The baseline median recomputes to 604.895 ms. Stage 1 changed only audit files from its stated base. This review used static tracing and arithmetic. nix develop --command make check, nix build and cargo test --locked could not start because Nix and Cargo are absent.
