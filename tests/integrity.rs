//! 通过管理 CLI 核验可选交付审批、隔离与重启。所有写入只发生在临时根中。
mod common;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const WORKER: &str = r#"
data=init['params']['resources']['data']
assert not any(k in init['params'] for k in ('fingerprint','approval'))
with open(os.path.join(data,'boots'),'a') as f: print(os.getpid(),file=f)
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
for line in sys.stdin:
 msg=json.loads(line)
 if msg.get('method')=='tenon.shutdown':
  send(id=msg['id'],result={})
  break
"#;
fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tenon"));
    cmd.arg("--root").arg(root);
    cmd
}
fn call(root: &Path, args: &[&str], ok: bool) -> String {
    let output = cli(root).args(args).output().unwrap();
    assert_eq!(
        output.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(if ok { output.stdout } else { output.stderr }).unwrap()
}
fn ok(root: &Path, args: &[&str]) -> String {
    call(root, args, true)
}
fn inspect(root: &Path, dir: &str) -> String {
    ok(root, &["inspect", dir])
        .lines()
        .find_map(|l| l.strip_prefix("fingerprint="))
        .unwrap()
        .to_string()
}
fn package(dir: &Path, name: &str, version: &str, extra: &str) {
    common::worker(dir, WORKER);
    let manifest = include_str!("fixtures/minimal/package.toml")
        .replace("minimal", name)
        .replace("1.0.0", version);
    fs::write(dir.join("package.toml"), format!("{manifest}\n{extra}\n")).unwrap();
    fs::write(dir.join("asset"), b"approved").unwrap();
}
fn installed(root: &Path, id: &str) -> PathBuf {
    let mut entries = fs::read_dir(root.join("packages").join(id)).unwrap();
    let dir = entries.next().unwrap().unwrap().path();
    assert!(entries.next().is_none());
    dir
}
fn change(file: &Path, data: &[u8]) {
    fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(file, data).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o400)).unwrap();
}
fn install(root: &Path, src: &Path) -> String {
    let path = src.to_str().unwrap();
    let digest = inspect(root, path);
    ok(
        root,
        &[
            "install",
            path,
            "--approve",
            "--expected-fingerprint",
            &digest,
        ],
    );
    digest
}
fn wait(mut condition: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(
            Instant::now() < end,
            "timed out waiting for synthetic process"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
struct Running(Child);
impl Running {
    fn new(root: &Path) -> Self {
        Self(
            cli(root)
                .arg("run")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
    fn status(&mut self) -> String {
        writeln!(self.0.stdin.as_mut().unwrap(), "status").unwrap();
        let reader = BufReader::new(self.0.stdout.as_mut().unwrap());
        let mut result = String::new();
        for line in reader.lines() {
            let line = line.unwrap();
            if line == "ok" {
                return result;
            }
            result.push_str(&line);
            result.push('\n');
        }
        panic!("host exited before status: {result}")
    }
    fn stop(mut self) {
        writeln!(self.0.stdin.as_mut().unwrap(), "stop").unwrap();
        assert!(self.0.wait().unwrap().success());
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn approval_covers_contents_relative_paths_and_execution_not_source_location() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let path = src.path().to_str().unwrap();
    package(src.path(), "speech", "1.0.0", "");
    let asset = src.path().join("asset");
    let digest = inspect(root, path);
    let args = [
        "install",
        path,
        "--approve",
        "--expected-fingerprint",
        &digest,
    ];
    let renamed = src.path().join("同内容");
    fs::rename(&asset, &renamed).unwrap();
    assert_ne!(digest, inspect(root, path));
    call(root, &args, false);
    fs::rename(&renamed, &asset).unwrap();
    fs::set_permissions(&asset, fs::Permissions::from_mode(0o701)).unwrap();
    assert_ne!(digest, inspect(root, path));
    call(root, &args, false);
    change(&asset, b"modified");
    assert!(call(root, &args, false).contains("fingerprint mismatch"));
    change(&asset, b"approved");
    assert_eq!(digest, inspect(root, path));
    for bad in ["", "sha256-v1:", "SHA256-V1:abc", &digest.to_uppercase()] {
        call(
            root,
            &["install", path, "--approve", "--expected-fingerprint", bad],
            false,
        );
    }
    assert!(!root.join("data/demo.speech.worker").exists());
    assert!(ok(root, &["status"]).is_empty());
    ok(root, &args);
    assert_eq!(
        digest,
        inspect(root, installed(root, "demo.speech").to_str().unwrap())
    );
    fs::write(root.join("config/demo.speech.worker.toml"), "volume=1").unwrap();
    fs::write(root.join("data/demo.speech.worker/note"), "retained").unwrap();
    assert!(ok(root, &["status"]).contains(&format!("integrity=verified fingerprint={digest}")));
    ok(root, &["uninstall", "demo.speech"]);
    assert_eq!(
        fs::read_to_string(root.join("data/demo.speech.worker/note")).unwrap(),
        "retained"
    );
}

#[test]
fn no_special_names_and_no_links_in_author_package() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let dir = src.path();
    let path = dir.to_str().unwrap();
    package(dir, "a", "1.0.0", "");
    let initial = inspect(root, path);
    let hidden = dir.join(".nested");
    fs::create_dir(&hidden).unwrap();
    fs::write(hidden.join("demo-delivery.json"), b"synthetic").unwrap();
    assert_ne!(inspect(root, path), initial);
    fs::hard_link(dir.join("asset"), hidden.join("copy")).unwrap();
    call(root, &["inspect", path], false);
    fs::remove_file(hidden.join("copy")).unwrap();
    symlink("../asset", hidden.join("alias")).unwrap();
    call(root, &["inspect", path], false);
}

fn select(dir: &Path, files: &str) {
    let manifest = include_str!("fixtures/minimal/package.toml")
        .replace("[package]", &format!("[package]\nfiles = [{files}]"));
    fs::write(dir.join("package.toml"), manifest).unwrap();
}

#[test]
fn delivery_is_a_union_and_installed_integrity_is_not_filtered() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let dir = src.path();
    let path = dir.to_str().unwrap();
    package(dir, "minimal", "1.0.0", "");
    select(
        dir,
        "'res/', 'worker', 'res/sub/数据', 'worker', 'bin/one', 'package.toml'",
    );
    fs::create_dir_all(dir.join("res/sub")).unwrap();
    fs::create_dir(dir.join("bin")).unwrap();
    for name in ["res/sub/数据", "res/.hidden", "bin/one"] {
        fs::write(dir.join(name), b"shipped").unwrap();
    }
    let approved = inspect(root, path);
    fs::write(dir.join("bin/one-more"), b"ignored").unwrap();
    fs::write(dir.join("asset"), b"ignored").unwrap();
    symlink("missing", dir.join("ignored-link")).unwrap();
    assert_eq!(approved, inspect(root, path));
    fs::write(dir.join("res/.hidden"), b"changed").unwrap();
    assert_ne!(approved, inspect(root, path));
    call(
        root,
        &[
            "install",
            path,
            "--approve",
            "--expected-fingerprint",
            &approved,
        ],
        false,
    );
    fs::write(dir.join("res/.hidden"), b"shipped").unwrap();
    assert_eq!(approved, install(root, dir));
    let dest = installed(root, "demo.minimal");
    for name in [
        "package.toml",
        "worker",
        "res/sub/数据",
        "res/.hidden",
        "bin/one",
    ] {
        assert_eq!(
            fs::read(dest.join(name)).unwrap(),
            fs::read(dir.join(name)).unwrap()
        );
    }
    for name in ["bin/one-more", "asset", "ignored-link"] {
        assert!(dest.join(name).symlink_metadata().is_err());
    }
    assert!(ok(root, &["status"]).contains("integrity=verified"));
    // 即使 files 未声明此路径，已经批准的目录也不能额外混入文件。
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dest.join("extra"), b"tampered").unwrap();
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(ok(root, &["status"]).contains("integrity=quarantined"));
    ok(root, &["uninstall", "demo.minimal"]);
}

#[test]
fn pin_checks_the_whole_installed_directory_even_with_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let dir = src.path();
    let path = dir.to_str().unwrap();
    package(dir, "minimal", "1.0.0", "");
    select(dir, "'worker'");
    let fp = inspect(root, path);
    ok(root, &["install", path, "--approve"]);
    let dest = installed(root, "demo.minimal");
    assert!(dest.join("package.toml").exists());
    assert!(!dest.join("asset").exists());
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dest.join(".extra"), b"unexpected").unwrap();
    call(
        root,
        &[
            "pin",
            "demo.minimal",
            "--approve",
            "--expected-fingerprint",
            &fp,
        ],
        false,
    );
    assert!(ok(root, &["status"]).contains("integrity=unbound"));
    ok(root, &["uninstall", "demo.minimal"]);
}

