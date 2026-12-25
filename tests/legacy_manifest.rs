//! 仅模拟已经存在的格式 1 安装；对外候选入口始终按新清单校验。
mod common;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const MANIFEST: &str = include_str!("fixtures/minimal/package.toml");
const OLD: &str = "[modules.extensions.demo.panel]\ntext='DO_NOT_ECHO'\n";
const ID: &str = "demo.minimal";
const TOKEN: &str = "00000000000000000000000000000001";

fn cli(root: &Path, args: &[&str], expect: bool) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tenon"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        expect,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for channel in [&out.stdout, &out.stderr] {
        assert!(!String::from_utf8_lossy(channel).contains("DO_NOT_ECHO"));
    }
    String::from_utf8(if expect { out.stdout } else { out.stderr }).unwrap()
}

fn saved(root: &Path) -> PathBuf {
    root.join("state/deployment.json")
}

fn legacy(root: &Path, suffix: &str) -> PathBuf {
    cli(root, &["status"], true);
    let dir = root
        .join("packages")
        .join(ID)
        .join(format!("1.0.0-{TOKEN}"));
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir(root.join("data/demo.minimal.worker")).unwrap();
    common::worker(&dir, "raise AssertionError('must stay disabled')");
    let manifest = dir.join("package.toml");
    fs::write(&manifest, format!("{MANIFEST}{suffix}")).unwrap();
    fs::write(
        saved(root),
        serde_json::to_vec(&json!({
            "format":1,"active":{"demo.minimal":{"version":"1.0.0","token":TOKEN,
            "modules":{"demo.minimal.worker":{"provide":[],"consume":[],"enabled":false}}}},
            "pending":null,"garbage":[]
        }))
        .unwrap(),
    )
    .unwrap();
    manifest
}

#[test]
fn strict_candidates_and_installed_exit_are_different_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let src = tempfile::tempdir().unwrap();
    let path = src.path().to_str().unwrap();
    common::worker(src.path(), "raise AssertionError('must stay disabled')");
    let candidate = src.path().join("package.toml");
    fs::write(
        &candidate,
        format!("{}{OLD}", MANIFEST.replace("1.0.0", "2.0.0")),
    )
    .unwrap();
    for args in [&["inspect", path][..], &["install", path, "--approve"]] {
        assert!(cli(root, args, false).contains("modules.extensions"));
    }
    assert!(cli(root, &["status"], true).is_empty());
    let old = legacy(root, OLD);
    let before = fs::read(saved(root)).unwrap();
    let original = fs::read(&old).unwrap();
    assert!(cli(root, &["status"], true).contains("demo.minimal legacy_extensions=true"));
    assert!(
        cli(
            root,
            &["inspect", old.parent().unwrap().to_str().unwrap()],
            false
        )
        .contains("modules.extensions")
    );
    let upgrade = ["upgrade", path, "--approve", "--compatible"];
    assert!(cli(root, &upgrade, false).contains("modules.extensions"));
    assert_eq!(fs::read(&old).unwrap(), original);
    assert_eq!(fs::read(saved(root)).unwrap(), before);
    fs::write(candidate, MANIFEST.replace("1.0.0", "2.0.0")).unwrap();
    cli(root, &upgrade, true);
    let status = cli(root, &["status"], true);
    assert!(status.contains("demo.minimal 2.0.0") && !status.contains("legacy_extensions"));
    cli(root, &["uninstall", ID], true);
}

#[test]
fn old_program_can_be_withdrawn_without_rewriting_or_erasing_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let old = legacy(root, OLD);
    fs::set_permissions(&old, fs::Permissions::from_mode(0o400)).unwrap();
    let data = root.join("data/demo.minimal.worker/retain");
    fs::write(&data, "synthetic").unwrap();
    cli(root, &["uninstall", ID], true);
    assert!(cli(root, &["status"], true).is_empty());
    assert_eq!(fs::read_to_string(data).unwrap(), "synthetic");
}

#[test]
fn legacy_reader_does_not_relax_other_manifest_checks() {
    for suffix in [
        "extensions='invalid'",
        "extensions.other=1",
        "[modules.extensions.Bad]",
        "role='app'\n[modules.extensions.demo]",
        "unknown=true\n[modules.extensions.demo]",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        legacy(root, suffix);
        let before = fs::read(saved(root)).unwrap();
        assert!(cli(root, &["status"], false).contains("invalid installed manifest"));
        assert_eq!(fs::read(saved(root)).unwrap(), before);
    }
}
