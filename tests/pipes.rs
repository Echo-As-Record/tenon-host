//! 独立协议夹具、SDK 和无 SDK 示例都运行在真实 Host 的隔离根中。
mod common;
use common::worker;
#[path = "common/cluster.rs"]
mod cluster;
use cluster::*;
use std::{fs, path::Path, time::Duration};
use tenon_host::{
    discovery::{Entry, Grants},
    host::Host,
    lifecycle::{Shutdown, State},
};

fn capable(name: &str, offer: &str, need: &str) -> Entry {
    let mut e = entry(name, offer, need);
    e.module.pipe = true;
    e
}
const SETUP: &str = r#"
import socket, select, array, fcntl, traceback
from pathlib import Path
channel = init['params'].get('pipe')
if channel:
    assert channel['version']=='1.0' and channel['fd']>2
    link=socket.socket(fileno=channel['fd'])
    link.set_inheritable(False)
    link.settimeout(2)
number=0
def call(operation,**params):
    global number
    number+=1
    send(id=number,method='tenon.'+operation,params=params)
    while True:
        r=json.loads(input())
        if 'method' not in r:
            assert r['id']==number
            return r
        assert r['method']=='tenon.services_changed'
def endpoint(response, writing):
    assert 'result' in response, response
    tag,anc,flags,_=link.recvmsg(8,socket.CMSG_SPACE(4),socket.MSG_CMSG_CLOEXEC)
    assert not flags & (socket.MSG_CTRUNC | socket.MSG_TRUNC)
    assert tag==response['id'].to_bytes(8,'big')
    ((level,kind,data),)=anc
    assert (level,kind)==(socket.SOL_SOCKET,socket.SCM_RIGHTS)
    (fd,)=array.array('i', data)
    assert not os.get_inheritable(fd) and not os.get_blocking(fd)
    assert fcntl.fcntl(fd,fcntl.F_GETFL)&os.O_ACCMODE == (os.O_WRONLY if writing else os.O_RDONLY)
    return response['result']['pipe_id'],fd
def create(direction='receive'):
    return endpoint(call('pipe.create',binding=b,direction=direction),direction=='send')
def invalid(r,code=-32002):
    assert r['error']['code']==code and r['error']['data']['execution']=='not_started',r
def wait(path):
    while not Path(path).exists(): time.sleep(.005)
def run():
    global b
    send(id=1,result={})
    if channel:
        invalid(call('pipe.accept',pipe_id='too-early'),-32008)
    assert call('ready')['result']=={}
    deps=init['params']['dependencies']
    if deps:b=deps[0]['bindings'][0]['id']
"#;
const STOP: &str = r#"
    Path('done').touch()
    for line in sys.stdin:
        m=json.loads(line)
        if m.get('method')=='tenon.shutdown':
            send(id=m['id'],result={})
            break
try:
    run()
except Exception:
    Path('failure').write_text(traceback.format_exc())
    raise
"#;
fn script(body: &str) -> String {
    format!("{SETUP}\n{body}\n{STOP}")
}
async fn marker(h: &mut Host, root: &Path, path: &str) {
    until(h, |_| {
        for name in ["p", "c", "q"] {
            if let Ok(s) = fs::read_to_string(root.join(id(name).as_str()).join("failure")) {
                panic!("{name}: {s}");
            }
        }
        root.join(format!("demo.minimal.{path}")).exists()
    })
    .await;
}

#[tokio::test]
async fn one_shot_bound_to_the_original_consumer_provider_and_direction() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let consumer = script(
        r#"
    invalid(call('pipe.create',binding='nonexistent',direction='send'))
    invalid(call('pipe.create',binding=b,direction='duplex'),-32602)
    invalid(call('pipe.create',binding=b,direction='send',caller='x'),-32602)
    key,fd=create('send')
    invalid(call('pipe.accept',pipe_id=key))
    Path('key').write_text(key)
    Path('published').touch()
    wait('../demo.minimal.p/received')
    invalid(call('pipe.cancel',pipe_id=key))
    os.write(fd,b'synthetic')
    os.close(fd)
"#,
    );
    let other = script(
        r#"
    wait('../demo.minimal.c/published')
    key=Path('../demo.minimal.c/key').read_text()
    invalid(call('pipe.accept',pipe_id=key))
    invalid(call('pipe.cancel',pipe_id=key))
"#,
    );
    let provider = script(
        r#"
    wait('../demo.minimal.q/done')
    key=Path('../demo.minimal.c/key').read_text()
    invalid(call('pipe.cancel',pipe_id=key))
    r=call('pipe.accept',pipe_id=key)
    accepted,fd=endpoint(r,False)
    assert accepted==key and r['result']['direction']=='send'
    assert r['result']['caller']['module']=='demo.minimal.c'
    assert r['result']['service']=='demo.x' and r['result']['version']=='1.2'
    invalid(call('pipe.accept',pipe_id=key))
    Path('received').touch()
    os.set_blocking(fd,True)
    with os.fdopen(fd,'rb') as f:assert f.read()==b'synthetic'
"#,
    );
    let mut h = host(
        root,
        vec![
            (capable("p", "x", ""), &provider),
            (capable("c", "", "x"), &consumer),
            (capable("q", "y", ""), &other),
        ],
    );
    marker(&mut h, root, "p/done").await;
    h.shutdown().await;
    for k in ["p", "c", "q"] {
        assert_eq!(h.last_shutdown(&id(k)), Some(Shutdown::Graceful));
    }
}