#[test]
fn invalid_selections_never_publish_or_create_data() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let dir = src.path();
    let path = dir.to_str().unwrap();
    package(dir, "minimal", "1.0.0", "");
    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/real"), b"asset").unwrap();
    symlink("sub", dir.join("alias")).unwrap();
    symlink("../asset", dir.join("sub/link")).unwrap();
    fs::hard_link(dir.join("asset"), dir.join("hard")).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(dir.join("sock")).unwrap();
    for list in [
        "'sub/real'",
        "'worker/'",
        "'worker', 'worker/child'",
        "'worker', 'absent'",
        "'worker', 'alias/real'",
        "'worker', 'sub/'",
        "'worker', 'hard'",
        "'worker', 'sock'",
        "'worker', 'package.toml/'",
    ] {
        select(dir, list);
        call(root, &["inspect", path], false);
        call(root, &["install", path, "--approve"], false);
    }
    fs::remove_file(dir.join("sub/link")).unwrap();
    select(dir, "'worker', 'sub/', 'sub/missing'");
    call(root, &["inspect", path], false);
    call(root, &["install", path, "--approve"], false);
    assert!(ok(root, &["status"]).is_empty());
    assert_eq!(fs::read_dir(root.join("packages")).unwrap().count(), 0);
    assert!(!root.join("data/demo.minimal.worker").exists());
}

