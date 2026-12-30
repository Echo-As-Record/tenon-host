//! 管理端使用相同候选目录解释缺失服务；只有在线输出可以断言 Ready。
mod common;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const WORKER: &str = r#"
p = init['params']
name = p['module']['id']
if name.endswith('.broken'):
    send(id=1, error={'code': -32000, 'message': 'rejected'})
else:
    send(id=1, result={})
    if name.endswith('.slow'):
        end = time.monotonic() + 10
        while not os.path.exists(os.path.join(p['resources']['data'], 'release')):
            assert time.monotonic() < end
            time.sleep(.01)
    send(id=1, method='tenon.ready', params={})
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get('method') == 'tenon.shutdown':
        send(id=msg['id'], result={})
        sys.exit(1 if name.endswith('.broken') else 0)
"#;

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tenon"));
    cmd.arg("--root").arg(root);
    cmd
}

fn ok(root: &Path, args: &[&str]) -> String {
    let out = cli(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn install(root: &Path, modules: &[(&str, &str)], grant_all: bool) {
    ok(root, &["init"]);
    let source = tempfile::tempdir().unwrap();
    common::worker(source.path(), WORKER);
    let (package, module) = include_str!("fixtures/minimal/package.toml")
        .split_once("[[modules]]")
        .unwrap();
    let mut manifest = package.to_owned();
    for (name, services) in modules {
        let module = module.replace("id = \"worker\"", &format!("id = \"{name}\""));
        manifest.push_str(&format!("[[modules]]{module}\n{services}\n"));
    }
    fs::write(source.path().join("package.toml"), manifest).unwrap();
    let mut args = vec!["install", source.path().to_str().unwrap(), "--yes"];
    if grant_all {
        args.extend(["--enable", "--grant-all"]);
    }
    ok(root, &args);
}

struct Console(Child, Receiver<String>);
impl Console {
    fn run(root: &Path) -> Self {
        let mut child = cli(root)
            .arg("run")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self(child, rx)
    }

    fn command(&mut self, command: &str) -> String {
        writeln!(self.0.stdin.as_mut().unwrap(), "{command}").unwrap();
        let mut result = String::new();
        loop {
            let line = self.1.recv_timeout(Duration::from_secs(5)).unwrap();
            if line == "ok" {
                return result;
            }
            result.push_str(&line);
            result.push('\n');
        }
    }

    fn wait(&mut self, marker: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = self.command("status");
            if status.contains(marker) {
                return status;
            }
            assert!(Instant::now() < deadline, "missing {marker}: {status}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(mut self) {
        writeln!(self.0.stdin.as_mut().unwrap(), "stop").unwrap();
        assert!(self.0.wait().unwrap().success());
    }
}
impl Drop for Console {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

const PROVIDES: &str = "[modules.provides]\n'demo.api'=['1.3','2.0']";
const REQUIRES: &str = "[[modules.requires]]\nservice='demo.api'\nversion='1.2'";

#[test]
fn status_distinguishes_absence_versions_disabled_and_both_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    install(
        root,
        &[
            (
                "client",
                &format!(
                    "{REQUIRES}\n[[modules.requires]]\nservice='demo.absent'\nversion='1.0'\n[[modules.requires]]\nservice='demo.optional'\nversion='1.0'\noptional=true"
                ),
            ),
            ("server", PROVIDES),
            ("old", "[modules.provides]\n'demo.api'=['1.1','2.0']"),
        ],
        false,
    );
    ok(root, &["enable", "demo.minimal.client"]);
    let before = fs::read(root.join("state/deployment.json")).unwrap();
    let offline = ok(root, &["status"]);
    assert!(offline.contains("integrity=verified fingerprint=") && offline.contains("directory="));
    assert!(offline.contains("demo.minimal.client enabled=true version=0.2.0"));
    assert!(!offline.contains("provides demo.api"));
    assert!(
        ok(root, &["status", "--verbose"]).contains("provides demo.api 1.3, 2.0 granted=false")
    );
    let bad = cli(root)
        .args(["status", "--verbose", "--verbose"])
        .output()
        .unwrap();
    assert!(
        !bad.status.success()
            && String::from_utf8_lossy(&bad.stderr).contains("usage: status [--verbose]")
    );
    let mut host = Console::run(root);
    let online = host.command("status");
    assert!(online.contains("demo.minimal.client Waiting version=0.2.0"));
    assert!(!online.contains("source=manifest"));
    let verbose = host.command("status --verbose");
    assert!(verbose.contains("demo.optional 1.0 optional=true source=manifest granted=false"));
    assert!(verbose.contains("provides demo.api 1.3, 2.0 granted=false"));
    host.stop();
    for status in [offline, online, verbose] {
        for marker in [
            "required service demo.api 1.2",
            "No provider declares demo.absent",
            "grant demo.minimal.client consume demo.api",
            "grant demo.minimal.server provide demo.api",
            "enable demo.minimal.server",
            "demo.minimal.old offers 1.1, 2.0: version mismatch",
        ] {
            assert!(status.contains(marker), "missing {marker}: {status}");
        }
        assert!(!status.contains("required service demo.optional"));
        assert!(!status.contains("grant demo.minimal.old"));
        assert!(!status.contains("ServiceId(") && !status.contains("Grants {"));
    }
    assert_eq!(
        before,
        fs::read(root.join("state/deployment.json")).unwrap()
    );
    ok(root, &["uninstall", "demo.minimal"]);
}

#[test]
fn status_marks_only_edges_in_required_cycles() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    install(
        root,
        &[
            (
                "left",
                &format!("{PROVIDES}\n{}", REQUIRES.replace("demo.api", "demo.other")),
            ),
            (
                "right",
                &format!("{}\n{REQUIRES}", PROVIDES.replace("demo.api", "demo.other")),
            ),
            ("downstream", REQUIRES),
        ],
        true,
    );
    let offline = ok(root, &["status"]);
    let mut host = Console::run(root);
    let online = host.command("status");
    host.stop();
    for status in [offline, online] {
        assert_eq!(
            status.matches("required dependency cycle").count(),
            2,
            "{status}"
        );
        assert!(
            status.contains("demo.minimal.downstream waiting for required service demo.api 1.2")
        );
        assert!(!status.contains("missing provide grant"));
    }
    ok(root, &["uninstall", "demo.minimal"]);
}

#[test]
fn status_uses_live_readiness_and_only_hides_normal_shutdown_by_default() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    install(
        root,
        &[("slow", PROVIDES), ("client", REQUIRES), ("broken", "")],
        true,
    );
    assert!(!ok(root, &["status"]).contains("waiting"));
    let mut host = Console::run(root);
    let status = host.wait("not ready (Starting)");
    assert!(status.contains("demo.minimal.client Waiting"));
    fs::write(root.join("data/demo.minimal.slow/release"), "").unwrap();
    let status = host.wait("demo.minimal.client Ready");
    assert!(!status.contains("waiting for required service"));
    host.command("disable demo.minimal.client");
    host.wait("demo.minimal.client Stopped");
    let status = host.wait("shutdown=AbnormalExit");
    assert!(
        status.contains("demo.minimal.broken Failed") && status.contains("initialization rejected")
    );
    assert!(!status.contains("Graceful") && !status.contains("None") && !status.contains("Some("));
    let verbose = host.command("status --verbose");
    assert!(verbose.contains("shutdown=Graceful") && verbose.contains("shutdown=AbnormalExit"));
    assert!(verbose.contains("initialization rejected"));
    assert!(verbose.contains("provides demo.api 1.3, 2.0 granted=true"));
    assert!(verbose.contains("demo.api 1.2 optional=false source=manifest granted=true"));
    host.stop();
    ok(root, &["uninstall", "demo.minimal"]);
}
