# Stage 1 audit

Full-file static scan of tracked Rust including generated bindings, tests, build script and demo, embedded Lean, audit definitions, browser assets, demo fixtures, hook, Makefile and Nix source. Stage 1 findings require independent verification before edits.

No wholly vacuous test, redundant wrapper or dead legacy path confirmed. ensure_asset supplies a default limit. Generated Lean adapters expose distinct return types. Browser restart pacing and debounce timers are outside the test sleep count.

## F01  Hostless URLs pass validation

src/main.rs:428-445,593-598 (bug)

Splitting only on slash treats a query or fragment as the host. Running target/debug/cli2web bundle build-bundle --url 'https://?q' --bin /missing-demo reaches binary loading and exits 254. The same command with https:// exits 252. Both --repo and --url use this check.

Require a nonempty parsed host and test query-only and fragment-only inputs.

## F02  Startup line count cannot detect a second line

tests/server.rs:340-344,371-374 (ineffective assertion)

read_line captures at most one line. Successful JSON parsing already requires content. The temporary reader drops any remaining stdout before the assertion. The debug and JSON checks still have value.

Keep the reader through child shutdown, drain it and count all lines.

## F03  The 503 test pauses for 80 ms

tests/server.rs:246-258 (fixed sleep)

The test thread sleeps after opening 64 incomplete requests. It observes no worker state. The server reserves slots on accept at src/server.rs:531-556. This delay is outside any victim process.

Verify ordered admission under load or synchronize on slot occupancy with a deadline. Keep the 503 assertion.

## F04  The punctuation check passes on an empty inventory

tests/bundle.rs:907-960 (coverage gap)

A failed git ls-files produces an empty vector and zero violations. In a normal checkout this test can fail.

Distinguish an intentional archive skip from a Git failure in a checkout.

## F05  Equal totals do not establish equal bundle contents

tests/bundle.rs:610-621 (coverage gap)

The rebuild test compares aggregate raw and gzip sizes. Two missing JSON keys also compare equal. The stale path and CNAME checks are independent.

Require numeric report fields and compare managed relative paths and bytes, excluding CNAME.

## F06  Two fixtures encode the same ELF header

src/builder.rs:561-573, tests/bundle.rs:27-39 (duplicate logic)

Both build the same 120-byte AArch64 executable with one load segment and hard-coded offsets.

Check whether a shared test-only fixture can retain the unit and integration coverage without exposing a public helper.

## F07  Two tar builds repeat the full argument list

tests/bundle.rs:546-595 (duplicate logic)

The rebuild and fresh commands differ only in output directory. Flag drift would invalidate the comparison.

Use one local closure taking the output directory and assert success for each invocation.

## F08  Three branches construct the same 431 response

src/server.rs:222-235,262-290 (duplicate logic)

Request line size, header size and header count limits repeat the response status and body. Only the latter two know the HEAD flag.

Preserve HEAD behavior and all three limits if sharing response construction.

## F09  Output mode comment repeats the command

tests/bundle.rs:738 (repeating comment)

The table mode comment restates the adjacent --output table arguments.

Verify that the command and output assertions are sufficient labels.
