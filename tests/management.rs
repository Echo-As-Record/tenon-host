mod common;
use std::{
    fs,
    io::Write,
    os::unix::fs::symlink,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MODULE: &str = r#"
data=init["params"]["resources"]["data"]
def path(f):return os.path.join(data,f)
send(id=1,result={})
if os.path.exists(path("hold")):
 open(path("started"),"w").close()
 sys.stdin.read()
 time.sleep(.12)
 open(path("released"),"w").close()
 sys.exit()
send(id=1,method="tenon.ready",params={})
assert "result" in json.loads(input())
if not os.path.exists(path("started")):
 send(id=2,method="tenon.install",params={})
 assert json.loads(input())["error"]["code"]==-32601
open(path("alive"),"w").close()
for line in sys.stdin:
 msg=json.loads(line)
 if msg.get("method")=="tenon.shutdown":
  open(path("stopped"),"w").close()
  send(id=msg["id"], result={})
  break
"#;
const ID: &str = "demo.minimal.worker";
fn cli(p: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tenon"));
    c.arg("--root").arg(p);
    c
}
fn ok(p: &Path, args: &[&str]) -> String {
    let r = cli(p).args(args).output().unwrap();
    assert!(
        r.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    String::from_utf8(r.stdout).unwrap()
}
fn wait(path: &Path) {
    let end = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(Instant::now() < end, "missing {path:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn package(p: &Path, v: &str) {
    common::worker(p, MODULE);
    fs::write(
        p.join("package.toml"),
        include_str!("fixtures/minimal/package.toml").replace("1.0.0", v),
    )
    .unwrap();
}

#[test]
fn interrupted_switch_resumes_and_preserves_data() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let p = &root;
    ok(p, &["init"]);
    let src = tempfile::tempdir().unwrap();
    let source = src.path().to_str().unwrap();
    package(src.path(), "1.0.0");
    ok(p, &["install", source, "--yes"]);
    assert!(ok(p, &["status"]).contains("enabled=false"));
    let data = p.join("data").join(ID);
    assert!(!data.join("alive").exists());
    ok(p, &["enable", ID]);
    fs::write(data.join("kept"), "synthetic").unwrap();
    let config = p.join("config/demo.minimal.worker.toml");
    fs::write(&config, "n=1").unwrap();
    package(src.path(), "2.0.0");
    fs::write(data.join("hold"), "").unwrap();
    let mut update = cli(p).args(["upgrade", source, "--yes"]).spawn().unwrap();
    wait(&data.join("started"));
    assert!(!cli(p).arg("run").output().unwrap().status.success());
    update.kill().unwrap();
    update.wait().unwrap();
    let state = ok(p, &["status"]);
    assert!(state.contains("verifying demo.minimal from 1.0.0") && state.contains("enabled=true"));
    // 崩溃释放根锁不等于原进程已放弃业务写权限。模拟外部监管确认写者退出。
    wait(&data.join("released"));
    fs::remove_file(data.join("hold")).unwrap();
    ok(p, &["recover"]);
    let state = ok(p, &["status"]);
    assert!(state.contains("2.0.0") && !state.contains("verifying"));
    assert_eq!(
        fs::read_dir(p.join("packages/demo.minimal"))
            .unwrap()
            .count(),
        1
    );
    wait(&data.join("alive"));
    wait(&data.join("stopped"));
    ok(p, &["uninstall", "demo.minimal"]);
    assert_eq!(fs::read_to_string(data.join("kept")).unwrap(), "synthetic");
    assert_eq!(fs::read_to_string(config).unwrap(), "n=1");
    assert_eq!(
        fs::read_dir(p.join("packages/demo.minimal"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn unknown_manifest_fields_never_reach_an_installation_or_replace_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    ok(root, &["init"]);
    let src = tempfile::tempdir().unwrap();
    let path = src.path().to_str().unwrap();
    let state = root.join("state/deployment.json");
    let reject = |args: &[&str]| {
        let before = fs::read(&state).unwrap();
        let output = cli(root).args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("invalid package manifest"));
        for channel in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(channel).contains("DO_NOT_ECHO"));
        }
        assert_eq!(fs::read(&state).unwrap(), before);
    };
    let invalid = |version| {
        package(src.path(), version);
        let manifest = src.path().join("package.toml");
        let mut text = fs::read_to_string(&manifest).unwrap();
        text.push_str("\n[modules.extra]\nvalue='DO_NOT_ECHO'\n");
        fs::write(manifest, text).unwrap();
    };
    invalid("1.0.0");
    reject(&["inspect", path]);
    reject(&["install", path, "--yes"]);
    assert!(ok(root, &["status"]).is_empty());
    package(src.path(), "1.0.0");
    ok(root, &["install", path, "--yes"]);
    invalid("2.0.0");
    reject(&["upgrade", path, "--yes"]);
    assert!(ok(root, &["status"]).contains("demo.minimal 1.0.0 integrity=verified"));
    ok(root, &["uninstall", "demo.minimal"]);
}

#[test]
fn isolated_console_and_package_validation() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    ok(p, &["init"]);
    let src = tempfile::tempdir().unwrap();
    let source = src.path().to_str().unwrap();
    package(src.path(), "1.0.0");
    symlink("/bin/true", src.path().join("link")).unwrap();
    let install = ["install", source, "--yes"];
    assert!(!cli(p).args(install).output().unwrap().status.success());
    fs::remove_file(src.path().join("link")).unwrap();
    ok(p, &install);
    assert!(
        !cli(p)
            .args(["grant", ID, "provide", "demo.admin"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut host = cli(p).arg("run").stdin(Stdio::piped()).spawn().unwrap();
    let mut input = host.stdin.take().unwrap();
    writeln!(input, "enable {ID}").unwrap();
    let data = p.join("data").join(ID);
    wait(&data.join("alive"));
    writeln!(input, "disable {ID}").unwrap();
    wait(&data.join("stopped"));
    writeln!(input, "stop").unwrap();
    assert!(host.wait().unwrap().success());
    assert!(ok(p, &["status"]).contains("enabled=false"));
    // 安装程序目录是只读的，先经管理路径卸载，再让临时根目录自行回收。
    ok(p, &["uninstall", "demo.minimal"]);
}

#[test]
fn missing_data_is_not_an_installation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    ok(&root, &["init"]);
    let src = tempfile::tempdir().unwrap();
    package(src.path(), "1.0.0");
    ok(&root, &["install", src.path().to_str().unwrap(), "--yes"]);
    let data = root.join("data").join(ID);
    fs::write(data.join("sentinel"), "kept").unwrap();
    for path in [&data, &root.join("data")] {
        let held = tmp.path().join("offline");
        fs::rename(path, &held).unwrap();
        let result = cli(&root).args(["enable", ID]).output().unwrap();
        assert!(!result.status.success());
        assert!(!path.exists());
        fs::rename(&held, path).unwrap();
    }
    ok(&root, &["enable", ID]);
    assert_eq!(fs::read_to_string(data.join("sentinel")).unwrap(), "kept");
    ok(&root, &["uninstall", "demo.minimal"]);
}

#[test]
fn failed_console_save_never_enables_a_module() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    ok(p, &["init"]);
    let src = tempfile::tempdir().unwrap();
    package(src.path(), "1.0.0");
    ok(p, &["install", src.path().to_str().unwrap(), "--yes"]);
    let mut host = cli(p)
        .arg("run")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = host.stdin.take().unwrap();
    let mut output = std::io::BufReader::new(host.stdout.take().unwrap());
    writeln!(input, "status").unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut output, &mut line).unwrap();
    assert!(line.contains("Stopped"));
    let state = p.join("state");
    let held = p.join("saved-state");
    fs::rename(&state, &held).unwrap();
    writeln!(input, "enable {ID}\nstop").unwrap();
    let failure = host.wait_with_output().unwrap();
    assert!(!failure.status.success());
    assert!(!failure.stderr.is_empty());
    fs::rename(held, state).unwrap();
    assert!(!p.join("data").join(ID).join("alive").exists());
    assert!(ok(p, &["status"]).contains("enabled=false"));
    ok(p, &["uninstall", "demo.minimal"]);
}
