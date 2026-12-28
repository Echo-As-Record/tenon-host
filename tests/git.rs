//! 本地 Git 仓库充当上游；不需要网络、令牌或开发者的 Git 配置。
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::Command,
};

struct Lab {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
}
impl Lab {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("upstream with spaces");
        fs::create_dir(&repo).unwrap();
        let lab = Self {
            root: tmp.path().join("instance"),
            repo,
            _tmp: tmp,
        };
        lab.cli(&["init"], true);
        lab.git(&["init", "--quiet", "-b", "dev"]);
        lab.write("demo", "1.0.0", "['worker','assets/']");
        let worker = lab.repo.join("worker");
        fs::write(&worker, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(worker, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir(lab.repo.join("assets")).unwrap();
        fs::write(lab.repo.join("assets/你好"), b"original\0").unwrap();
        fs::write(lab.repo.join(".gitattributes"), "worker export-ignore\n").unwrap();
        symlink("missing", lab.repo.join("ignored")).unwrap();
        lab.commit();
        lab
    }
    fn write(&self, id: &str, version: &str, files: &str) {
        let text = include_str!("fixtures/minimal/package.toml")
            .replace("[package]", &format!("[package]\nfiles={files}"))
            .replace("minimal", id)
            .replace("1.0.0", version);
        fs::write(self.repo.join("package.toml"), text).unwrap();
    }
    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(&self.repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
    fn commit(&self) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "-m", "fixture"]);
        self.git(&["rev-parse", "HEAD"])
    }
    fn url(&self) -> &str {
        self.repo.to_str().unwrap()
    }
    fn cli(&self, args: &[&str], success: bool) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_tenon"))
            .arg("--root")
            .arg(&self.root)
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), success, "{args:?}: {err}");
        assert!(!err.contains("DO_NOT_PRINT"));
        assert_eq!(fs::read_dir(self.root.join("run")).unwrap().count(), 0);
        String::from_utf8(if success { out.stdout } else { out.stderr }).unwrap()
    }
    fn inspect(&self, rev: &str) -> String {
        let output = self.cli(&["inspect", "--git", self.url(), "--ref", rev], true);
        output
            .lines()
            .last()
            .unwrap()
            .strip_prefix("fingerprint=")
            .unwrap()
            .to_owned()
    }
    fn program(&self) -> PathBuf {
        let mut dirs = fs::read_dir(self.root.join("packages/demo.demo")).unwrap();
        let dir = dirs.next().unwrap().unwrap().path();
        assert!(dirs.next().is_none());
        dir
    }
    fn uninstall(&self) {
        self.cli(&["uninstall", "demo.demo"], true);
    }
}