#[tokio::test]
async fn old_peers_keep_stdio_and_cannot_create_pipes() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let old = script(
        r#"
    assert channel is None
    invalid(call('pipe.accept',pipe_id='none'),-32008)
    for line in sys.stdin:
        m=json.loads(line)
        if m.get('method')=='tenon.invoke':
            send(id=m['id'],result=42)
            break
"#,
    );
    let consumer = script(
        r#"
    invalid(call('pipe.create',binding=b,direction='send'),-32008)
    assert call('call',binding=b,method='normal',arguments={})['result']==42
"#,
    );
    let mut h = host(
        root,
        vec![
            (entry("p", "x", ""), &old),
            (capable("c", "", "x"), &consumer),
        ],
    );
    marker(&mut h, root, "c/done").await;
    h.shutdown().await;
}

#[tokio::test]
async fn cancel_releases_quota_and_outstanding_descriptors() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let consumer = script(
        r#"
    before=len(os.listdir('/proc/self/fd'))
    pending=[create() for i in range(16)]
    invalid(call('pipe.create',binding=b,direction='receive'),-32006)
    for key,fd in pending:
        assert call('pipe.cancel',pipe_id=key)['result']=={}
        assert os.read(fd,1)==b''
        os.close(fd)
    invalid(call('pipe.cancel',pipe_id=key))
    key,fd=create()
    assert call('pipe.cancel',pipe_id=key)['result']=={}
    assert os.read(fd,1)==b''
    os.close(fd)
    assert len(os.listdir('/proc/self/fd'))==before
"#,
    );
    let mut h = host(
        root,
        vec![
            (capable("p", "x", ""), &script("")),
            (capable("c", "", "x"), &consumer),
        ],
    );
    marker(&mut h, root, "c/done").await;
    h.shutdown().await;
}

#[tokio::test]
async fn revoke_even_briefly_invalidates_pending_but_not_delivered() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let mut source = capable("c", "", "x");
    source.module.requires[0].optional = true;
    source.enabled = false;
    let consumer = script(
        r#"
    sent,reader=create()
    pending,tmp=create()
    Path('keys').write_text(sent+' '+pending)
    Path('offered').touch()
    wait('revoked')
    assert os.read(tmp,1)==b''
    os.close(tmp)
    invalid(call('pipe.create',binding=b,direction='send'))
    os.set_blocking(reader,True)
    with os.fdopen(reader,'rb') as f:assert f.read()==b'old'
"#,
    );
    let provider = script(
        r#"
    wait('../demo.minimal.c/offered')
    sent,pending=Path('../demo.minimal.c/keys').read_text().split()
    _,writer=endpoint(call('pipe.accept',pipe_id=sent),True)
    Path('ready').touch()
    wait('../demo.minimal.c/revoked')
    invalid(call('pipe.accept',pipe_id=pending))
    os.write(writer,b'old')
    os.close(writer)
"#,
    );
    let mut h = host(
        root,
        vec![(capable("p", "x", ""), &provider), (source, &consumer)],
    );
    until(&mut h, |h| h.state(&id("p")) == State::Ready).await;
    h.set_enabled(&id("c"), true, false).unwrap();
    marker(&mut h, root, "p/ready").await;
    let grants = h.catalog()[&id("c")].grants.clone();
    h.authorize(&id("c"), Grants::default()).unwrap();
    h.authorize(&id("c"), grants).unwrap();
    fs::write(root.join("demo.minimal.c/revoked"), "").unwrap();
    marker(&mut h, root, "c/done").await;
    h.shutdown().await;
}

#[tokio::test]
async fn pending_expires_without_any_rpc_traffic() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let consumer = script(
        r#"
    key,reader=create()
    Path('waiting').touch()
    assert select.select([reader],[],[],15)[0] and os.read(reader,1)==b''
    os.close(reader)
    invalid(call('pipe.cancel',pipe_id=key))
"#,
    );
    let mut h = host(
        root,
        vec![
            (capable("p", "x", ""), &script("")),
            (capable("c", "", "x"), &consumer),
        ],
    );
    marker(&mut h, root, "c/waiting").await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    marker(&mut h, root, "c/done").await;
    h.shutdown().await;
}

