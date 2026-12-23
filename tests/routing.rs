mod common;
use common::worker;
#[path = "common/cluster.rs"]
mod cluster;
use cluster::*;
use tenon_host::{discovery::Grants, lifecycle::State};
const PROVIDER: &str = r#"
send(id=1,result={})
send(id=1,method="tenon.ready",params={})
for line in sys.stdin:
 v=json.loads(line)
 if v.get("method")=="tenon.shutdown":break
 if v.get("method")!="tenon.invoke":continue
 p=v["params"]
 assert p["caller"]["module"]=="demo.minimal.c" and p["version"]=="1.2"
 if p["method"]=="slow":time.sleep(.12)
 if p["method"]=="hold":
  open("admitted","w").close()
  while not os.path.exists("release"):time.sleep(.005)
 send(id=v["id"],result=[init["params"]["module"]["id"],p["method"]])
"#;
const CONSUMER: &str = r#"
send(id=1,result={})
send(id=1,method="tenon.ready",params={})
def receive(i):
 while True:
  v=json.loads(input())
  if v.get("id")==i:return v
receive(1)
send(id=2,method="tenon.services",params={"service":"demo.x"})
bindings=receive(2)["result"]["bindings"]
assert len(bindings)==2
b=next(x for x in bindings if x["provider"]=="demo.minimal.q")["id"]
def call(i,method,binding=b,ms=2000):
 send(id=i,method="tenon.call",params=dict(binding=binding,method=method,arguments={},timeout_ms=ms))
 return receive(i)
assert call(3,"bad","untrusted")["error"]["code"]==-32002
assert call(4,"slow",ms=40)["error"]["data"]["execution"]=="unknown"
assert call(5,"fast")["result"]==["demo.minimal.q","fast"]
assert call(6,"hold")["result"]==["demo.minimal.q","hold"]
assert call(7,"again")["error"]["code"]==-32002
open("passed","w").close()
for line in sys.stdin:
 if json.loads(line).get("method")=="tenon.shutdown":break
"#;
#[tokio::test]
async fn selection_timeout_and_revocation() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let mut c = entry("c", "", "x");
    c.enabled = false;
    let mut h = host(
        p,
        vec![
            (entry("p", "x", ""), PROVIDER),
            (entry("q", "x", ""), PROVIDER),
            (c, CONSUMER),
        ],
    );
    until(&mut h, |h| {
        ["p", "q"].iter().all(|k| h.state(&id(k)) == State::Ready)
    })
    .await;
    h.set_enabled(&id("c"), true, false).unwrap();
    until(&mut h, |_| p.join("demo.minimal.q/admitted").exists()).await;
    h.authorize(&id("q"), Grants::default()).unwrap();
    std::fs::write(p.join("demo.minimal.q/release"), "").unwrap();
    until(&mut h, |_| p.join("demo.minimal.c/passed").exists()).await;
    h.shutdown().await;
}

#[tokio::test]
async fn expired_in_input_queue_is_never_invoked() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let provider = r#"
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
for line in sys.stdin:
 v=json.loads(line)
 if v.get('method')=='tenon.invoke':open('unexpected','w').close()
 if v.get('method')=='tenon.shutdown':send(id=v['id'],result={});break
"#;
    let consumer = r#"
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
input()
send(id=2,method='tenon.call',params=dict(binding=init['params']['dependencies'][0]['bindings'][0]['id'],method='test',arguments={},timeout_ms=30))
open('sent','w').close()
v=json.loads(input())
assert v['error']['code']==-32004 and v['error']['data']['execution']=='not_started'
open('expired','w').close()
for line in sys.stdin:
 v=json.loads(line)
 if v.get('method')=='tenon.shutdown':send(id=v['id'],result={});break
"#;
    let mut h = host(
        p,
        vec![
            (entry("p", "x", ""), provider),
            (entry("c", "", "x"), consumer),
        ],
    );
    until(&mut h, |h| h.state(&id("c")) == State::Ready).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !p.join("demo.minimal.c/sent").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    // 只延迟宿主分发，保持传输任务运行。
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    until(&mut h, |_| p.join("demo.minimal.c/expired").exists()).await;
    h.shutdown().await;
    assert!(!p.join("demo.minimal.p/unexpected").exists());
}

#[tokio::test]
async fn nested_calls_require_live_parents_and_inherit_depth_and_deadline() {
    let t = tempfile::tempdir().unwrap();
    let mut provider = entry("p", "x", "y");
    provider.module.requires[0].optional = true;
    let script = r#"
first=init['params']['module']['id'].endswith('.c')
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
next_id=2
waiting={}
def invoke(binding,depth,parent=None):
 global next_id
 params=dict(method='step',binding=binding,arguments={'depth':depth},timeout_ms=2000 if depth==1 else 30000)
 if parent is not None:params['parent_id']=parent
 send(id=next_id,method='tenon.call',params=params)
 waiting[next_id]=parent
 next_id+=1
binding=next((b['id'] for b in init['params']['dependencies'][0]['bindings']),None)
for line in sys.stdin:
 v=json.loads(line)
 if v.get('method')=='tenon.shutdown':send(id=v['id'],result={});break
 if v.get('method')=='tenon.services_changed':
  if v['params']['bindings']:binding=v['params']['bindings'][0]['id']
 elif v.get('method')=='tenon.invoke':
  assert 0<v['params']['timeout_ms']<=2000
  depth=v['params']['arguments']['depth']
  assert depth<=8
  invoke(binding,depth+1,v['id'])
 elif v.get('id')==1:
  if first:invoke(binding,1,9000)
 elif v['id'] in waiting:
  parent=waiting.pop(v['id'])
  if parent==9000:
   assert v['error']['code']==-32008
   invoke(binding,1)
  elif parent is not None:
   if 'error' in v:assert v['error']['code']==-32010 and first
   else:assert v['result']=='depth-rejected'
   send(id=parent,result='depth-rejected')
  else:
   assert first and v['result']=='depth-rejected'
   open('nested','w').close()
"#;
    let mut h = host(
        t.path(),
        vec![(provider, script), (entry("c", "y", "x"), script)],
    );
    until(&mut h, |_| t.path().join("demo.minimal.c/nested").exists()).await;
    h.shutdown().await;
}