#[test]
fn legacy_pin_requires_external_approval_and_binding_cannot_be_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let path = src.path().to_str().unwrap();
    package(src.path(), "a", "1.0.0", "");
    let old = inspect(root, path);
    ok(root, &["install", path, "--approve"]);
    assert!(ok(root, &["status"]).contains("integrity=unbound"));
    let state = root.join("state/deployment.json");
    let before = fs::read(&state).unwrap();
    assert!(!String::from_utf8_lossy(&before).contains("fingerprint"));
    package(src.path(), "a", "2.0.0", "");
    let new = inspect(root, path);
    call(
        root,
        &["pin", "demo.a", "--approve", "--expected-fingerprint", &new],
        false,
    );
    assert_eq!(fs::read(&state).unwrap(), before);
    ok(
        root,
        &["pin", "demo.a", "--approve", "--expected-fingerprint", &old],
    );
    let pinned = fs::read(&state).unwrap();
    call(
        root,
        &["pin", "demo.a", "--approve", "--expected-fingerprint", &new],
        false,
    );
    call(root, &["upgrade", path, "--approve", "--compatible"], false);
    call(
        root,
        &[
            "upgrade",
            path,
            "--approve",
            "--compatible",
            "--expected-fingerprint",
            &old,
        ],
        false,
    );
    assert_eq!(fs::read(&state).unwrap(), pinned);
    ok(
        root,
        &[
            "upgrade",
            path,
            "--approve",
            "--compatible",
            "--expected-fingerprint",
            &new,
        ],
    );
    let status = ok(root, &["status"]);
    assert!(status.contains(&new) && !status.contains(&old));
    ok(root, &["uninstall", "demo.a"]);
}