#[tokio::test]
async fn sdk_overlaps_both_directions_with_regular_rpc() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let mut h = host(
        root,
        vec![(capable("p", "x", ""), ""), (capable("c", "", "x"), "")],
    );
    h.grace = Duration::from_secs(2);
    for name in ["c", "p"] {
        let dir = root.join(id(name).as_str());
        fs::create_dir(dir.join("tenon_sdk")).unwrap();
        for file in ["__init__.py", "_pipe.py"] {
            fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("sdk/python/tenon_sdk")
                    .join(file),
                dir.join("tenon_sdk").join(file),
            )
            .unwrap();
        }
        fs::write(dir.join("worker"), include_bytes!("fixtures/sdk_pipe.py")).unwrap();
    }
    marker(&mut h, root, "c/verified").await;
    h.shutdown().await;
    for k in ["c", "p"] {
        assert_eq!(h.last_shutdown(&id(k)), Some(Shutdown::Graceful));
    }
}

#[tokio::test]
async fn crashed_provider_cannot_reclaim_old_offer_after_restart() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let mut source = capable("c", "", "x");
    source.module.requires[0].optional = true;
    source.enabled = false;
    let consumer = script(
        r#"
    key,reader=create()
    Path('key').write_text(key)
    Path('published').touch()
    assert select.select([reader],[],[],3)[0] and os.read(reader,1)==b''
    os.close(reader)
"#,
    );
    let provider = script(
        r#"
    wait('../demo.minimal.c/published')
    if not Path('first').exists():
        Path('first').touch()
        os._exit(2)
    invalid(call('pipe.accept',pipe_id=Path('../demo.minimal.c/key').read_text()))
"#,
    );
    let mut h = host(
        root,
        vec![(capable("p", "x", ""), &provider), (source, &consumer)],
    );
    until(&mut h, |h| h.state(&id("p")) == State::Ready).await;
    let old = h.instance(&id("p")).unwrap().to_string();
    h.set_enabled(&id("c"), true, false).unwrap();
    marker(&mut h, root, "c/done").await;
    marker(&mut h, root, "p/done").await;
    assert_ne!(Some(old.as_str()), h.instance(&id("p")));
    h.shutdown().await;
}

#[tokio::test]
async fn creator_exit_drops_unclaimed_end_and_rejects_late_accept() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let consumer = script(
        r#"
    key,writer=create('send')
    Path('key').write_text(key)
    os._exit(3)
"#,
    );
    let provider = script(
        r#"
    wait('try')
    invalid(call('pipe.accept',pipe_id=Path('../demo.minimal.c/key').read_text()))
"#,
    );
    let mut h = host(
        root,
        vec![
            (capable("p", "x", ""), &provider),
            (capable("c", "", "x"), &consumer),
        ],
    );
    until(&mut h, |h| {
        root.join("demo.minimal.c/key").exists() && h.instance(&id("c")).is_none()
    })
    .await;
    fs::write(root.join("demo.minimal.p/try"), "").unwrap();
    marker(&mut h, root, "p/done").await;
    h.shutdown().await;
}

#[tokio::test]
async fn documented_no_sdk_package_transfers_more_than_a_frame() {
    use tenon_host::{deployment::Root, manifest::PackageManifest};
    let t = tempfile::tempdir().unwrap();
    let root = Root::open(t.path()).unwrap();
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/pipe");
    let manifest = PackageManifest::read_from(&package).unwrap();
    let mut catalog = std::collections::BTreeMap::new();
    let mut paths = std::collections::BTreeMap::new();
    for module in manifest.modules() {
        root.initialize_data(module).unwrap();
        let grants = Grants {
            provide: module.provides.keys().cloned().collect(),
            consume: module.requires.iter().map(|r| r.service.clone()).collect(),
        };
        paths.insert(module.id.clone(), package.clone());
        catalog.insert(
            module.id.clone(),
            Entry {
                module: module.clone(),
                enabled: true,
                grants,
            },
        );
    }
    let mut host = Host::new(root, catalog, paths).unwrap();
    let result = t.path().join("data/demo.pipe.client/received.txt");
    until(&mut host, |_| result.exists()).await;
    host.shutdown().await;
    use sha2::{Digest, Sha256};
    let block: Vec<_> = (0u8..=255).collect();
    let expected = Sha256::digest(block.repeat(8192));
    assert_eq!(
        fs::read_to_string(result).unwrap(),
        format!("2097152 {expected:x}\n")
    );
    for module in manifest.modules() {
        assert_eq!(host.last_shutdown(&module.id), Some(Shutdown::Graceful));
    }
}

#[tokio::test]
async fn broken_descriptor_channel_does_not_break_stdio() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let consumer = script(
        r#"
    link.close()
    invalid(call('pipe.create',binding=b,direction='send'),-32006)
    assert call('services',service='demo.x')['result']['bindings'][0]['id']==b
"#,
    );
    let mut h = host(
        root,
        vec![
            (capable("p", "x", ""), &script("")),
            (capable("c", "", "x"), &consumer),
        ],
    );
    marker(&mut h, root, "c/done").await;
    h.shutdown().await;
}
