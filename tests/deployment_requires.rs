//! D40–44：从受信 TOML 导入到真实子进程的授权、发现与调用。
mod common;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tenon_host::manifest::{ManifestError, PackageManifest};

const GATEWAY: &str = "demo.gateway.main";
const SOURCE: &str = "[[additional_requires]]\nservice='demo.notes'\nversion='1.1'\n";
const OPT_IN: &str = "allow_additional_requires=true\n";
const ORIGINAL: &str = "[[modules.requires]]\nservice='demo.local'\nversion='1.0'\noptional=true\n";

fn manifest(name: &str, version: &str, fields: &str) -> String {
    format!(
        r#"manifest_version = 1
[package]
namespace = "demo"
id = "{name}"
version = "{version}"
[[modules]]
id = "main"
version = "1.0.0"
protocol = "1.0"
command = ["./worker"]
{fields}"#
    )
}

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tenon"));
    cmd.arg("--root").arg(root);
    cmd
}
fn invoke(root: &Path, args: &[&str], ok: bool) -> String {
    let r = cli(root).args(args).output().unwrap();
    assert_eq!(
        r.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    String::from_utf8(if ok { r.stdout } else { r.stderr }).unwrap()
}
fn install(root: &Path, name: &str, version: &str, fields: &str, script: &str, ok: bool) {
    let src = tempfile::tempdir().unwrap();
    common::worker(src.path(), script);
    fs::write(
        src.path().join("package.toml"),
        manifest(name, version, fields),
    )
    .unwrap();
    let path = src.path().to_str().unwrap();
    let command = if version == "1.0.0" {
        "install"
    } else {
        "upgrade"
    };
    invoke(root, &[command, path, "--yes"], ok);
}
fn apply(root: &Path, body: &str, ok: bool) -> String {
    let file = root.join("input.toml");
    fs::write(&file, body).unwrap();
    invoke(root, &["set-requires", GATEWAY, file.to_str().unwrap()], ok)
}
fn clean(root: &Path, name: &str) {
    invoke(
        root,
        &["uninstall", &format!("demo.{name}"), "--cascade"],
        true,
    );
}

#[test]
fn opt_in_is_per_module_and_never_changes_the_original() {
    let original: PackageManifest = manifest("gateway", "1.0.0", &format!("{OPT_IN}{ORIGINAL}"))
        .parse()
        .unwrap();
    let m = &original.modules()[0];
    let other: PackageManifest = manifest("other", "1.0.0", "").parse().unwrap();
    let item = ("demo.notes".parse().unwrap(), "1.1".parse().unwrap());
    let extra = std::slice::from_ref(&item);
    assert!(matches!(
        other.modules()[0].with_additional_requires(extra),
        Err(ManifestError::AdditionalRequiresDenied(_))
    ));
    let effective = m.with_additional_requires(extra).unwrap();
    assert_eq!(m.requires.len(), 1);
    assert_eq!(effective.requires.len(), 2);
    assert!(effective.requires[1].optional);
    assert_eq!(m.requires[0], effective.requires[0]);
    assert!(m.with_additional_requires(&[item.clone(), item]).is_err());
    assert!(
        manifest("gateway", "1.0.0", "allow_additional_requires='true'")
            .parse::<PackageManifest>()
            .is_err()
    );
}

#[test]
fn invalid_input_does_not_replace_the_last_valid_policy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    invoke(root, &["init"], true);
    install(
        root,
        "gateway",
        "1.0.0",
        &format!("{OPT_IN}{ORIGINAL}"),
        "",
        true,
    );
    invoke(root, &["grant", GATEWAY, "consume", "demo.notes"], false);
    apply(root, SOURCE, true);
    invoke(root, &["grant", GATEWAY, "consume", "demo.notes"], true);
    let state = root.join("state/deployment.json");
    let before = fs::read(&state).unwrap();
    for body in [
        String::new(),
        "extra=[]".to_owned(),
        "additional_requires=[['demo.notes','1.1']]".to_owned(),
        "additional_requires=[{service='demo.bad',version=1.1}]".to_owned(),
        format!("{SOURCE}{SOURCE}"),
        format!("{SOURCE}{}", SOURCE.replace("1.1", "2.0")),
        SOURCE.replace("demo.notes", "demo.local"),
        SOURCE.replace("demo.notes", "*"),
        SOURCE.replace("1.1", "01.2"),
        format!("{SOURCE}optional=false"),
        format!("{SOURCE}provider='demo.p.main'"),
        format!("{SOURCE}optional=true"),
        "x".repeat(1048577),
    ] {
        apply(root, &body, false);
        assert_eq!(fs::read(&state).unwrap(), before);
    }
    let status = invoke(root, &["status"], true);
    assert!(status.contains("demo.local 1.0 optional=true source=manifest granted=false"));
    assert!(status.contains("demo.notes 1.1 optional=true source=deployment granted=true"));
    clean(root, "gateway");
}

