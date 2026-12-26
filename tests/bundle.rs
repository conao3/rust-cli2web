use cli2web::assets::{
    COI_ASSET, NpmAssetSpec, ResolvedAssets, XTERM_ASSET, XTERM_FIT_ASSET, ensure_asset,
    ensure_asset_with_limit,
};
use cli2web::builder::{parse_file_mapping, resolve_or_build_binary, stage_demo_tree};
use cli2web::disk::{BuiltDiskFormat, DiskFormatArg, build_disk_image};
use cli2web::licenses::write_licenses;
use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn write_fake_aarch64_elf(path: &Path) {
    let mut elf = vec![0u8; 120];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2; // 64-bit
    elf[5] = 1; // little endian
    elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf[18..20].copy_from_slice(&183u16.to_le_bytes()); // EM_AARCH64
    elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    elf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
    elf[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    fs::write(path, &elf).unwrap();
}

fn build_fake_npm_tgz(files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut tar_builder = tar::Builder::new(&mut gz);
        tar_builder.mode(tar::HeaderMode::Deterministic);
        for (rel, body) in files {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(body.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_mtime(0);
            hdr.set_uid(0);
            hdr.set_gid(0);
            hdr.set_cksum();
            tar_builder
                .append_data(&mut hdr, rel, &mut &body[..])
                .unwrap();
        }
        tar_builder.finish().unwrap();
    }
    let bytes = gz.finish().unwrap();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let sha = hex::encode(hasher.finalize());
    (bytes, sha)
}

fn spawn_local_tgz_server(payload: Vec<u8>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    let payload = Arc::new(payload);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let payload = Arc::clone(&payload);
            let hits_conn = Arc::clone(&hits_bg);
            thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req_buf = [0u8; 2048];
                let mut read_total = 0usize;
                while read_total < req_buf.len() {
                    match s.read(&mut req_buf[read_total..]) {
                        Ok(0) => break,
                        Ok(n) => {
                            read_total += n;
                            if req_buf[..read_total].windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if read_total == 0 {
                    return;
                }
                hits_conn.fetch_add(1, Ordering::SeqCst);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.write_all(&payload);
            });
        }
    });
    (format!("http://{addr}/pkg.tgz"), hits)
}

fn populate_fake_assets(base: &Path) -> (PathBuf, PathBuf) {
    let unkernel_dir = base.join("unkernel");
    fs::create_dir_all(unkernel_dir.join("dist").join("_chunks")).unwrap();
    fs::write(unkernel_dir.join("dist").join("unkernel.wasm"), b"wasm").unwrap();
    fs::write(
        unkernel_dir.join("dist").join("web.mjs"),
        b"import './_chunks/core.mjs';\nexport {};\n",
    )
    .unwrap();
    fs::write(
        unkernel_dir.join("dist").join("_chunks").join("core.mjs"),
        b"export {};\n",
    )
    .unwrap();
    fs::write(
        unkernel_dir
            .join("dist")
            .join("_chunks")
            .join("rolldown-runtime.mjs"),
        b"export {};\n",
    )
    .unwrap();
    fs::write(
        unkernel_dir.join("package.json"),
        r#"{"name":"unkernel","version":"0.3.0-local-test"}"#,
    )
    .unwrap();
    fs::write(unkernel_dir.join("LICENSE"), "GPL-2.0 text\n").unwrap();
    fs::write(unkernel_dir.join("LICENSE-MIT"), "MIT text\n").unwrap();
    fs::write(
        unkernel_dir.join("THIRD-PARTY.md"),
        "<!-- comment -->\nUpstream notice\n",
    )
    .unwrap();

    let cache_dir = base.join("cache");

    let xterm_root = cache_dir.join(format!("{}-{}", XTERM_ASSET.id, XTERM_ASSET.version));
    fs::create_dir_all(xterm_root.join("package").join("lib")).unwrap();
    fs::create_dir_all(xterm_root.join("package").join("css")).unwrap();
    fs::write(xterm_root.join(".cli2web-verified"), XTERM_ASSET.sha256).unwrap();
    fs::write(
        xterm_root.join("package").join("lib").join("xterm.mjs"),
        b"export class Terminal {}\n",
    )
    .unwrap();
    fs::write(
        xterm_root.join("package").join("css").join("xterm.css"),
        b"/* css */\n",
    )
    .unwrap();
    fs::write(xterm_root.join("package").join("LICENSE"), "xterm MIT\n").unwrap();

    let fit_root = cache_dir.join(format!(
        "{}-{}",
        XTERM_FIT_ASSET.id, XTERM_FIT_ASSET.version
    ));
    fs::create_dir_all(fit_root.join("package").join("lib")).unwrap();
    fs::write(fit_root.join(".cli2web-verified"), XTERM_FIT_ASSET.sha256).unwrap();
    fs::write(
        fit_root.join("package").join("lib").join("addon-fit.mjs"),
        b"export class FitAddon {}\n",
    )
    .unwrap();
    fs::write(fit_root.join("package").join("LICENSE"), "fit MIT\n").unwrap();

    let coi_root = cache_dir.join(format!("{}-{}", COI_ASSET.id, COI_ASSET.version));
    fs::create_dir_all(coi_root.join("package")).unwrap();
    fs::write(coi_root.join(".cli2web-verified"), COI_ASSET.sha256).unwrap();
    fs::write(
        coi_root.join("package").join("coi-serviceworker.min.js"),
        b"// coi\n",
    )
    .unwrap();
    fs::write(coi_root.join("package").join("LICENSE"), "coi MIT\n").unwrap();

    (cache_dir, unkernel_dir)
}

