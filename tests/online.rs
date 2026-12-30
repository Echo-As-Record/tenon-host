//! 真实 run 控制台：部署目标以外的实例、绑定与调用必须持续可用。
mod common;

use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);
const PROVIDES: &str = "\n[modules.provides]\n'demo.echo'=['1.0']\n";
const REQUIRES: &str = "\n[[modules.requires]]\nservice='demo.echo'\nversion='1.0'\n";

// client 始终用初始化时拿到的绑定。每个计数都对应一次校验过序号和双方身份的往返；
// 出错后不重试，避免掩盖短暂断流。目标新版可停在 Ready 前，直到测试明确放行。
const WORKER: &str = r#"
from pathlib import Path
p = init['params']
data = Path(p['resources']['data'])
instance = p['instance']
(data/'instance').write_text(instance)
(data/'version').write_text(p['module']['version'])
(data/'config').write_text(json.dumps(p['config']))
if (data/'fail').exists(): sys.exit(1)
send(id=1, result={})
if (data/'hold').exists():
    import select
    (data/'starting').touch()
    end = time.monotonic() + 15
    while not (data/'release').exists():
        assert time.monotonic() < end
        if select.select([sys.stdin], [], [], .01)[0]: sys.exit(1)
send(id=1, method='tenon.ready', params={})
client = p['module']['id'] == 'demo.client.worker'
if client:
    binding, = p['dependencies'][0]['bindings']
    assert binding['provider'] == 'demo.echo.worker'
    seq = 1
    peer = None
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get('method') == 'tenon.shutdown':
        (data/'stopped').write_text(instance)
        send(id=msg['id'], result={})
        break
    if msg.get('method') == 'tenon.invoke':
        v = msg['params']
        assert v['method'] == 'ping' and v['caller']['module'] == 'demo.client.worker'
        send(id=msg['id'], result=[v['arguments']['seq'], v['caller']['instance'], instance])
    elif client and 'method' not in msg:
        if 'error' in msg:
            (data/('error-' + instance)).write_text(line)
            continue
        assert msg['id'] == seq
        if seq > 1:
            peer = peer or msg['result'][2]
            assert msg['result'] == [seq, instance, peer]
            with (data/'calls').open('ab') as f: f.write(b'.')
        seq += 1
        send(id=seq, method='tenon.call', params=dict(binding=binding['id'], method='ping',
             arguments={'seq':seq}, timeout_ms=2000))
"#;

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < end, "timeout waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_exit(child: &mut Child, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

fn capture(pipe: impl Read + Send + 'static, stdout: bool, tx: Sender<(bool, String)>) {
    thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if tx.send((stdout, line)).is_err() {
                break;
            }
        }
    });
}

struct Console {
    dir: tempfile::TempDir,
    host: Child,
    lines: Receiver<(bool, String)>,
}

impl Console {
    fn start() -> Self {
        Self::with_git_gate(false)
    }

