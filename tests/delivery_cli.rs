//! 在真实 CLI 边界测试交互审批、服务授权和子进程环境。
mod common;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tenon"));
    cmd.current_dir(root);
    cmd
}

fn ok(root: &Path, args: &[&str]) -> String {
    let output = cli(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn state(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(root.join("state/deployment.json")).unwrap()).unwrap()
}

fn source(id: &str, declarations: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    common::worker(
        dir.path(),
        r#"
from pathlib import Path
cache = Path(os.environ['TENON_MODULE_CACHE'])
(cache/'seen').write_text(json.dumps({k:v for k,v in os.environ.items() if k != 'LC_CTYPE'}))
if (cache/'fail').exists(): sys.exit(1)
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
for line in sys.stdin:
 msg=json.loads(line)
 if msg.get('method')=='tenon.shutdown':
  send(id=msg['id'],result={})
  break
"#,
    );
    let mut manifest = include_str!("fixtures/minimal/package.toml").replace("minimal", id);
    manifest.push_str(declarations);
    fs::write(dir.path().join("package.toml"), manifest).unwrap();
    dir
}

#[test]
fn grants_are_bidirectional_versioned_revocable_and_not_a_wildcard() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    ok(p, &["init"]);
    let core = source(
        "core",
        r#"
[modules.provides]
"demo.context" = ["3.1"]
"demo.private" = ["1.0"]
[[modules.requires]]
service = "demo.app"
version = "3.0"
optional = true
"#,
    );
    let other = source("other", "\n[modules.provides]\n'demo.app'=['3.1']\n");
    let app = source(
        "records",
        r#"
[modules.provides]
"demo.app" = ["3.0"]
[[modules.requires]]
service = "demo.context"
version = "3.0"
[[modules.requires]]
service = "demo.private"
version = "1.1"
optional = true
"#,
    );
    for src in [&core, &other] {
        ok(p, &["install", src.path().to_str().unwrap(), "--yes"]);
    }
    ok(p, &["grant", "demo.other.worker", "provide", "demo.app"]);
    let path = app.path().to_str().unwrap();
    let before = state(p);
    for flags in [
        vec!["--grant-all", "--enable"],
        vec!["--yes", "--yes"],
        vec!["--grant-all", "--grant-all", "--yes"],
        vec![
            "--grant-all",
            "--yes",
            "--expected-fingerprint",
            &format!("sha256-v1:{}", "0".repeat(64)),
        ],
    ] {
        let output = cli(p).args(["install", path]).args(flags).output().unwrap();
        assert!(!output.status.success());
        assert_eq!(state(p), before);
    }
    // 候选预检失败不能留下半套授权，也不能替换已装模块的策略。
    let install = ["install", path, "--grant-all", "--enable", "--yes"];
    let config = p.join("config/demo.records.worker.toml");
    fs::write(&config, "invalid=").unwrap();
    assert!(!cli(p).args(install).output().unwrap().status.success());
    assert_eq!(state(p), before);
    assert!(!p.join("packages/demo.records").exists());
    fs::write(config, "").unwrap();
    let plan = ok(p, &install);
    assert!(plan.contains("additional match: demo.core.worker -> demo.other.worker (demo.app)"));
    assert!(plan.contains("waiting")); // Core 未启用。
    let installed = state(p);
    let core = &installed["active"]["demo.core"]["modules"]["demo.core.worker"];
    let app = &installed["active"]["demo.records"]["modules"]["demo.records.worker"];
    assert_eq!(core["enabled"], false);
    assert_eq!(app["enabled"], true);
    for (policy, provide, consume) in [
        (core, "demo.context", "demo.app"),
        (app, "demo.app", "demo.context"),
    ] {
        assert_eq!(policy["provide"], serde_json::json!([provide]));
        assert_eq!(policy["consume"], serde_json::json!([consume]));
    }
    ok(
        p,
        &["revoke", "demo.records.worker", "consume", "demo.context"],
    );
    ok(p, &["disable", "demo.records.worker"]);
    let new = source("new", "\n[modules.provides]\n'demo.context'=['3.2']\n");
    ok(p, &["install", new.path().to_str().unwrap(), "--yes"]);
    assert!(ok(p, &["status"]).contains(
        "demo.records.worker requires demo.context 3.0 optional=false source=manifest granted=false"
    ));
    for id in ["demo.records", "demo.core", "demo.other", "demo.new"] {
        ok(p, &["uninstall", id]);
    }
}