#[test]
fn bad_package_never_supplies_a_manifest_and_healthy_peers_keep_running() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    for (name, extra) in [
        ("a", "[modules.provides]\n'demo.x'=['1.0']"),
        ("b", ""),
        ("c", "[[modules.requires]]\nservice='demo.x'\nversion='1.0'"),
    ] {
        package(src.path(), name, "1.0.0", extra);
        install(root, src.path());
    }
    ok(root, &["grant", "demo.a.worker", "provide", "demo.x"]);
    ok(root, &["grant", "demo.c.worker", "consume", "demo.x"]);
    for name in ["a", "b", "c"] {
        ok(root, &["enable", &format!("demo.{name}.worker")]);
    }
    change(&installed(root, "demo.a").join("package.toml"), b"not TOML");
    let status = ok(root, &["status"]);
    assert!(
        status.contains("demo.a 1.0.0 integrity=quarantined")
            && status.contains("demo.c.worker waiting")
    );
    call(root, &["enable", "demo.a.worker"], false);
    let extra = root.join("supplement.toml");
    fs::write(&extra, "additional_requires=[]").unwrap();
    call(
        root,
        &["set-requires", "demo.a.worker", extra.to_str().unwrap()],
        false,
    );
    call(
        root,
        &["grant", "demo.a.worker", "provide", "demo.x"],
        false,
    );
    ok(root, &["revoke", "demo.a.worker", "provide", "demo.x"]);
    let mut host = Running::new(root);
    wait(|| host.status().contains("demo.b.worker Ready"));
    assert!(host.status().contains("demo.a quarantined"));
    assert!(host.status().contains("demo.c.worker Waiting"));
    host.stop();
    for name in ["a", "c"] {
        assert!(!root.join(format!("data/demo.{name}.worker/boots")).exists());
    }
    package(
        src.path(),
        "a",
        "2.0.0",
        "[modules.provides]\n'demo.x'=['1.0']",
    );
    let path = src.path().to_str().unwrap();
    let fp = inspect(root, path);
    ok(
        root,
        &[
            "upgrade",
            path,
            "--approve",
            "--compatible",
            "--expected-fingerprint",
            &fp,
        ],
    );
    let status = ok(root, &["status"]);
    assert!(
        status.contains("demo.a.worker enabled=false") && status.contains("demo.c.worker waiting")
    );
    for name in ["c", "a", "b"] {
        ok(root, &["uninstall", &format!("demo.{name}")]);
    }
}

