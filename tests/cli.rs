use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Command,
};

#[test]
fn version_matches_package() {
    let output = Command::new(env!("CARGO_BIN_EXE_tenon"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        format!("tenon {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn help_does_not_need_or_lock_a_deployment() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let ask = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_tenon"))
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        assert!(output.stderr.is_empty());
        String::from_utf8(output.stdout).unwrap()
    };
    let index = ask(&["help"]);
    assert_eq!(index, ask(&["-h"]));
    assert_eq!(index, ask(&["--help"]));
    assert_eq!(index, ask(&["--root", "missing", "help"]));
    for topic in [
        "help",
        "init",
        "status",
        "inspect",
        "install",
        "grant",
        "revoke",
        "set-requires",
        "enable",
        "disable",
        "run",
        "stop",
        "restart",
        "outdated",
        "upgrade",
        "recover",
        "uninstall",
    ] {
        assert!(
            index
                .lines()
                .any(|s| s.split_whitespace().next() == Some(topic))
        );
        let page = ask(&["help", topic]);
        assert_eq!(page, ask(&[topic, "--help"]));
        assert_eq!(page, ask(&[topic, "-h"]));
        assert!(page.starts_with("Usage:") && page.contains(topic));
    }
    assert!(run(root, &["help", "unknown"], false).contains("help topic"));
    assert!(root.read_dir().unwrap().next().is_none());
    run(root, &["init"], true);
    let lock = fs::File::open(root).unwrap();
    lock.try_lock().unwrap();
    assert!(ask(&["install", "--help"]).contains("--grant-all"));
    let upgrade = ask(&["help", "upgrade"]);
    for option in [
        "--expected-fingerprint",
        "--grant MODULE provide|consume SERVICE",
        "--grant-all",
    ] {
        assert!(upgrade.contains(option), "{upgrade}");
    }
    assert!(ask(&["help", "status"]).contains("status [--verbose]"));
    assert!(ask(&["help", "recover"]).contains("--inherit-proxy"));
}

#[test]
fn console_help_only_lists_available_commands_and_keeps_input_open() {
    use std::{io::Write, process::Stdio};
    let temp = tempfile::tempdir().unwrap();
    run(temp.path(), &["init"], true);
    let mut child = Command::new(env!("CARGO_BIN_EXE_tenon"))
        .arg("run")
        .current_dir(temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"help\nhelp enable\nhelp install\nhelp upgrade\nhelp recover\nstatus\nstop\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Usage: enable MODULE") && text.contains("stop"));
    assert!(text.contains("Usage: install DIR") && text.contains("Usage: upgrade PACKAGE"));
    assert!(text.contains("--cascade") && text.contains("restart") && text.contains("uninstall"));
    assert!(!text.contains("--inherit-proxy") && !text.contains("Usage: recover"));
    assert_eq!(text.lines().filter(|s| *s == "ok").count(), 5);
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("help topic")
    );
}

#[test]
fn invalid_arguments_report_usage_only_on_stderr() {
    for args in [
        &[][..],
        &["--unknown"],
        &["--version", "extra"],
        &["--root"],
        &["--root", "."],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_tenon"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "usage: tenon --version | tenon help [COMMAND] | tenon [--root DIR] COMMAND\n",
            "{args:?}"
        );
    }
}

fn run(cwd: &Path, args: &[&str], success: bool) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tenon"))
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.success(), success, "{args:?}: {error}");
    error
}

#[test]
fn init_is_explicit_and_root_overrides_only_the_current_directory() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    for cmd in ["status", "outdated", "run", "recover"] {
        assert!(run(cwd, &[cmd], false).contains("tenon init"));
        run(cwd, &["--root", "missing", cmd], false);
    }
    run(cwd, &["--root", "missing/leaf", "init"], false);
    run(cwd, &["init", "--unknown"], false);
    assert_eq!(fs::read_dir(cwd).unwrap().count(), 0);

    run(cwd, &["init"], true);
    let state = cwd.join("state/deployment.json");
    let before = fs::read(&state).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&before).unwrap(),
        serde_json::json!({"format":1,"active":{},"pending":null,"garbage":[]})
    );
    let config = cwd.join("tenon.toml");
    assert_eq!(
        config.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::write(&config, "# keep\n").unwrap();
    run(cwd, &["status"], true);
    run(cwd, &["init"], false);
    assert_eq!(fs::read(&state).unwrap(), before);
    assert_eq!(fs::read_to_string(config).unwrap(), "# keep\n");

    run(cwd, &["--root", "child", "init"], true);
    let child = cwd.join("child");
    run(&child, &["status"], true);
    fs::remove_file(child.join("state/deployment.json")).unwrap();
    run(cwd, &["--root", "child", "status"], false);
    run(cwd, &["status"], true);
    run(&child, &["--root", "..", "status"], true);
    run(&child, &["outdated"], false);
    assert!(run(&child, &["inspect", "."], false).contains("missing installation state"));
    assert_eq!(fs::read_dir(child.join("state")).unwrap().count(), 0);
}

#[test]
fn init_and_status_reject_untrusted_or_incomplete_roots() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    let root = cwd.join("root");
    fs::create_dir(&root).unwrap();
    symlink(&root, cwd.join("alias")).unwrap();
    run(cwd, &["--root", "alias/", "init"], false);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
    run(&root, &["init"], false);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let lock = fs::File::open(&root).unwrap();
    lock.try_lock().unwrap();
    run(&root, &["init"], false);
    drop(lock);
    let unknown = root.join(".unrelated");
    fs::write(&unknown, "keep").unwrap();
    run(&root, &["init"], false);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(&unknown).unwrap(), "keep");
    fs::remove_file(&unknown).unwrap();
    run(&root, &["init"], true);
    let config = root.join("tenon.toml");
    let state = root.join("state/deployment.json");
    fs::write(&config, "unknown=true").unwrap();
    run(&root, &["status"], false);
    fs::remove_file(&config).unwrap();
    assert!(run(&root, &["status"], false).contains("tenon.toml"));
    run(&root, &["init"], false);
    assert!(!config.exists());
    fs::write(&config, "").unwrap();
    let before = fs::read(&state).unwrap();
    for bad in [
        "broken",
        r#"{"format":2,"active":{},"pending":null,"garbage":[]}"#,
    ] {
        fs::write(&state, bad).unwrap();
        run(&root, &["status"], false);
        assert_eq!(fs::read_to_string(&state).unwrap(), bad);
    }
    fs::remove_file(&state).unwrap();
    run(&root, &["status"], false);
    assert!(!state.exists());
    fs::write(&state, before).unwrap();
    fs::remove_dir(root.join("data")).unwrap();
    run(&root, &["status"], false);
    assert!(!root.join("data").exists());
}