    fn with_git_gate(gate: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        tenon_host::management::init(&dir.path().join("root")).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_tenon"));
        if gate {
            command.env("PATH", dir.path());
        }
        let mut host = command
            .current_dir(dir.path())
            .args(["--root", "root", "run"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, lines) = mpsc::channel();
        capture(host.stdout.take().unwrap(), true, tx.clone());
        capture(host.stderr.take().unwrap(), false, tx);
        Self { dir, host, lines }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.host.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    fn reply(&self, expected_error: Option<&str>) -> String {
        let end = Instant::now() + TIMEOUT;
        let mut output = String::new();
        loop {
            let (stdout, line) = self
                .lines
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| panic!("{e}, expected error={expected_error:?}: {output}"));
            if stdout && line == "ok" {
                assert!(expected_error.is_none(), "unexpected success: {output}");
                return output;
            }
            if !stdout
                && line.starts_with("tenon: ")
                && expected_error.is_some_and(|s| line.contains(s))
            {
                return output;
            }
            output.push_str(&line);
            output.push('\n');
        }
    }

    fn ok(&mut self, command: &str) -> String {
        self.send(command);
        self.reply(None)
    }

    fn reject(&mut self, command: &str, error: &str) {
        self.send(command);
        self.reply(Some(error));
        // 错误不能额外产生 ok，否则会提早截断紧接着的 status。
        assert!(self.ok("status").contains("demo.client.worker Ready"));
    }

    fn ready(&mut self, name: &str) {
        let marker = format!("demo.{name}.worker Ready");
        until(&marker, || self.ok("status").contains(&marker));
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.root().join("state/deployment.json")).unwrap())
            .unwrap()
    }

    fn data(&self, name: &str) -> PathBuf {
        self.root().join(format!("data/demo.{name}.worker"))
    }

    fn instance(&self, name: &str) -> String {
        fs::read_to_string(self.data(name).join("instance")).unwrap()
    }

    fn source(&self, name: &str, version: &str, declarations: &str) {
        let src = self.dir.path().join(name);
        fs::create_dir_all(&src).unwrap();
        common::worker(&src, WORKER);
        let mut manifest = include_str!("fixtures/minimal/package.toml")
            .replace("minimal", name)
            .replace("1.0.0", version)
            .replace("0.2.0", version);
        manifest.push_str(declarations);
        fs::write(src.join("package.toml"), manifest).unwrap();
    }

    fn install(&mut self, name: &str, declarations: &str) {
        self.source(name, "1.0.0", declarations);
        self.ok(&format!("install ./{name} --yes --enable --grant-all"));
        self.ready(name);
    }

    fn start_pair(&mut self) -> [String; 2] {
        self.install("echo", PROVIDES);
        self.install("client", REQUIRES);
        let pair = self.pair();
        self.progress(&pair);
        pair
    }

    fn pair(&self) -> [String; 2] {
        [self.instance("echo"), self.instance("client")]
    }

    fn progress(&self, pair: &[String; 2]) {
        let client = self.data("client");
        let count = || client.join("calls").metadata().map_or(0, |m| m.len());
        let before = count();
        until("three new RPC round trips", || {
            if let Ok(error) = fs::read_to_string(client.join(format!("error-{}", pair[1]))) {
                panic!("RPC error: {error}");
            }
            count() >= before + 3
        });
        assert_eq!(&self.pair(), pair);
    }

    fn stop(&mut self) {
        self.send("stop");
        drop(self.host.stdin.take());
        assert!(
            wait_for_exit(&mut self.host, TIMEOUT),
            "host failed to stop"
        );
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // 断言失败也要回收宿主。待验证时不能卸载；只恢复本测试临时程序目录的写权限。
        if let Some(mut input) = self.host.stdin.take() {
            let _ = writeln!(input, "stop");
        }
        wait_for_exit(&mut self.host, Duration::from_secs(2));
        fn writable(dir: &Path) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        let _ =
                            fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700));
                        writable(&entry.path());
                    }
                }
            }
        }
        writable(&self.root().join("packages"));
    }
}

#[test]
fn online_lifecycle_keeps_unrelated_instances_and_rpc() {
    let mut c = Console::start();
    assert!(!c.ok("status").contains("demo."));
    let pair = c.start_pair();
    c.install("app", "");
    c.progress(&pair);
    let data = c.data("app");
    let config = c.root().join("config/demo.app.worker.toml");
    fs::write(&config, "n=1").unwrap();
    fs::write(data.join("kept"), "synthetic").unwrap();
    let first = c.instance("app");
    c.ok("restart demo.app.worker");
    c.ready("app");
    let second = c.instance("app");
    assert_ne!(first, second);
    let loaded: Value = serde_json::from_slice(&fs::read(data.join("config")).unwrap()).unwrap();
    assert_eq!(loaded["n"], 1);
    assert_eq!(fs::read_to_string(data.join("stopped")).unwrap(), first);
    c.progress(&pair);

    c.source("app", "2.0.0", "");
    fs::write(data.join("hold"), "").unwrap();
    c.send("upgrade demo.app --yes");
    until("new app initializing", || data.join("starting").exists());
    // 不靠固定延时猜测升级窗口：新版未就绪时必须能查看状态并完成新的无关 RPC。
    let status = c.ok("status");
    assert!(status.contains("demo.app.worker Starting"), "{status}");
    let verifying = c.state();
    assert_eq!(verifying["pending"]["package"], "demo.app");
    c.reject("uninstall demo.app", "deployment in progress");
    assert_eq!(c.state(), verifying);
    c.progress(&pair);
    fs::write(data.join("release"), "").unwrap();
    c.reply(None);
    c.ready("app");
    let third = c.instance("app");
    assert_ne!(second, third);
    assert_eq!(fs::read_to_string(data.join("stopped")).unwrap(), second);
    assert_eq!(fs::read_to_string(data.join("version")).unwrap(), "2.0.0");
    let installed = c.state();
    assert!(installed["pending"].is_null());
    assert_eq!(installed["active"]["demo.app"]["version"], "2.0.0");
    assert!(c.ok("upgrade demo.app --yes").contains("unchanged"));
    c.progress(&pair);
    assert_eq!(c.state(), installed);
    assert_eq!(c.instance("app"), third);

    c.ok("uninstall demo.app");
    assert!(!c.ok("status").contains("demo.app.worker"));
    assert!(c.state()["active"].get("demo.app").is_none());
    assert_eq!(fs::read_to_string(data.join("stopped")).unwrap(), third);
    assert_eq!(fs::read_to_string(data.join("kept")).unwrap(), "synthetic");
    assert_eq!(fs::read_to_string(config).unwrap(), "n=1");
    c.progress(&pair);
    c.stop();
}