#[test]
fn automatic_restart_checks_again_after_a_live_package_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    package(src.path(), "a", "1.0.0", "");
    let script=WORKER.replace(
        "for line in sys.stdin:",
        "while not os.path.exists(os.path.join(data,'exit')):time.sleep(.01)\nsys.exit(1)\nfor line in sys.stdin:",
    );
    common::worker(src.path(), &script);
    install(root, src.path());
    ok(root, &["enable", "demo.a.worker"]);
    let data = root.join("data/demo.a.worker");
    let mut host = Running::new(root);
    wait(|| host.status().contains("demo.a.worker Ready"));
    change(&installed(root, "demo.a").join("asset"), b"changed");
    fs::write(data.join("exit"), "").unwrap();
    wait(|| {
        host.status()
            .contains("package integrity verification failed")
    });
    host.stop();
    assert_eq!(
        fs::read_to_string(data.join("boots"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(ok(root, &["status"]).contains("quarantined"));
    ok(root, &["uninstall", "demo.a"]);
}

#[test]
fn replacement_ignores_version_order_not_approval_or_service_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let path = src.path().to_str().unwrap();
    let id = "demo.minimal.worker";
    let prepare = |version: &str, service: &str, asset: &str| {
        let manifest = include_str!("fixtures/minimal/package.toml")
            .replace("[package]", "[package]\nfiles=['worker','asset']")
            .replace("1.0.0", version);
        fs::write(
            src.path().join("package.toml"),
            format!("{manifest}\n[modules.provides]\n'demo.api'=['{service}']\n"),
        )
        .unwrap();
        fs::write(src.path().join("asset"), asset).unwrap();
    };
    common::worker(src.path(), WORKER);
    prepare("1.0.0", "1.0", "first");
    let mut digest = install(root, src.path());
    ok(root, &["grant", id, "provide", "demo.api"]);
    ok(root, &["enable", id]);
    let kept = root.join("data").join(id).join("kept");
    fs::write(&kept, "untouched").unwrap();
    for (version, service, content) in [("1.0.0", "1.0", "same"), ("0.9.0", "2.0", "lower")] {
        let previous = installed(root, "demo.minimal");
        let before = ok(root, &["status"]);
        prepare(version, service, content);
        let next = inspect(root, path);
        assert_ne!(digest, next);
        fs::write(src.path().join("notes"), "not shipped").unwrap();
        let upgrade = |fp: &str, pass| {
            call(
                root,
                &[
                    "upgrade",
                    path,
                    "--approve",
                    "--compatible",
                    "--expected-fingerprint",
                    fp,
                ],
                pass,
            )
        };
        call(
            root,
            &[
                "upgrade",
                path,
                "--approve",
                "--expected-fingerprint",
                &next,
            ],
            false,
        );
        call(root, &["upgrade", path, "--approve", "--compatible"], false);
        upgrade(&digest, false);
        assert_eq!(ok(root, &["status"]), before);
        upgrade(&next, true);
        let after = ok(root, &["status"]);
        assert!(after.contains(&next) && after.contains("enabled=true"));
        assert_eq!(after.contains("demo.api"), service == "1.0");
        assert_eq!(fs::read_to_string(&kept).unwrap(), "untouched");
        let current = installed(root, "demo.minimal");
        assert!(!previous.exists() && !current.join("notes").exists());
        assert_eq!(fs::read_to_string(current.join("asset")).unwrap(), content);
        digest = next;
    }
    ok(root, &["uninstall", "demo.minimal"]);
}

#[test]
fn interrupted_same_version_upgrade_keeps_both_approvals_until_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    let path = src.path().to_str().unwrap();
    for name in ["other", "target"] {
        package(src.path(), name, "1.0.0", "");
        install(root, src.path());
        ok(root, &["enable", &format!("demo.{name}.worker")]);
    }
    let original = inspect(root, path);
    let previous = installed(root, "demo.target");
    common::worker(
        src.path(),
        &WORKER.replace(
            "send(id=1,result={})",
            "if not os.path.isfile(os.path.join(data,'allow')): sys.exit(1)\nsend(id=1,result={})",
        ),
    );
    let next = inspect(root, path);
    call(
        root,
        &[
            "upgrade",
            path,
            "--approve",
            "--compatible",
            "--expected-fingerprint",
            &next,
        ],
        false,
    );
    let state = root.join("state/deployment.json");
    let pending = fs::read(&state).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&pending).unwrap();
    assert_eq!(doc["pending"]["previous"]["fingerprint"], original);
    assert_eq!(doc["active"]["demo.target"]["fingerprint"], next);
    let parent = root.join("packages/demo.target");
    let target = fs::read_dir(&parent)
        .unwrap()
        .filter_map(Result::ok)
        .find(|e| e.path() != previous)
        .unwrap()
        .path();
    // 初次升级的验证进程已启动过一次；摘要不符时不能再次执行。
    let boots = root.join("data/demo.target.worker/boots");
    let attempts = fs::read_to_string(&boots).unwrap();
    assert_eq!(attempts.lines().count(), 1);
    change(&target.join("asset"), b"unexpected");
    fs::write(root.join("data/demo.target.worker/allow"), b"").unwrap();
    assert!(call(root, &["recover"], false).contains("upgrade pending"));
    let mut host = Running::new(root);
    wait(|| host.status().contains("demo.other.worker Ready"));
    host.stop();
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 2);
    assert_eq!(fs::read(&state).unwrap(), pending);
    assert_eq!(fs::read_to_string(&boots).unwrap(), attempts);
    change(&target.join("asset"), b"approved");
    ok(root, &["recover"]);
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
    let status = ok(root, &["status"]);
    assert!(!status.contains("verifying") && status.contains(&next));
    assert_eq!(fs::read_to_string(&boots).unwrap().lines().count(), 2);
    ok(root, &["uninstall", "demo.target"]);
    ok(root, &["uninstall", "demo.other"]);
}