#[test]
fn explicit_replacement_upgrade_and_reinstallation_do_not_expand_grants() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    invoke(root, &["init"], true);
    install(root, "gateway", "1.0.0", "", "", true);
    let state = root.join("state/deployment.json");
    assert!(
        !fs::read_to_string(&state)
            .unwrap()
            .contains("additional_requires")
    );
    assert!(apply(root, SOURCE, false).contains("不允许"));
    let opt_in = format!("{OPT_IN}{ORIGINAL}");
    install(root, "gateway", "2.0.0", &opt_in, "", true);
    apply(root, SOURCE, true);
    for service in ["demo.local", "demo.notes"] {
        invoke(root, &["grant", GATEWAY, "consume", service], true);
    }
    apply(root, SOURCE, true);
    install(root, "gateway", "2.1.0", &opt_in, "", true);
    // 改动包内的固有需求，应当只移除对应授权，不动另一项部署补充。
    let updated = opt_in.replace("version='1.0'", "version='1.2'");
    install(root, "gateway", "2.2.0", &updated, "", true);
    let after = invoke(root, &["status"], true);
    assert!(after.contains("demo.local 1.2 optional=true source=manifest granted=false"));
    assert!(after.contains("demo.notes 1.1 optional=true source=deployment granted=true"));
    invoke(root, &["grant", GATEWAY, "consume", "demo.local"], true);
    let granted = invoke(root, &["status"], true);
    assert!(granted.contains("demo.notes 1.1 optional=true source=deployment granted=true"));
    install(root, "gateway", "3.0.0", "", "", false);
    install(
        root,
        "gateway",
        "3.0.0",
        &format!("{opt_in}{}", ORIGINAL.replace("demo.local", "demo.notes")),
        "",
        false,
    );
    assert_eq!(invoke(root, &["status"], true), granted);
    let changed = SOURCE.replace("1.1", "1.2");
    apply(root, &changed, true);
    let status = invoke(root, &["status"], true);
    assert!(status.contains("demo.notes 1.2 optional=true source=deployment granted=false"));
    assert!(status.contains("demo.local 1.2 optional=true source=manifest granted=true"));
    invoke(root, &["grant", GATEWAY, "consume", "demo.notes"], true);
    apply(root, "additional_requires=[]", true);
    assert!(!invoke(root, &["status"], true).contains("demo.notes"));
    apply(root, &changed, true);
    assert!(invoke(root, &["status"], true).contains("source=deployment granted=false"));
    invoke(root, &["grant", GATEWAY, "consume", "demo.notes"], true);
    clean(root, "gateway");
    install(root, "gateway", "1.0.0", OPT_IN, "", true);
    assert!(!invoke(root, &["status"], true).contains("demo.notes"));
    clean(root, "gateway");
}

const CONSUMER: &str = r#"
assert init['params']['config']=={}
[d]=init['params']['dependencies']
assert d==dict(service='demo.notes',version='1.1',bindings=[],revision=1)
def marker(name):open(os.path.join(init['params']['resources']['data'],name),'w').close()
def read():return json.loads(input())
def query(i):
 send(id=i,method='tenon.services',params={'service':'demo.notes'})
 return read()
def call(i,b):
 send(id=i,method='tenon.call',params=dict(binding=b,method='echo',arguments={}))
 return read()
def changed(n):
 v=read()
 assert v['method']=='tenon.services_changed' and len(v['params']['bindings'])==n
 return v['params']['bindings']
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
assert read()['id']==1
assert query(2)['error']['code']==-32003
marker('no-grant')
changed(0)
assert query(3)['result']['bindings']==[]
marker('authorized-empty')
[b]=changed(1)
assert b['provider']=='demo.left.main' and b['version']=='1.2'
assert call(4,b['id'])['result']=='demo.left.main'
marker('one')
both=changed(2)
assert b in both
other=next(x for x in both if x!=b)
assert call(5,other['id'])['result']=='demo.right.main'
marker('two')
changed(0)
assert query(6)['error']['code']==-32003
assert call(7,b['id'])['error']['code']==-32002
marker('revoked')
new=changed(2)
assert not {x['id'] for x in both}.intersection(x['id'] for x in new)
assert call(8,other['id'])['error']['code']==-32002
marker('regranted')
changed(1)
changed(0)
assert query(9)['result']['bindings']==[]
marker('empty-again')
v=read()
assert v['method']=='tenon.shutdown'
send(id=v['id'],result={})
"#;
const PROVIDER: &str = r#"
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
for line in sys.stdin:
 v=json.loads(line)
 if v.get('method')=='tenon.shutdown':send(id=v['id'],result={});break
 if v.get('method')=='tenon.invoke':
  assert v['params']['caller']['module']=='demo.gateway.main'
  send(id=v['id'],result=init['params']['module']['id'])
