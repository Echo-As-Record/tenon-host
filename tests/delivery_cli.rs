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

fn rejected(p: &Path, args: &[&str]) -> String {
    let before = state(p);
    let output = cli(p).args(args).output().unwrap();
    assert!(!output.status.success(), "{args:?}");
    assert_eq!(state(p), before, "{args:?}");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn minor_changes_retain_grants_but_recheck_compatibility_and_show_new_peers() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    ok(p, &["init"]);
    let host = |versions: &str| {
        source(
            "core",
            &format!("\n[modules.provides]\n'demo.context'=[{versions}]\n"),
        )
    };
    let app = |version: &str, optional: bool| {
        source(
            "records",
            &format!(
                "\n[[modules.requires]]\nservice='demo.context'\nversion='{version}'\noptional={optional}\n"
            ),
        )
    };
    let core = host("'3.2','1.1'");
    let records = app("3.3", true);
    for src in [&core, &records] {
        ok(
            p,
            &["install", src.path().to_str().unwrap(), "--yes", "--enable"],
        );
    }
    ok(p, &["grant", "demo.core.worker", "provide", "demo.context"]);
    ok(
        p,
        &["grant", "demo.records.worker", "consume", "demo.context"],
    );
    let change =
        |src: tempfile::TempDir| ok(p, &["upgrade", src.path().to_str().unwrap(), "--yes"]);
    let plan = change(host("'1.0','3.3'"));
    assert!(plan.contains("retain demo.core.worker provide demo.context"));
    assert!(
        plan.contains("additional match: demo.records.worker -> demo.core.worker (demo.context)")
    );
    assert!(change(app("3.2", false)).contains("retain demo.records.worker consume demo.context"));
    let down = host("'3.1','1.0'");
    let err = rejected(
        p,
        &[
            "upgrade",
            down.path().to_str().unwrap(),
            "--grant-all",
            "--yes",
        ],
    );
    for needle in [
        "demo.records.worker",
        "demo.context 3.2",
        "demo.core.worker",
        "version mismatch",
        "No changes applied",
    ] {
        assert!(err.contains(needle), "{err}");
    }
    change(app("3.1", true));
    assert!(change(down).contains("retain demo.core.worker provide demo.context"));
    // 增加和移除支持的主版本都不能继承。可选项可以保持无许可。
    assert!(change(host("'3.2'")).contains("revoke demo.core.worker provide demo.context"));
    ok(p, &["grant", "demo.core.worker", "provide", "demo.context"]);
    assert!(change(host("'3.2','4.0'")).contains("revoke demo.core.worker provide demo.context"));
    assert!(change(app("4.0", true)).contains("revoke demo.records.worker consume demo.context"));
    for name in ["demo.records", "demo.core"] {
        ok(p, &["uninstall", name]);
    }
}