#[test]
fn stage_tar_deterministic_headers_and_write_licenses_offline() {
    let dir = tempfile::tempdir().unwrap();
    let bin_path = dir.path().join("mytool");
    write_fake_aarch64_elf(&bin_path);
    let sample_ro = dir.path().join("a.txt");
    fs::write(&sample_ro, "hello sample").unwrap();
    fs::set_permissions(&sample_ro, fs::Permissions::from_mode(0o400)).unwrap();
    let sample_exec = dir.path().join("run.sh");
    fs::write(&sample_exec, "#!/bin/sh\necho ok\n").unwrap();
    fs::set_permissions(&sample_exec, fs::Permissions::from_mode(0o700)).unwrap();

    let resolved = resolve_or_build_binary(Some(&bin_path), None, None).unwrap();
    let m1 = parse_file_mapping(&format!("{}:sub/b.txt", sample_ro.display())).unwrap();
    let m2 = parse_file_mapping(&format!("{}:sub/run.sh", sample_exec.display())).unwrap();

    let staging = dir.path().join("staging");
    let staged = stage_demo_tree(&staging, &resolved, &[], &[m1, m2]).unwrap();
    assert_eq!(staged, vec!["sub/b.txt", "sub/run.sh"]);

    let out_dir = dir.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let disk = build_disk_image(&staging, &out_dir, DiskFormatArg::Tar).unwrap();
    assert_eq!(disk.format, BuiltDiskFormat::Tar);
    assert_eq!(disk.filename, "demo.tar");

    let tar_file = fs::File::open(&disk.path).unwrap();
    let mut archive = tar::Archive::new(tar_file);
    let mut entries = BTreeSet::new();
    let mut saw_dir = false;
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        let path_str = entry.path().unwrap().to_string_lossy().into_owned();
        let hdr = entry.header();
        assert_eq!(hdr.uid().unwrap(), 0, "non-zero uid on {path_str}");
        assert_eq!(hdr.gid().unwrap(), 0, "non-zero gid on {path_str}");
        assert_eq!(hdr.mtime().unwrap(), 0, "non-zero mtime on {path_str}");
        assert_eq!(
            hdr.username().unwrap().unwrap_or(""),
            "",
            "leaked username on {path_str}"
        );
        assert_eq!(
            hdr.groupname().unwrap().unwrap_or(""),
            "",
            "leaked groupname on {path_str}"
        );
        let mode = hdr.mode().unwrap() & 0o777;
        if hdr.entry_type().is_dir() {
            saw_dir = true;
            assert_eq!(mode, 0o755, "unexpected dir mode on {path_str}");
        } else if path_str == "work/sub/b.txt" {
            assert_eq!(mode, 0o644, "read-only sample was not normalized to 0644");
        } else if path_str == "work/sub/run.sh" || path_str == "bin/mytool" {
            assert_eq!(mode, 0o755, "executable entry was not normalized to 0755");
        }
        entries.insert(path_str);
    }
    assert!(saw_dir, "expected directory headers in demo.tar");
    assert!(entries.contains("bin/mytool"), "{entries:?}");
    assert!(entries.contains("work/sub/b.txt"), "{entries:?}");
    assert!(entries.contains("work/sub/run.sh"), "{entries:?}");

    let (cache_dir, unkernel_dir) = populate_fake_assets(dir.path());
    // Remove COI LICENSE file to verify fallback rendering in Section 4.
    let coi_pkg = cache_dir
        .join(format!("{}-{}", COI_ASSET.id, COI_ASSET.version))
        .join("package");
    fs::remove_file(coi_pkg.join("LICENSE")).unwrap();

    let assets = ResolvedAssets {
        unkernel_dir,
        xterm_dir: cache_dir
            .join(format!("{}-{}", XTERM_ASSET.id, XTERM_ASSET.version))
            .join("package"),
        xterm_fit_dir: cache_dir
            .join(format!(
                "{}-{}",
                XTERM_FIT_ASSET.id, XTERM_FIT_ASSET.version
            ))
            .join("package"),
        coi_dir: Some(coi_pkg),
    };
    write_licenses(&assets, &out_dir).unwrap();
    assert!(out_dir.join("licenses").join("GPL-2.0.txt").exists());
    assert!(out_dir.join("licenses").join("UNKERNEL-MIT.txt").exists());
    let third_party = fs::read_to_string(out_dir.join("THIRD-PARTY.md")).unwrap();
    assert!(third_party.contains("GPL-2.0-only"), "{third_party}");
    assert!(
        third_party.contains("unkernel@0.3.0-local-test"),
        "{third_party}"
    );
    assert!(
        third_party.contains("local `--unkernel-dir` override"),
        "{third_party}"
    );
    assert!(
        third_party.contains("## 4. coi-serviceworker"),
        "{third_party}"
    );
    assert!(third_party.contains("Upstream notice"), "{third_party}");
    assert!(!third_party.contains("<!-- comment -->"), "{third_party}");
}