"#;

#[test]
fn static_declaration_dynamic_bindings_with_real_children() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    invoke(root, &["init"], true);
    install(root, "gateway", "1.0.0", OPT_IN, CONSUMER, true);
    apply(root, SOURCE, true);
    let data = root.join("data").join(GATEWAY);
    let file = root.join("input.toml");
    fs::write(&file, "additional_requires=[]").unwrap();
    invoke(root, &["enable", GATEWAY], true);
    for (name, version) in [
        ("left", "1.2"),
        ("right", "1.3"),
        ("wrong", "2.0"),
        ("low", "1.0"),
    ] {
        install(
            root,
            name,
            "1.0.0",
            &format!("[modules.provides]\n'demo.notes'=['{version}']"),
            PROVIDER,
            true,
        );
        let module = format!("demo.{name}.main");
        invoke(root, &["enable", &module], true);
        if matches!(name, "wrong" | "low") {
            invoke(root, &["grant", &module, "provide", "demo.notes"], true);
        }
    }
    let mut host = cli(root)
        .arg("run")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = host.stdin.take().unwrap();
    let mut wait = |name: &str| {
        let end = Instant::now() + Duration::from_secs(5);
        while !data.join(name).exists() {
            if Instant::now() >= end {
                let _ = host.kill();
                let _ = host.wait();
                panic!("missing {name}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait("no-grant");
    invoke(
        root,
        &["set-requires", GATEWAY, file.to_str().unwrap()],
        false,
    );
    for (command, marker) in [
        (
            "grant demo.gateway.main consume demo.notes",
            "authorized-empty",
        ),
        ("grant demo.left.main provide demo.notes", "one"),
        ("grant demo.right.main provide demo.notes", "two"),
        ("revoke demo.gateway.main consume demo.notes", "revoked"),
        ("grant demo.gateway.main consume demo.notes", "regranted"),
        (
            "revoke demo.left.main provide demo.notes\nrevoke demo.right.main provide demo.notes",
            "empty-again",
        ),
    ] {
        writeln!(input, "{command}").unwrap();
        wait(marker);
    }
    writeln!(input, "stop").unwrap();
    assert!(host.wait().unwrap().success());
    for name in ["gateway", "left", "right", "low", "wrong"] {
        clean(root, name);
    }
}

#[test]
fn replacement_is_private_to_the_named_consumer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    invoke(root, &["init"], true);
    for name in ["gateway", "other"] {
        install(root, name, "1.0.0", OPT_IN, "", true);
    }
    apply(root, SOURCE, true);
    let other = "demo.other.main";
    invoke(root, &["grant", other, "consume", "demo.notes"], false);
    let file = root.join("other.toml");
    fs::write(&file, SOURCE.replace("1.1", "2.0")).unwrap();
    invoke(root, &["set-requires", other, file.to_str().unwrap()], true);
    invoke(root, &["grant", other, "consume", "demo.notes"], true);
    let status = invoke(root, &["status"], true);
    assert!(status.contains(
        "demo.gateway.main requires demo.notes 1.1 optional=true source=deployment granted=false"
    ));
    assert!(status.contains(
        "demo.other.main requires demo.notes 2.0 optional=true source=deployment granted=true"
    ));
    apply(root, "additional_requires=[]", true);
    let status = invoke(root, &["status"], true);
    assert!(status.contains(
        "demo.other.main requires demo.notes 2.0 optional=true source=deployment granted=true"
    ));
    assert!(!status.contains("demo.gateway.main requires"));
    for name in ["gateway", "other"] {
        clean(root, name);
    }
}

#[test]
fn preflight_accounts_for_the_whole_initialize_frame() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    invoke(root, &["init"], true);
    install(root, "gateway", "1.0.0", OPT_IN, "", true);
    let state = root.join("state/deployment.json");
    let before = fs::read(&state).unwrap();
    fs::write(
        root.join("config/demo.gateway.main.toml"),
        format!("x='{}'", "a".repeat(1024 * 1024 - 4096)),
    )
    .unwrap();
    let extra = (0..100)
        .map(|n| SOURCE.replace("demo.notes", &format!("demo.notes{n}")))
        .collect::<String>();
    let error = apply(root, &extra, false);
    assert!(error.contains("frame exceeds"), "{error}");
    assert_eq!(fs::read(state).unwrap(), before);
    apply(root, SOURCE, true);
    clean(root, "gateway");
}
