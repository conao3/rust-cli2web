use cli2web::assets::{COI_ASSET, ResolvedAssets, XTERM_ASSET, XTERM_FIT_ASSET};
use cli2web::builder::{parse_file_mapping, resolve_or_build_binary, stage_demo_tree};
use cli2web::disk::{BuiltDiskFormat, DiskFormatArg, build_disk_image};
use cli2web::licenses::write_licenses;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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

fn populate_fake_assets(base: &Path) -> (PathBuf, PathBuf) {
    let unkernel_dir = base.join("unkernel");
    fs::create_dir_all(unkernel_dir.join("dist").join("_chunks")).unwrap();
    fs::write(unkernel_dir.join("dist").join("unkernel.wasm"), b"wasm").unwrap();
    fs::write(unkernel_dir.join("dist").join("web.mjs"), b"export {};\n").unwrap();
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
fn stage_tar_and_write_licenses_offline() {
    let dir = tempfile::tempdir().unwrap();
    let bin_path = dir.path().join("mytool");
    write_fake_aarch64_elf(&bin_path);
    let sample = dir.path().join("a.txt");
    fs::write(&sample, "hello sample").unwrap();

    let resolved = resolve_or_build_binary(Some(&bin_path), None, None).unwrap();
    let mapping = parse_file_mapping(&format!("{}:sub/b.txt", sample.display())).unwrap();

    let staging = dir.path().join("staging");
    let staged = stage_demo_tree(&staging, &resolved, &[], &[mapping]).unwrap();
    assert_eq!(staged, vec!["sub/b.txt"]);

    let out_dir = dir.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let disk = build_disk_image(&staging, &out_dir, DiskFormatArg::Tar).unwrap();
    assert_eq!(disk.format, BuiltDiskFormat::Tar);
    assert_eq!(disk.filename, "demo.tar");

    let tar_file = fs::File::open(&disk.path).unwrap();
    let mut archive = tar::Archive::new(tar_file);
    let entries: BTreeSet<String> = archive
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(entries.contains("bin/mytool"), "{entries:?}");
    assert!(entries.contains("work/sub/b.txt"), "{entries:?}");

    let (cache_dir, unkernel_dir) = populate_fake_assets(dir.path());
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
        coi_dir: None,
    };
    write_licenses(&assets, &out_dir).unwrap();
    assert!(out_dir.join("licenses").join("GPL-2.0.txt").exists());
    assert!(out_dir.join("licenses").join("UNKERNEL-MIT.txt").exists());
    let third_party = fs::read_to_string(out_dir.join("THIRD-PARTY.md")).unwrap();
    assert!(third_party.contains("Upstream notice"), "{third_party}");
    assert!(!third_party.contains("<!-- comment -->"), "{third_party}");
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