#[test]
fn upgrade_exact_grants_only_publish_with_a_valid_candidate() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    ok(p, &["init"]);
    let search = source(
        "search",
        "\n[modules.provides]\n'demo.lookup'=['1.1']\n'demo.private'=['1.0']\n",
    );
    let app = source("app", "");
    for src in [&search, &app] {
        ok(
            p,
            &["install", src.path().to_str().unwrap(), "--yes", "--enable"],
        );
    }
    let next = source(
        "app",
        "\n[[modules.requires]]\nservice='demo.lookup'\nversion='1.0'\n",
    );
    let path = next.path().to_str().unwrap();
    let consume = ["--grant", "demo.app.worker", "consume", "demo.lookup"];
    let provide = ["--grant", "demo.search.worker", "provide", "demo.lookup"];
    let args = ["upgrade", path, "--yes"];
    let err = rejected(p, &args);
    assert!(
        err.contains("--grant demo.app.worker consume demo.lookup"),
        "{err}"
    );
    assert!(
        err.contains("demo.search.worker provide demo.lookup"),
        "{err}"
    );
    for extra in [
        &consume[..],
        &provide,
        &["--grant", "demo.search.worker", "provide", "demo.private"],
        &["--grant", "demo.app.worker", "provide", "demo.lookup"],
        &["--grant", "missing.app.worker", "consume", "demo.lookup"],
        &["--grant", "demo.app.worker", "invalid", "demo.lookup"],
        &["--grant", "demo.app.worker"],
        &["--grant-all"],
    ] {
        // 即使有效的两端授权也一起传入，无关、重复或不完整的参数必须使整次事务失败。
        rejected(p, &[&args[..], &consume, &provide, extra].concat());
    }
    rejected(p, &[&args[..], &consume].concat());
    rejected(p, &[&args[..], &provide].concat());
    rejected(p, &[&args[..], &["--grant-all"], &consume].concat());
    let grant = [&args[..], &consume, &provide].concat();
    let config = p.join("config/demo.app.worker.toml");
    fs::write(&config, "broken=").unwrap();
    assert!(rejected(p, &grant).contains("invalid deployment TOML"));
    fs::write(&config, "").unwrap();
    let plan = ok(p, &grant);
    assert!(plan.contains("additional match: demo.app.worker -> demo.search.worker"));
    let current = state(p);
    assert!(current["pending"].is_null());
    assert_eq!(
        current["active"]["demo.app"]["modules"]["demo.app.worker"]["consume"],
        serde_json::json!(["demo.lookup"])
    );
    assert_eq!(
        current["active"]["demo.search"]["modules"]["demo.search.worker"]["provide"],
        serde_json::json!(["demo.lookup"])
    );
    assert!(
        rejected(
            p,
            &[&["upgrade", "demo.app", "--yes"][..], &consume].concat()
        )
        .contains("unchanged")
    );
    for name in ["demo.app", "demo.search"] {
        ok(p, &["uninstall", name]);
    }
}