#[test]
fn ensure_asset_handles_fetch_sha_mismatch_corruption_size_limit_and_concurrency() {
    let (tgz_bytes, sha) = build_fake_npm_tgz(&[
        (
            "package/coi-serviceworker.min.js",
            b"// local coi fixture\n",
        ),
        ("package/LICENSE", b"MIT\n"),
    ]);
    let (url, hits) = spawn_local_tgz_server(tgz_bytes.clone());
    let url_static = leak_str(url);
    let sha_static = leak_str(sha);

    let spec = NpmAssetSpec {
        id: "coi-serviceworker",
        package_name: "coi-serviceworker",
        version: "0.0.0-test",
        tarball_url: url_static,
        sha256: sha_static,
    };

    // 1. Normal fetch and subsequent cache hit without re-downloading.
    let dir = tempfile::tempdir().unwrap();
    let cache_a = dir.path().join("cache-a");
    let pkg_dir = ensure_asset(&cache_a, spec).unwrap();
    assert!(pkg_dir.join("coi-serviceworker.min.js").is_file());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let pkg_dir_2 = ensure_asset(&cache_a, spec).unwrap();
    assert_eq!(pkg_dir, pkg_dir_2);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 2. Corrupted cache recovery when a required file disappears behind a valid marker.
    fs::remove_file(pkg_dir.join("coi-serviceworker.min.js")).unwrap();
    let recovered = ensure_asset(&cache_a, spec).unwrap();
    assert!(recovered.join("coi-serviceworker.min.js").is_file());
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // 3. SHA-256 mismatch rejection.
    let bad_sha_spec = NpmAssetSpec {
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        ..spec
    };
    let cache_bad = dir.path().join("cache-bad");
    let err = ensure_asset(&cache_bad, bad_sha_spec)
        .unwrap_err()
        .to_string();
    assert!(err.contains("SHA-256 mismatch"), "{err}");
    assert!(!cache_bad.join("coi-serviceworker-0.0.0-test").exists());

    // 4. Download size limit rejection.
    let cache_limit = dir.path().join("cache-limit");
    let limit_err = ensure_asset_with_limit(&cache_limit, spec, 16)
        .unwrap_err()
        .to_string();
    assert!(
        limit_err.contains("exceeds maximum download size"),
        "{limit_err}"
    );

    // 5. Concurrent multi-thread ensure_asset serialization.
    let cache_conc = Arc::new(dir.path().join("cache-concurrent"));
    let before_hits = hits.load(Ordering::SeqCst);
    let mut handles = Vec::new();
    for _ in 0..6 {
        let c = Arc::clone(&cache_conc);
        handles.push(thread::spawn(move || ensure_asset(&c, spec).unwrap()));
    }
    for h in handles {
        let p = h.join().unwrap();
        assert!(p.join("coi-serviceworker.min.js").is_file());
    }
    assert_eq!(hits.load(Ordering::SeqCst) - before_hits, 1);
}