#[test]
fn proxy_is_opt_in_for_run_upgrade_and_recovery_only() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    let src = source("app", "");
    ok(p, &["init"]);
    ok(
        p,
        &["install", src.path().to_str().unwrap(), "--enable", "--yes"],
    );
    let cache = p.join("cache/demo.app.worker");
    let seen = cache.join("seen");
    assert!(!seen.exists());
    let keys = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "no_proxy",
        "all_proxy",
    ];
    let run = |args: &[&str]| {
        let mut cmd = cli(p);
        cmd.args(args).env("OTHER_VALUE", "never inherit");
        for key in keys {
            cmd.env(key, format!("synthetic-{key}"));
        }
        cmd
    };
    let check = |proxy: bool| {
        let env: Value = serde_json::from_slice(&fs::read(&seen).unwrap()).unwrap();
        assert_eq!(env.as_object().unwrap().len(), if proxy { 9 } else { 1 });
        if proxy {
            for key in keys {
                assert_eq!(env[key], format!("synthetic-{key}"));
            }
        }
        assert!(!state(p).to_string().contains("synthetic-"));
        fs::remove_file(&seen).unwrap();
    };
    for proxy in [false, true] {
        let mut cmd = run(&["run"]);
        if proxy {
            cmd.arg("--inherit-proxy");
        }
        let mut child = cmd.stdin(Stdio::piped()).spawn().unwrap();
        let start = std::time::Instant::now();
        while !seen.exists() && start.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        writeln!(child.stdin.as_mut().unwrap(), "stop").unwrap();
        assert!(child.wait().unwrap().success());
        check(proxy);
    }
    let upgrade = ["upgrade", "demo.app", "--inherit-proxy", "--yes"];
    fs::write(src.path().join("asset"), "change").unwrap();
    assert!(run(&upgrade).output().unwrap().status.success());
    check(true);
    assert!(ok(p, &upgrade).contains("unchanged"));
    fs::write(src.path().join("asset"), "another change").unwrap();
    fs::write(cache.join("fail"), "").unwrap();
    assert!(
        !run(&["upgrade", "demo.app", "--yes"])
            .output()
            .unwrap()
            .status
            .success()
    );
    check(false);
    fs::remove_file(cache.join("fail")).unwrap();
    assert!(
        run(&["recover", "--inherit-proxy"])
            .output()
            .unwrap()
            .status
            .success()
    );
    check(true);
    ok(p, &["uninstall", "demo.app"]);
}