#[test]
fn invalid_saved_digest_does_not_turn_into_an_unbound_package() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    package(src.path(), "a", "1.0.0", "");
    install(root, src.path());
    let state = root.join("state/deployment.json");
    let original = fs::read(&state).unwrap();
    let mut doc: serde_json::Value = serde_json::from_slice(&original).unwrap();
    for value in [serde_json::Value::Null, serde_json::json!("incomplete")] {
        doc["active"]["demo.a"]["fingerprint"] = value;
        fs::write(&state, serde_json::to_vec(&doc).unwrap()).unwrap();
        assert!(call(root, &["status"], false).contains("corrupt installation state"));
    }
    fs::write(state, original).unwrap();
    ok(root, &["uninstall", "demo.a"]);
}

#[test]
fn a_multi_module_package_is_checked_as_one_unit_on_every_enable() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    package(
        src.path(),
        "a",
        "1.0.0",
        "[[modules]]\nid='second'\nversion='1.1.0'\nprotocol='1.0'\ncommand=['./worker']",
    );
    install(root, src.path());
    let asset = installed(root, "demo.a").join("asset");
    for name in ["worker", "second"] {
        ok(root, &["enable", &format!("demo.a.{name}")]);
    }
    let mut h = Running::new(root);
    wait(|| h.status().matches(" Ready ").count() == 2);
    h.stop();
    for name in ["worker", "second"] {
        ok(root, &["disable", &format!("demo.a.{name}")]);
    }
    let mut h = Running::new(root);
    assert_eq!(h.status().matches(" Stopped ").count(), 2);
    change(&asset, b"changed");
    for name in ["worker", "second"] {
        writeln!(h.0.stdin.as_mut().unwrap(), "enable demo.a.{name}").unwrap();
        let mut line = String::new();
        BufReader::new(h.0.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line, "ok\n");
    }
    wait(|| {
        h.status()
            .matches("package integrity verification failed")
            .count()
            == 2
    });
    h.stop();
    for name in ["worker", "second"] {
        assert_eq!(
            fs::read_to_string(root.join(format!("data/demo.a.{name}/boots")))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }
    assert!(ok(root, &["status"]).contains("quarantined"));
    ok(root, &["uninstall", "demo.a"]);
}

#[test]
fn quarantine_does_not_journal_an_unsafe_cleanup_target() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = tempfile::tempdir().unwrap();
    package(src.path(), "a", "1.0.0", "");
    install(root, src.path());
    let program = installed(root, "demo.a");
    let held = program.with_file_name("held");
    assert_eq!(program.parent().unwrap(), root.join("packages/demo.a"));
    assert!(!held.exists());
    fs::rename(&program, &held).unwrap();
    symlink(&held, &program).unwrap();
    let state = root.join("state/deployment.json");
    let before = fs::read(&state).unwrap();
    call(root, &["uninstall", "demo.a"], false);
    package(src.path(), "a", "2.0.0", "");
    let path = src.path().to_str().unwrap();
    let fp = inspect(root, path);
    call(
        root,
        &[
            "upgrade",
            path,
            "--approve",
            "--compatible",
            "--expected-fingerprint",
            &fp,
        ],
        false,
    );
    assert_eq!(fs::read(&state).unwrap(), before);
    assert!(ok(root, &["status"]).contains("integrity=quarantined"));
    assert_eq!(fs::read(held.join("asset")).unwrap(), b"approved");
    assert_eq!(fs::read_link(&program).unwrap(), held);
    fs::remove_file(&program).unwrap();
    fs::rename(&held, &program).unwrap();
    ok(root, &["uninstall", "demo.a"]);
}