#[test]
fn sole_required_provider_needs_cascade_even_for_temporary_loss() {
    let mut c = Console::start();
    let mut pair = c.start_pair();
    c.source("echo", "2.0.0", PROVIDES);
    for command in [
        "restart demo.echo.worker",
        "upgrade demo.echo --yes",
        "uninstall demo.echo",
    ] {
        let before = c.state();
        c.reject(command, "--cascade");
        assert_eq!(c.state(), before);
        c.progress(&pair);
        c.ok(&format!("{command} --cascade"));
        if command.starts_with("uninstall") {
            break;
        }
        c.ready("client");
        let next = c.pair();
        assert_ne!(next[0], pair[0]);
        assert_ne!(next[1], pair[1]);
        pair = next;
        c.progress(&pair);
    }
    let status = c.ok("status");
    assert!(!status.contains("demo.echo.worker"));
    assert!(status.contains("demo.client.worker Waiting"), "{status}");
    c.stop();
}

#[test]
fn failed_upgrade_preserves_pending_verification_and_unrelated_rpc() {
    let mut c = Console::start();
    let pair = c.start_pair();
    c.install("app", "");
    c.source("app", "2.0.0", "");
    fs::write(c.data("app").join("fail"), "").unwrap();
    c.reject(
        "upgrade demo.app --yes",
        "Upgrade applied: demo.app pending verification",
    );
    c.progress(&pair);
    let state = c.state();
    assert_eq!(state["active"]["demo.app"]["version"], "2.0.0");
    assert_eq!(state["pending"]["package"], "demo.app");
    assert_eq!(state["pending"]["previous"]["version"], "1.0.0");
    c.reject("uninstall demo.app", "pending verification");
    c.progress(&pair);
    c.stop();
    assert_eq!(c.state(), state);
    let programs = || {
        fs::read_dir(c.root().join("packages/demo.app"))
            .unwrap()
            .count()
    };
    assert_eq!(programs(), 2);

    // 离线修复后只验证升级目标，旧版此时才可回收。
    let data = c.data("app");
    let failed = c.instance("app");
    fs::remove_file(data.join("fail")).unwrap();
    let mut recovery = Command::new(env!("CARGO_BIN_EXE_tenon"))
        .arg("--root")
        .arg(c.root())
        .arg("recover")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    assert!(wait_for_exit(&mut recovery, TIMEOUT), "recover failed");
    let recovered = c.state();
    assert!(recovered["pending"].is_null());
    assert_eq!(recovered["active"], state["active"]);
    assert_eq!(programs(), 1);
    assert_ne!(c.instance("app"), failed);
    assert_eq!(
        fs::read_to_string(data.join("stopped")).unwrap(),
        c.instance("app")
    );
    assert_eq!(c.pair(), pair);
}

#[test]
fn stalled_git_does_not_block_rpc_or_host_shutdown() {
    let mut c = Console::with_git_gate(true);
    let pair = c.start_pair();
    let git = c.dir.path().join("git");
    fs::write(
        &git,
        r#"#!/usr/bin/python3
from pathlib import Path
import time
Path(__file__).with_name('fetching').touch()
time.sleep(30)
"#,
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    c.send("install --git . --yes");
    until("Git helper", || c.dir.path().join("fetching").exists());
    c.reject("disable demo.client.worker", "deployment in progress");
    c.progress(&pair);
    c.stop();
    assert!(c.state()["pending"].is_null());
    assert_eq!(fs::read_dir(c.root().join("run")).unwrap().count(), 0);
}

#[test]
fn online_preflight_rejections_do_not_interrupt_the_running_package() {
    let mut c = Console::start();
    let pair = c.start_pair();
    let before = c.state();
    c.source("echo", "2.0.0", "");
    c.reject("upgrade demo.echo --yes --cascade", "Upgrade blocked:");
    c.source("echo", "2.0.0", PROVIDES);
    c.reject("upgrade demo.echo --cascade", "--yes");
    c.reject(
        &format!(
            "upgrade demo.echo --yes --expected-fingerprint sha256-v1:{}",
            "0".repeat(64)
        ),
        "fingerprint mismatch",
    );
    fs::write(c.root().join("config/demo.echo.worker.toml"), "bad=").unwrap();
    c.reject(
        "upgrade demo.echo --yes --cascade",
        "invalid deployment TOML",
    );
    assert_eq!(c.state(), before);
    assert_eq!(
        fs::read_dir(c.root().join("packages/demo.echo"))
            .unwrap()
            .count(),
        1
    );
    c.progress(&pair);
    c.stop();
}