#[test]
fn tty_decline_and_accept_use_the_displayed_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    let src = source("app", "");
    ok(p, &["init"]);
    let output = Command::new("/usr/bin/python3")
        .args([
            "-IB",
            "-c",
            r#"
import os,pty,select,signal,subprocess,sys,time
from pathlib import Path
exe, source=sys.argv[1:]
asset=Path(source)/'asset'
asset.write_text('reviewed')
def confirm(args,answer,change=None):
    master,slave=pty.openpty()
    proc=subprocess.Popen([exe,*args],stdin=slave,stdout=slave,stderr=slave)
    os.close(slave)
    try:
        data=b''
        end=time.monotonic()+5
        while b'[y/N]' not in data:
            assert select.select([master],[],[],max(0,end-time.monotonic()))[0],data
            data+=os.read(master,4096)
        assert b'fingerprint=sha256-v1:' in data and b'demo.app.worker' in data,data
        if change: asset.write_text(change)
        if answer is None: proc.send_signal(signal.SIGINT)
        else: os.write(master,answer)
        return proc.wait(timeout=5)
    finally:
        proc.kill();proc.wait();os.close(master)
install=['install',source]
assert confirm(install,b'\n')!=0
assert confirm(install,b'n\n')!=0
assert confirm(install,None)!=0
assert not any(Path('packages').iterdir())
assert not any(Path('data').iterdir())
assert confirm(install,b'Y\n','changed')==0
def content():
    file,=Path('packages/demo.app').glob('*/asset')
    return file.read_text()
assert content()=='reviewed'
upgrade=['upgrade','demo.app']
assert confirm(upgrade,b'n\n')!=0 and content()=='reviewed'
assert confirm(upgrade,b'yes\n','newer')==0 and content()=='changed'
"#,
            env!("CARGO_BIN_EXE_tenon"),
            src.path().to_str().unwrap(),
        ])
        .current_dir(p)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(ok(p, &["status"]).contains("integrity=verified"));
    ok(p, &["uninstall", "demo.app"]);
}

#[test]
fn live_git_confirmation_uses_one_reader_and_the_reviewed_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let src = source("app", "");
    ok(root.path(), &["init"]);
    let output = Command::new("/usr/bin/python3")
        .args(["-IB", "-c", r#"
import os,pty,select,subprocess,sys,time,json
from pathlib import Path
exe,source=sys.argv[1:]
def git(*args):
    return subprocess.check_output(['git','-c','core.hooksPath=/dev/null','-c','user.name=Test',
        '-c','user.email=test@example.invalid',*args],cwd=source,
        env={**os.environ,'GIT_CONFIG_GLOBAL':'/dev/null','GIT_CONFIG_NOSYSTEM':'1'}).strip().decode()
def commit(value):
    (Path(source)/'asset').write_text(value)
    git('add','--all');git('commit','--quiet','-m',value)
    return git('rev-parse','HEAD')
git('init','-q','-b','dev')
first=commit('first')
master,slave=pty.openpty()
proc=subprocess.Popen([exe,'run'],stdin=slave,stdout=slave,stderr=slave)
os.close(slave)
def send(line): os.write(master,(line+'\n').encode())
def expect(marker):
    data=b''
    end=time.monotonic()+8
    while marker not in data:
        assert select.select([master],[],[],max(0,end-time.monotonic()))[0],data
        data+=os.read(master,4096)
    return data
def installed(): return json.loads(Path('state/deployment.json').read_text())['active']
try:
    install='install --git '+source+' --ref dev'
    send(install); assert first.encode() in expect(b'[y/N]')
    send('status');expect(b'ok\r\n')
    send('');expect(b'cancelled');assert not installed()
    send(install);expect(b'[y/N]');second=commit('second')
    send('yes');expect(b'ok\r\n')
    assert installed()['demo.app']['git']['commit']==first
    send('status');assert b'demo.app.worker Stopped' in expect(b'ok\r\n')
    send('upgrade demo.app');assert second.encode() in expect(b'[y/N]')
    send('n');expect(b'cancelled');assert installed()['demo.app']['git']['commit']==first
    send('upgrade demo.app');expect(b'[y/N]');send('y');expect(b'ok\r\n')
    assert installed()['demo.app']['git']['commit']==second
    send('uninstall demo.app');expect(b'ok\r\n');assert not installed()
    send(install);expect(b'[y/N]');send('stop');assert proc.wait(timeout=5)==0
    assert not installed() and not any(Path('packages').glob('*/*'))
finally:
    proc.kill();proc.wait();os.close(master)
"#, env!("CARGO_BIN_EXE_tenon"), src.path().to_str().unwrap()])
        .current_dir(root.path()).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