#[test]
fn upgrade_bulk_expands_only_changed_compatible_declarations() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    ok(p, &["init"]);
    let host = source(
        "engine",
        "\n[modules.provides]\n'demo.old'=['1.0']\n'demo.new'=['2.1']\n'demo.other'=['1.0']\n",
    );
    let old = "\n[[modules.requires]]\nservice='demo.old'\nversion='1.0'\noptional=true\n";
    let app = source("app", old);
    for src in [&host, &app] {
        ok(
            p,
            &[
                "install",
                src.path().to_str().unwrap(),
                "--yes",
                "--grant-all",
            ],
        );
    }
    ok(p, &["revoke", "demo.app.worker", "consume", "demo.old"]);
    let next = source(
        "app",
        &format!(
            "{old}\n[[modules.requires]]\nservice='demo.new'\nversion='2.0'\noptional=true\n[[modules.requires]]\nservice='demo.other'\nversion='2.0'\noptional=true\n"
        ),
    );
    let plan = ok(
        p,
        &[
            "upgrade",
            next.path().to_str().unwrap(),
            "--grant-all",
            "--yes",
        ],
    );
    assert!(plan.contains("grant demo.engine.worker provide demo.new"));
    assert!(
        plan.contains(
            "additional match: demo.app.worker -> demo.engine.worker (demo.new) [disabled]"
        )
    );
    let active = &state(p)["active"];
    assert_eq!(
        active["demo.app"]["modules"]["demo.app.worker"]["consume"],
        serde_json::json!(["demo.new"])
    );
    assert_eq!(
        active["demo.engine"]["modules"]["demo.engine.worker"]["provide"],
        serde_json::json!(["demo.new", "demo.old"])
    );
    assert_eq!(
        active["demo.app"]["modules"]["demo.app.worker"]["enabled"],
        false
    );
    for name in ["demo.app", "demo.engine"] {
        ok(p, &["uninstall", name]);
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

#[test]
fn tty_upgrade_approves_only_selected_grants_and_reviewed_interruptions() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    ok(p, &["init"]);
    let a = source("alpha", "\n[modules.provides]\n'demo.context'=['3.2']\n");
    let b = source("beta", "\n[modules.provides]\n'demo.context'=['3.2']\n");
    let app = source("reader", "");
    let search = source("search", "\n[modules.provides]\n'demo.search'=['1.0']\n");
    for src in [&a, &b, &app, &search] {
        ok(
            p,
            &["install", src.path().to_str().unwrap(), "--yes", "--enable"],
        );
    }
    let result = Command::new("/usr/bin/python3")
        .args(["-IB", "-c", r#"
import json,os,pty,select,subprocess,sys,time
from pathlib import Path
exe,provider,app=sys.argv[1:]
class Tty:
    def __init__(self,*args):
        self.fd,slave=pty.openpty()
        self.proc=subprocess.Popen([exe,*args],stdin=slave,stdout=slave,stderr=slave)
        os.close(slave)
    def send(self,s): os.write(self.fd,(s+'\n').encode())
    def expect(self,marker):
        data=b'';end=time.monotonic()+8
        while marker not in data:
            assert select.select([self.fd],[],[],max(0,end-time.monotonic()))[0],data
            data+=os.read(self.fd,4096)
        return data
    def close(self):
        self.proc.kill();self.proc.wait();os.close(self.fd)
def state(): return json.loads(Path('state/deployment.json').read_text())
def policy(name):return state()['active']['demo.'+name]['modules']['demo.'+name+'.worker']
manifest=Path(app)/'package.toml'
base=manifest.read_text()
manifest.write_text(base+"\n[[modules.requires]]\nservice='demo.context'\nversion='3.2'\n")
original=state()
# 多个提供者时不能默认挑选，选择后也不得早于最终确认写入任何一端。
for choice in ('','9','2'):
    c=Tty('upgrade','demo.reader')
    try:
        menu=c.expect(b'Enter cancels')
        assert b'1. compatible provider(s): demo.alpha.worker' in menu and b'2. compatible provider(s): demo.beta.worker' in menu,menu
        c.send(choice)
        if choice=='2':
            plan=c.expect(b'[y/N]')
            assert b'grant demo.beta.worker provide demo.context' in plan and b'grant demo.alpha' not in plan,plan
            assert state()==original
            c.send('n')
        assert c.proc.wait(timeout=6)!=0 and state()==original
    finally: c.close()
# 在线控制台使用同一输入读者；提示期间只读命令可用，拒绝并发写入。
c=Tty('run')
def ready(name):
    end=time.monotonic()+6
    while True:
        c.send('status');text=c.expect(b'ok\r\n')
        if ('demo.'+name+'.worker Ready').encode() in text: return
        assert time.monotonic()<end,text
        time.sleep(.02)
try:
    for name in ['reader','alpha','beta']:ready(name)
    c.send('upgrade demo.reader');c.expect(b'Enter cancels')
    c.send('status --verbose');c.expect(b'ok\r\n')
    c.send('disable demo.alpha.worker');c.expect(b'deployment in progress')
    c.send('1');plan=c.expect(b'[y/N]');assert b'grant demo.alpha.worker provide demo.context' in plan,plan
    assert state()==original
    c.send('y');c.expect(b'ok\r\n');ready('reader')
    assert policy('reader')['consume']==['demo.context'] and policy('alpha')['provide']==['demo.context'] and not policy('beta')['provide']
    # 临时中断在最终确认中列出；取消不能切换，确认后也不能重新读取已变化的源。
    old=state();engine=Path(provider)/'package.toml'
    engine.write_text(engine.read_text().replace('3.2','3.3'))
    for answer in ('n','y'):
        c.send('upgrade demo.alpha');plan=c.expect(b'[y/N]')
        assert b'retain demo.alpha.worker provide demo.context' in plan,plan
        assert b'affected consumer: demo.reader.worker' in plan and b'temporary interruptions' in plan,plan
        if answer=='y':engine.write_text('bad=')
        c.send(answer)
        if answer=='n':
            c.expect(b'cancelled');assert state()==old;ready('reader')
        else:
            c.expect(b'ok\r\n');ready('reader')
    manifest.write_text(manifest.read_text().replace('3.2','3.3'))
    c.send('upgrade demo.reader');plan=c.expect(b'[y/N]')
    assert b'retain demo.reader.worker consume demo.context' in plan,plan
    c.send('y');c.expect(b'ok\r\n');ready('reader')
    assert not state()['pending']
    # 只有一个提供者符合新必要需求，需要单独的授权同意和最终同意。
    manifest.write_text(manifest.read_text()+"\n[[modules.requires]]\nservice='demo.search'\nversion='1.0'\n")
    c.send('stop');assert c.proc.wait(timeout=5)==0
finally:c.close()
for answer in ('n','y'):
    before=state()
    c=Tty('upgrade','demo.reader')
    try:
        for prompt in (b'Include these permissions', b'Confirm storage compatibility'):
            data=c.expect(b'[y/N]')
            assert prompt in data and b'grant demo.search.worker provide demo.search' in data,data
            assert state()==before
            c.send(answer)
            if answer=='n':break
        assert (c.proc.wait(timeout=8)==0)==(answer=='y')
        assert (state()==before)==(answer=='n')
    finally:c.close()
"#, env!("CARGO_BIN_EXE_tenon"), a.path().to_str().unwrap(), app.path().to_str().unwrap()])
        .current_dir(p).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for name in ["demo.reader", "demo.alpha", "demo.beta", "demo.search"] {
        ok(p, &["uninstall", name]);
    }
}

#[test]
fn upgrade_can_explicitly_repair_a_missing_peer_but_yes_alone_cannot() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    ok(p, &["init"]);
    let host = source("core", "\n[modules.provides]\n'demo.context'=['3.3']\n");
    let app = source(
        "records",
        "\n[[modules.requires]]\nservice='demo.context'\nversion='3.2'\n",
    );
    for src in [&host, &app] {
        ok(
            p,
            &[
                "install",
                src.path().to_str().unwrap(),
                "--yes",
                "--enable",
                "--grant-all",
            ],
        );
    }
    ok(
        p,
        &["revoke", "demo.core.worker", "provide", "demo.context"],
    );
    let manifest = app.path().join("package.toml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest).unwrap().replace("3.2", "3.3"),
    )
    .unwrap();
    let err = rejected(p, &["upgrade", "demo.records", "--yes"]);
    assert!(
        err.contains("--grant demo.core.worker provide demo.context"),
        "{err}"
    );
    let plan = ok(
        p,
        &[
            "upgrade",
            "demo.records",
            "--yes",
            "--grant",
            "demo.core.worker",
            "provide",
            "demo.context",
        ],
    );
    assert!(plan.contains("retain demo.records.worker consume demo.context"));
    assert!(plan.contains("grant demo.core.worker provide demo.context"));
    assert!(!ok(p, &["status"]).contains("waiting"));
    for name in ["demo.records", "demo.core"] {
        ok(p, &["uninstall", name]);
    }
}

#[test]
fn major_change_needs_reauthorization_even_when_both_ends_move_together() {
    let root = tempfile::tempdir().unwrap();
    let p = root.path();
    ok(p, &["init"]);
    let pkg = source(
        "pair",
        r#"
[modules.provides]
"demo.context" = ["1.0"]
[[modules]]
id = "reader"
version = "1.0.0"
protocol = "1.0"
command = ["./worker"]
[[modules.requires]]
service = "demo.context"
version = "1.0"
"#,
    );
    ok(
        p,
        &[
            "install",
            pkg.path().to_str().unwrap(),
            "--yes",
            "--enable",
            "--grant-all",
        ],
    );
    let f = pkg.path().join("package.toml");
    let manifest = fs::read_to_string(&f).unwrap();
    fs::write(
        &f,
        manifest
            .replace("[\"1.0\"]", "[\"2.0\"]")
            .replace("version = \"1.0\"", "version = \"2.0\""),
    )
    .unwrap();
    let err = rejected(p, &["upgrade", "demo.pair", "--yes"]);
    assert!(
        err.contains("--grant demo.pair.worker provide demo.context")
            && err.contains("--grant demo.pair.reader consume demo.context"),
        "{err}"
    );
    let plan = ok(p, &["upgrade", "demo.pair", "--yes", "--grant-all"]);
    assert!(plan.contains("reauthorize demo.pair.reader consume demo.context"));
    assert!(plan.contains("reauthorize demo.pair.worker provide demo.context"));
    assert!(plan.contains("additional match: demo.pair.reader -> demo.pair.worker"));
    assert!(!ok(p, &["status"]).contains("waiting"));
    ok(p, &["uninstall", "demo.pair"]);
}