#[test]
fn staging_rejects_duplicate_guest_paths() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("tool");
    write_fake_aarch64_elf(&bin);
    let resolved = resolve_or_build_binary(Some(&bin), None, None).unwrap();
    let err = stage_demo_tree(&dir.path().join("bins"), &resolved, &[bin], &[]).unwrap_err();
    assert!(err.to_string().contains("use the guest name"));

    let file = dir.path().join("note.txt");
    fs::write(&file, "fixture").unwrap();
    let mapping = parse_file_mapping(&format!("{}:notes.txt", file.display())).unwrap();
    let err = stage_demo_tree(
        &dir.path().join("samples"),
        &resolved,
        &[],
        &[mapping.clone(), mapping],
    )
    .unwrap_err();
    assert!(err.to_string().contains("same guest destination"));
}

#[test]
fn cli_build_bundle_offline_tar_produces_valid_config_and_tar() {
    let dir = tempfile::tempdir().unwrap();
    let bin_path = dir.path().join("demo-tool");
    write_fake_aarch64_elf(&bin_path);
    let sample = dir.path().join("a.txt");
    fs::write(&sample, "sample content").unwrap();
    let (cache_dir, unkernel_dir) = populate_fake_assets(dir.path());
    let out_dir = dir.path().join("dist");

    let output = Command::new(env!("CARGO_BIN_EXE_cli2web"))
        .args([
            "bundle",
            "build-bundle",
            "--bin",
            bin_path.to_str().unwrap(),
            "--files",
            &format!("{}:sub/b.txt", sample.display()),
            "--disk-format",
            "tar",
            "--memory",
            "1024",
            "--no-coi",
            "--title",
            r#"say "hi" [demo]"#,
            "--repo",
            "https://example.com/repo",
            "--arg=--help",
            "--arg",
            "hello world",
            "--env",
            "APP_MODE=example",
            "--env",
            "GREETING=hello=world",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--unkernel-dir",
            unkernel_dir.to_str().unwrap(),
            "--out",
            out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cli2web failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr_str = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr_str.contains("--unkernel-dir package version `0.3.0-local-test` differs"),
        "{stderr_str}"
    );

    let cfg_raw = fs::read_to_string(out_dir.join("config.json")).unwrap();
    let cfg: serde_json::Value = serde_json::from_str(&cfg_raw).unwrap();
    assert_eq!(cfg["memoryMib"], 1024);
    assert_eq!(cfg["workerMode"], "worker-no-coi");
    assert_eq!(cfg["afterExit"], "shell");
    assert_eq!(cfg["cpus"], 1);
    assert_eq!(cfg["command"], "/demo/bin/demo-tool --help 'hello world'");
    assert_eq!(cfg["env"]["APP_MODE"], "example");
    assert_eq!(cfg["env"]["GREETING"], "hello=world");
    assert_eq!(cfg["repoUrl"], "https://example.com/repo");
    assert_eq!(cfg["disk"]["format"], "tar");
    assert_eq!(cfg["disk"]["url"], "./demo.tar");

    let tar_file = fs::File::open(out_dir.join("demo.tar")).unwrap();
    let mut archive = tar::Archive::new(tar_file);
    let entries: BTreeSet<String> = archive
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(entries.contains("bin/demo-tool"), "{entries:?}");
    assert!(entries.contains("work/sub/b.txt"), "{entries:?}");

    let snippet = fs::read_to_string(out_dir.join("README-SNIPPET.md")).unwrap();
    assert!(
        snippet.contains(r#"alt="Try say &quot;hi&quot; [demo] live in your browser""#),
        "{snippet}"
    );
    assert!(
        snippet.contains(r#"[![Try say "hi" \[demo\] live in your browser]"#),
        "{snippet}"
    );
    assert!(!snippet.contains("demo.ext4"), "{snippet}");
    assert!(!snippet.contains("coi-serviceworker"), "{snippet}");
    assert!(out_dir.join("THIRD-PARTY.md").exists());
    assert!(out_dir.join("preview.svg").exists());
}

#[test]
fn ext4_to_tar_rebuild_cleans_stale_managed_files_and_matches_fresh_bundle_bytes() {
    let has_mkfs = Command::new("mkfs.ext4")
        .arg("-V")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !has_mkfs {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let bin_path = dir.path().join("demo-tool");
    write_fake_aarch64_elf(&bin_path);
    let sample = dir.path().join("sample.txt");
    fs::write(&sample, "ext4 payload").unwrap();
    let (cache_dir, unkernel_dir) = populate_fake_assets(dir.path());

    let shared_out = dir.path().join("a").join("dist");
    fs::create_dir_all(&shared_out).unwrap();
    fs::write(shared_out.join("CNAME"), "demo.example.com\n").unwrap();

    // First build: ext4 with COI enabled.
    let ext4_out = Command::new(env!("CARGO_BIN_EXE_cli2web"))
        .args([
            "bundle",
            "build-bundle",
            "--bin",
            bin_path.to_str().unwrap(),
            "--files",
            sample.to_str().unwrap(),
            "--disk-format",
            "ext4",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--unkernel-dir",
            unkernel_dir.to_str().unwrap(),
            "--out",
            shared_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        ext4_out.status.success(),
        "ext4 build failed: {}",
        String::from_utf8_lossy(&ext4_out.stderr)
    );
    let ext4_report: serde_json::Value = serde_json::from_slice(&ext4_out.stdout).unwrap();
    assert_eq!(ext4_report["GuestDiskFormat"], "ext4");
    assert!(shared_out.join("demo.ext4").is_file());
    assert!(shared_out.join("coi-serviceworker.min.js").is_file());

    // Plant stale vendor chunk and stale license file inside managed subdirectories.
    fs::write(
        shared_out
            .join("vendor")
            .join("unkernel")
            .join("_chunks")
            .join("obsolete.mjs"),
        "export {};\n",
    )
    .unwrap();
    fs::write(shared_out.join("licenses").join("OBSOLETE.txt"), "old\n").unwrap();

    // Rebuild into shared_out as tar --no-coi.
    let rebuild_out = Command::new(env!("CARGO_BIN_EXE_cli2web"))
        .args([
            "bundle",
            "build-bundle",
            "--bin",
            bin_path.to_str().unwrap(),
            "--files",
            sample.to_str().unwrap(),
            "--disk-format",
            "tar",
            "--no-coi",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--unkernel-dir",
            unkernel_dir.to_str().unwrap(),
            "--out",
            shared_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        rebuild_out.status.success(),
        "tar rebuild failed: {}",
        String::from_utf8_lossy(&rebuild_out.stderr)
    );
    let rebuild_report: serde_json::Value = serde_json::from_slice(&rebuild_out.stdout).unwrap();

    // Build a clean baseline into fresh_out with identical flags.
    let fresh_dir = dir.path().join("b").join("dist");
    let fresh_out = Command::new(env!("CARGO_BIN_EXE_cli2web"))
        .args([
            "bundle",
            "build-bundle",
            "--bin",
            bin_path.to_str().unwrap(),
            "--files",
            sample.to_str().unwrap(),
            "--disk-format",
            "tar",
            "--no-coi",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--unkernel-dir",
            unkernel_dir.to_str().unwrap(),
            "--out",
            fresh_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(fresh_out.status.success());
    let fresh_report: serde_json::Value = serde_json::from_slice(&fresh_out.stdout).unwrap();

    assert!(!shared_out.join("demo.ext4").exists());
    assert!(shared_out.join("demo.tar").is_file());
    assert!(!shared_out.join("coi-serviceworker.min.js").exists());
    assert!(
        !shared_out
            .join("vendor")
            .join("unkernel")
            .join("_chunks")
            .join("obsolete.mjs")
            .exists()
    );
    assert!(!shared_out.join("licenses").join("OBSOLETE.txt").exists());
    assert_eq!(
        fs::read_to_string(shared_out.join("CNAME")).unwrap(),
        "demo.example.com\n"
    );
    for key in ["BundleRawBytes", "BundleGzipBytes"] {
        let rebuilt = rebuild_report[key].as_u64();
        assert!(rebuilt.is_some(), "{key} is not a u64: {rebuild_report}");
        assert_eq!(rebuilt, fresh_report[key].as_u64(), "{key}");
    }
}

#[test]
fn cli_supports_file_uri_stdin_output_formats_and_exit_codes() {
    let exe = env!("CARGO_BIN_EXE_cli2web");

    // Usage error -> exit code 252.
    let bad_usage = Command::new(exe)
        .args(["bundle", "build-bundle", "--no-such-option"])
        .output()
        .unwrap();
    assert_eq!(bad_usage.status.code(), Some(252));

    let dir = tempfile::tempdir().unwrap();
    let bin_path = dir.path().join("demo-tool");
    write_fake_aarch64_elf(&bin_path);
    let (cache_dir, unkernel_dir) = populate_fake_assets(dir.path());

    // Input validation errors -> exit code 252, and a short non-ELF --bin -> 254.
    let bad_url = Command::new(exe)
        .args([
            "bundle",
            "build-bundle",
            "--bin",
            bin_path.to_str().unwrap(),
            "--repo",
            "javascript:alert(1)",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--unkernel-dir",
            unkernel_dir.to_str().unwrap(),
            "--out",
            dir.path().join("bad-url").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_url.status.code(), Some(252));

    let short_bin = dir.path().join("tiny.sh");
    fs::write(&short_bin, "#!/bin/sh\n").unwrap();
    let bad_elf = Command::new(exe)
        .args([
            "bundle",
            "build-bundle",
            "--bin",
            short_bin.to_str().unwrap(),
            "--out",
            dir.path().join("bad-elf").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_elf.status.code(), Some(254));
    assert!(
        String::from_utf8_lossy(&bad_elf.stderr).contains("too small to be a 64-bit AArch64 ELF")
    );

    // file://<path>, file:///dev/stdin, and --output text.
    let title_file = dir.path().join("title.txt");
    fs::write(&title_file, "File Title\n").unwrap();
    let mut child = Command::new(exe)
        .current_dir(dir.path())
        .args([
            "--output",
            "text",
            "bundle",
            "build-bundle",
            "--bin",
            bin_path.to_str().unwrap(),
            "--disk-format",
            "tar",
            "--no-coi",
            "--title",
            &format!("file://{}", title_file.display()),
            "--description",
            "file:///dev/stdin",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--unkernel-dir",
            unkernel_dir.to_str().unwrap(),
            "--out",
            "./site-text",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Stdin Description\n")
        .unwrap();
    let text_out = child.wait_with_output().unwrap();
    assert_eq!(
        text_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text_stdout = String::from_utf8_lossy(&text_out.stdout);
    let cols: Vec<&str> = text_stdout.trim().split('\t').collect();
    assert_eq!(cols.len(), 6, "{text_stdout}");
    assert_eq!(cols[0], "./site-text");
    assert_eq!(cols[1], "demo-tool");
    assert_eq!(cols[2], "tar");

    let cfg: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join("site-text/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfg["title"], "File Title");
    assert_eq!(cfg["description"], "Stdin Description");
    let snippet = fs::read_to_string(dir.path().join("site-text/README-SNIPPET.md")).unwrap();
    assert!(snippet.contains("./site-text/preview.svg"), "{snippet}");

    // --output table.
    let table_out = Command::new(exe)
        .args([
            "--output",
            "table",
            "bundle",
            "build-bundle",
            "--bin",
            bin_path.to_str().unwrap(),
            "--disk-format",
            "tar",
            "--no-coi",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--unkernel-dir",
            unkernel_dir.to_str().unwrap(),
            "--out",
            dir.path().join("site-table").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(table_out.status.code(), Some(0));
    let table_stdout = String::from_utf8_lossy(&table_out.stdout);
    assert!(table_stdout.contains("OutputDir"), "{table_stdout}");
    assert!(table_stdout.contains("BundleRawBytes"), "{table_stdout}");
    assert!(table_stdout.contains("ThirdPartyPath"), "{table_stdout}");
}

#[test]
fn cli_rejects_conflicting_and_out_of_range_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("demo-tool");
    write_fake_aarch64_elf(&bin);
    let bin = bin.to_str().unwrap();

    let stdin = "file:///dev/stdin";
    let cases: [&[&str]; 15] = [
        &["--cargo-dir", "."],
        &["--worker", "main", "--coi"],
        &["--worker", "worker-no-coi", "--coi"],
        &["--memory", "0"],
        &["--memory", "63"],
        &["--memory", "4097"],
        &["--cpus", "0"],
        &["--cpus", "17"],
        &["--title", stdin, "--description", stdin],
        &["--env", "NO_VALUE"],
        &["--env", "A=1", "--env", "A=2"],
        &["--bin-name", "a/b"],
        &["--url", "ftp://example.com"],
        &["--url", "https://?q"],
        &["--repo", "https://#frag"],
    ];
    for extra in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_cli2web"))
            .current_dir(dir.path())
            .args(["bundle", "build-bundle", "--bin", bin])
            .args(extra)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(252),
            "{extra:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(!dir.path().join("dist").exists());
}

#[test]
fn cli_clean_replaces_an_existing_bundle_and_refuses_other_directories() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("demo-tool");
    write_fake_aarch64_elf(&bin);
    let (cache_dir, unkernel_dir) = populate_fake_assets(dir.path());
    let build = |out: &Path, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cli2web"))
            .current_dir(dir.path())
            .args(["bundle", "build-bundle", "--disk-format", "tar"])
            .args([Path::new("--bin"), &bin, Path::new("--out"), out])
            .args([Path::new("--cache-dir"), &cache_dir])
            .args([Path::new("--unkernel-dir"), &unkernel_dir])
            .args(extra)
            .output()
            .unwrap()
            .status
            .code()
    };

    let out = dir.path().join("dist");
    assert_eq!(build(&out, &["--clean"]), Some(0));
    fs::write(out.join("CNAME"), "demo.example.com\n").unwrap();
    assert_eq!(build(&out, &[]), Some(0));
    assert!(out.join("CNAME").is_file());
    assert_eq!(build(&out, &["--clean"]), Some(0));
    assert!(!out.join("CNAME").exists());
    assert!(out.join("index.html").is_file());

    let other = dir.path().join("documents");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("notes.txt"), "mine").unwrap();
    assert_eq!(build(&other, &["--clean"]), Some(254));
    assert_eq!(build(Path::new("."), &["--clean"]), Some(252));
    assert!(other.join("notes.txt").is_file());
    assert!(bin.is_file());
}

#[test]
fn staging_skips_symlinks_inside_a_directory_and_follows_a_symlink_input() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("tool");
    write_fake_aarch64_elf(&bin);
    let resolved = resolve_or_build_binary(Some(&bin), None, None).unwrap();
    let samples = dir.path().join("samples");
    fs::create_dir(&samples).unwrap();
    fs::write(samples.join("real.txt"), "real").unwrap();
    symlink(samples.join("real.txt"), samples.join("link.txt")).unwrap();

    let mappings = [
        parse_file_mapping(samples.to_str().unwrap()).unwrap(),
        parse_file_mapping(samples.join("link.txt").to_str().unwrap()).unwrap(),
    ];
    let staged = stage_demo_tree(&dir.path().join("staging"), &resolved, &[], &mappings).unwrap();
    assert_eq!(staged, ["link.txt", "samples/real.txt"]);
}

#[test]
fn ext4_image_bytes_do_not_depend_on_source_owner_time_or_mode() {
    if !Command::new("mkfs.ext4")
        .arg("-V")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let build = |name: &str, dir_mode: u32, mtime: u64| {
        let staging = dir.path().join(name);
        let nested = staging.join("work").join("nested");
        fs::create_dir_all(&nested).unwrap();
        let file = nested.join("a.txt");
        fs::write(&file, "payload").unwrap();
        fs::File::open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(mtime))
            .unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(dir_mode)).unwrap();
        // Only root can change the owner. Other users still cover times and modes.
        let _ = std::os::unix::fs::chown(&file, Some(mtime as u32 % 60000), Some(77));
        let out = dir.path().join(format!("{name}-out"));
        fs::create_dir(&out).unwrap();
        let disk = build_disk_image(&staging, &out, DiskFormatArg::Ext4).unwrap();
        (fs::read(&disk.path).unwrap(), disk.path)
    };

    let (first, path) = build("first", 0o755, 1_000_000_000);
    let (second, _) = build("second", 0o700, 1_700_000_001);
    assert!(first == second, "ext4 images differ");

    if let Ok(fsck) = Command::new("e2fsck").arg("-fn").arg(&path).output() {
        assert!(
            fsck.status.success(),
            "{}",
            String::from_utf8_lossy(&fsck.stdout)
        );
    }
}

#[test]
fn tracked_text_files_contain_no_forbidden_punctuation() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // `.git` is a file in a worktree and is absent from a source archive.
    if !manifest_dir.join(".git").exists() {
        eprintln!("skipped: no Git metadata in {}", manifest_dir.display());
        return;
    }
    let out = Command::new("git")
        .arg("ls-files")
        .current_dir(&manifest_dir)
        .output()
        .expect("git should run in a checkout");
    assert!(
        out.status.success(),
        "git ls-files failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tracked = String::from_utf8(out.stdout).unwrap();
    assert!(!tracked.is_empty(), "git ls-files listed no files");

    let forbidden = [
        ('\u{00B7}', "U+00B7 MIDDLE DOT"),
        ('\u{30FB}', "U+30FB KATAKANA MIDDLE DOT"),
        ('\u{2014}', "U+2014 EM DASH"),
    ];
    let binary_exts = ["png", "jpg", "jpeg", "gif", "webp", "ico", "wasm"];
    let mut violations = Vec::new();

    for rel in tracked.lines() {
        if rel == "src/policy.rs" || rel.starts_with(".leanfran/") || rel.starts_with("audit/") {
            continue;
        }
        let path = manifest_dir.join(rel);
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| binary_exts.contains(&ext))
        {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        for (lineno, line) in text.lines().enumerate() {
            for (ch, name) in forbidden {
                if line.contains(ch) {
                    violations.push(format!("{rel}:{}: forbidden {name}", lineno + 1));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "forbidden punctuation found:\n{}",
        violations.join("\n")
    );
}