#[test]
fn head_branch_tag_and_commit_deliver_the_same_tracked_files() {
    let lab = Lab::new();
    let rev = lab.git(&["rev-parse", "HEAD"]);
    lab.git(&["tag", "-a", "v1", "-m", "annotated"]);
    let local = lab.cli(&["inspect", lab.url()], true);
    let fp = lab.inspect("dev");
    assert!(local.contains(&fp));
    fs::write(lab.repo.join("worker"), "not committed").unwrap();
    fs::write(lab.repo.join("assets/untracked"), "not committed").unwrap();
    for name in ["v1", "refs/heads/dev", "refs/tags/v1", &rev] {
        assert_eq!(lab.inspect(name), fp);
    }
    let default = lab.cli(&["inspect", "--git", lab.url()], true);
    assert!(default.contains(&rev) && default.contains(&fp));
    lab.git(&["tag", "dev"]);
    assert!(
        lab.cli(&["inspect", "--git", lab.url(), "--ref", "dev"], false)
            .contains("ambiguous")
    );
    assert!(
        lab.cli(&["install", "--git", lab.url()], false)
            .contains("--yes")
    );
    lab.cli(
        &[
            "install",
            "--git",
            lab.url(),
            "--ref",
            "refs/heads/dev",
            "--yes",
            "--expected-fingerprint",
            &fp,
        ],
        true,
    );
    let dest = lab.program();
    assert!(!dest.join(".git").exists() && !dest.join("assets/untracked").exists());
    assert_eq!(fs::read(dest.join("assets/你好")).unwrap(), b"original\0");
    assert_eq!(
        fs::metadata(dest.join("worker"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o500
    );
    assert_eq!(fs::read_dir(dest).unwrap().count(), 3);
    let source = lab.repo.canonicalize().unwrap();
    assert_eq!(source, lab.repo);
    let moved = source.with_file_name("offline");
    assert!(!moved.exists() && moved.parent() == Some(lab._tmp.path()));
    fs::rename(&source, &moved).unwrap();
    let status = lab.cli(&["status"], true);
    assert!(
        status.contains("refs/heads/dev")
            && status.contains(&rev)
            && status.contains("integrity=verified")
    );
    lab.uninstall();
}

#[test]
fn moved_ref_needs_fresh_approval_and_selected_links_are_rejected() {
    let lab = Lab::new();
    let original = lab.inspect("dev");
    fs::write(lab.repo.join("assets/你好"), "new bytes").unwrap();
    lab.commit();
    lab.cli(
        &[
            "install",
            "--git",
            lab.url(),
            "--ref",
            "dev",
            "--yes",
            "--expected-fingerprint",
            &original,
        ],
        false,
    );
    assert!(lab.cli(&["status"], true).is_empty());
    symlink("../worker", lab.repo.join("assets/link")).unwrap();
    lab.commit();
    lab.cli(&["inspect", "--git", lab.url()], false);
    assert!(!lab.root.join("data/demo.demo.worker").exists());
}

#[test]
fn unsafe_locations_and_refs_are_never_stored_or_echoed() {
    let lab = Lab::new();
    for bad in [
        "ext::DO_NOT_PRINT",
        "-DO_NOT_PRINT",
        "https://DO_NOT_PRINT@example.invalid/repo",
        "https://example.invalid/repo?DO_NOT_PRINT",
        "ssh://user:DO_NOT_PRINT@example.invalid/path",
        "http://example.invalid/DO_NOT_PRINT",
    ] {
        lab.cli(&["inspect", "--git", bad], false);
    }
    for bad in [
        "-option",
        "refs/pull/1/head",
        "dev:main",
        "HEAD~1",
        "HEAD@{1}",
        "a..b",
        "a\nb",
    ] {
        lab.cli(&["inspect", "--git", lab.url(), "--ref", bad], false);
    }
    assert!(lab.cli(&["status"], true).is_empty());
}

fn upgrade(fp: &str) -> [&str; 5] {
    [
        "upgrade",
        "demo.demo",
        "--yes",
        "--expected-fingerprint",
        fp,
    ]
}

#[test]
fn tracked_update_checks_delivery_not_version_or_commit_order() {
    let lab = Lab::new();
    let original = lab.inspect("dev");
    lab.cli(
        &[
            "install",
            "--git",
            lab.url(),
            "--ref",
            "dev",
            "--yes",
            "--expected-fingerprint",
            &original,
        ],
        true,
    );
    let state = lab.root.join("state/deployment.json");
    let initial = fs::read(&state).unwrap();
    let old = lab.program();
    fs::write(lab.repo.join("README.md"), "docs").unwrap();
    let doc = lab.commit();
    let out = lab.cli(&["outdated"], true);
    assert!(out.contains("demo.demo unchanged") && out.contains(&doc));
    assert!(lab.cli(&upgrade(&original), true).contains("unchanged"));
    assert_eq!(lab.program(), old);
    assert_eq!(fs::read(&state).unwrap(), initial);
    fs::write(lab.repo.join("assets/你好"), "new").unwrap();
    let commit = lab.commit();
    let updated = lab.inspect("dev");
    let out = lab.cli(&["outdated", "demo.demo"], true);
    assert!(out.contains("demo.demo changed") && out.contains(&updated));
    assert!(
        lab.cli(&upgrade(&original), false)
            .contains("fingerprint mismatch")
    );
    assert!(
        lab.cli(
            &["upgrade", "demo.demo", "--expected-fingerprint", &updated],
            false
        )
        .contains("--yes")
    );
    assert_eq!(fs::read(&state).unwrap(), initial);
    lab.cli(&upgrade(&updated), true);
    assert_eq!(fs::read(lab.program().join("assets/你好")).unwrap(), b"new");
    assert!(!old.exists());
    assert!(lab.cli(&["status"], true).contains(&commit));
    let before = fs::read(&state).unwrap();
    lab.write("other", "1.0.0", "['worker']");
    lab.commit();
    let other = lab.inspect("dev");
    lab.cli(&["outdated"], false);
    assert!(
        lab.cli(&upgrade(&other), false)
            .contains("source package ID changed")
    );
    assert_eq!(fs::read(&state).unwrap(), before);
    assert!(!lab.root.join("packages/demo.other").exists());
    lab.uninstall();
}

#[test]
fn local_source_is_rechecked_and_missing_sources_are_not_guessed() {
    let lab = Lab::new();
    let path = lab.url();
    let state = lab.root.join("state/deployment.json");
    let before = fs::read(&state).unwrap();
    lab.cli(&["outdated"], true);
    assert_eq!(fs::read(&state).unwrap(), before);
    lab.cli(&["install", path, "--yes"], true);
    assert!(lab.cli(&["outdated"], true).contains("unchanged"));
    lab.write("demo", "0.5.0", "['worker']");
    let new = lab.cli(&["inspect", path], true);
    let fp = new
        .lines()
        .last()
        .unwrap()
        .strip_prefix("fingerprint=")
        .unwrap();
    assert!(lab.cli(&["outdated"], true).contains("candidate=0.5.0"));
    lab.cli(&upgrade(fp), true);
    assert!(
        lab.cli(&["status"], true)
            .contains("0.5.0 integrity=verified")
    );
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    assert!(
        saved["active"]["demo.demo"]
            .as_object_mut()
            .unwrap()
            .remove("directory")
            .is_some()
    );
    fs::write(&state, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert!(lab.cli(&["outdated"], true).contains("untracked"));
    assert!(lab.cli(&upgrade(fp), false).contains("no recorded source"));
    assert!(
        lab.cli(&["status"], true)
            .contains(&format!("integrity=verified fingerprint={fp}"))
    );
    lab.uninstall();
}

#[test]
fn one_command_git_install_and_upgrade_bind_the_selected_delivery() {
    let lab = Lab::new();
    let installed = lab.cli(
        &["install", "--git", lab.url(), "--ref", "dev", "--yes"],
        true,
    );
    let first = lab.inspect("dev");
    assert!(installed.contains(&first));
    let before = lab.cli(&["status"], true);
    assert!(before.contains(&first) && before.contains("integrity=verified"));
    assert!(
        lab.cli(&["upgrade", "demo.demo", "--yes"], true)
            .contains("unchanged")
    );
    lab.write("demo", "0.5.0", "['worker']");
    let commit = lab.commit();
    assert!(
        lab.cli(&upgrade(&first), false)
            .contains("fingerprint mismatch")
    );
    assert!(lab.cli(&["upgrade", "demo.demo"], false).contains("--yes"));
    assert_eq!(before, lab.cli(&["status"], true));
    let next = lab.inspect("dev");
    let plan = lab.cli(&["upgrade", "demo.demo", "--yes"], true);
    assert!(plan.contains(&commit) && plan.contains(&next));
    let after = lab.cli(&["status"], true);
    assert!(after.contains("0.5.0 integrity=verified") && after.contains(&next));
    lab.uninstall();
}

#[test]
fn explicit_git_replacement_tracks_the_new_source_at_the_requested_commit() {
    let lab = Lab::new();
    let old = lab.git(&["rev-parse", "HEAD"]);
    let fp = lab.inspect(&old);
    lab.cli(&["install", lab.url(), "--yes"], true);
    lab.cli(
        &[
            "upgrade",
            "--git",
            lab.url(),
            "--ref",
            &old,
            "--yes",
            "--expected-fingerprint",
            &fp,
        ],
        true,
    );
    lab.write("demo", "1.1.0", "['worker']");
    lab.commit();
    assert!(lab.cli(&["outdated"], true).contains("unchanged"));
    let prior = lab.cli(&["status"], true);
    assert!(prior.contains(&old));
    let target = lab._tmp.path().join("moved-git");
    assert!(
        lab.repo.canonicalize().unwrap() == lab.repo
            && !target.exists()
            && target.parent() == lab.repo.parent()
    );
    fs::rename(&lab.repo, target).unwrap();
    lab.cli(&["outdated"], false);
    lab.cli(&upgrade(&fp), false);
    assert_eq!(prior, lab.cli(&["status"], true));
    lab.uninstall();
}
