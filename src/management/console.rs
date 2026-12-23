use super::*;
use crate::lifecycle::State;
use std::{
    io::{BufRead, Read},
    time::Duration,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::mpsc,
    time::{Instant, sleep},
};

fn commands() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(8);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = String::new();
            match input.by_ref().take(4097).read_line(&mut line) {
                Ok(1..=4096) => {
                    if tx.blocking_send(line).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    });
    rx
}
fn control(host: &mut Host, root: &Path, state: &mut StateFile, line: &str) -> io::Result<bool> {
    let args: Vec<_> = line.split_whitespace().collect();
    match args.as_slice() {
        ["stop"] => return Ok(true),
        ["status"] => {
            for id in host.catalog().keys() {
                println!(
                    "{id} {:?} {:?} shutdown={:?}",
                    host.state(id),
                    host.fault(id),
                    host.last_shutdown(id)
                );
            }
            return Ok(false);
        }
        _ => (),
    }
    let mut next = StateFile {
        format: 1,
        active: state.active.clone(),
        pending: None,
        garbage: vec![],
    };
    let id = next.change(&args)?;
    let (new, _) = next.deployment(root)?;
    let toggle = matches!(args[0], "enable" | "disable");
    if toggle {
        if args[0] == "disable" && args.len() == 2 {
            protect(host.catalog(), &new)?;
        }
        host.check_enabled(&id, new[&id].enabled, args.len() == 3)?;
    }
    // 同一串行事件内保存后再生效。持久化或发布失败（包括 rename 后的 fsync）
    // 都不能按普通输入错误继续运行，必须停止宿主并从磁盘重新核对。
    storage::save(root, &next).map_err(io::Error::other)?;
    if toggle {
        host.set_enabled(&id, new[&id].enabled, args.len() == 3)
    } else {
        host.authorize(&id, new[&id].grants.clone())
    }
    .map_err(io::Error::other)?;
    *state = next;
    Ok(false)
}

// 允许依赖链分批就绪。每个相关模块只有首次 Ready 能为下一层争取启动时间。
struct Verification {
    seen: BTreeSet<ModuleId>,
    interval: Duration,
    end: Instant,
}
impl Verification {
    fn new(interval: Duration, now: Instant) -> Self {
        Self {
            seen: BTreeSet::new(),
            interval,
            end: now + interval,
        }
    }
    fn observe(&mut self, id: &ModuleId, now: Instant) {
        if self.seen.insert(id.clone()) {
            self.end = now + self.interval;
        }
    }
}

async fn verify(
    host: &mut Host,
    root: &Path,
    state: &mut StateFile,
    targets: &BTreeSet<ModuleId>,
    selected: &BTreeSet<ModuleId>,
) -> io::Result<()> {
    if state.pending.is_none() {
        return Ok(());
    }
    let mut progress = Verification::new(host.startup, Instant::now());
    loop {
        host.tick().await;
        if targets.iter().all(|id| host.state(id) == State::Ready) {
            break;
        }
        let now = Instant::now();
        for id in selected {
            if host.state(id) == State::Ready {
                progress.observe(id, now);
            }
        }
        if now >= progress.end || targets.iter().any(|id| host.state(id) == State::Failed) {
            return Err(invalid("upgrade unverified: repair deployment and recover"));
        }
        sleep(Duration::from_millis(5)).await;
    }
    let up = state.pending.take().unwrap();
    state.garbage.push((up.package, up.previous));
    storage::save(root, state)?;
    storage::collect(root, state)
}

pub(super) async fn run(
    root: Root,
    mut state: StateFile,
    catalog: Catalog,
    paths: Paths,
    verify_only: bool,
) -> io::Result<()> {
    let dir = root.path().to_owned();
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    // 离线验证只启动升级目标及其声明可见的候选，避免触发无关自主任务。
    let mut catalog = catalog;
    let mut targets = BTreeSet::new();
    let mut selected = BTreeSet::new();
    if let Some(up) = &state.pending {
        targets = catalog
            .keys()
            .filter(|id| {
                state.active[&up.package]
                    .modules
                    .get(id.as_str())
                    .is_some_and(|p| p.enabled)
            })
            .cloned()
            .collect();
        selected.clone_from(&targets);
        loop {
            let before = selected.len();
            for id in selected.clone() {
                let e = &catalog[&id];
                for (candidate, p) in &catalog {
                    if e.module.requires.iter().any(|r| e.eligible(r, p).is_some()) {
                        selected.insert(candidate.clone());
                    }
                }
            }
            if selected.len() == before {
                break;
            }
        }
    }
    if verify_only {
        for (id, entry) in &mut catalog {
            entry.enabled &= selected.contains(id);
        }
    }
    let mut host = Host::new(root, catalog, paths)?;
    let result = async {
        tokio::select! {
            result=verify(&mut host,&dir,&mut state,&targets,&selected)=>result?,
            _=term.recv()=>return Err(io::ErrorKind::Interrupted.into()),
            _=interrupt.recv()=>return Err(io::ErrorKind::Interrupted.into()),
        }
        if verify_only {
            return Ok(());
        }
        let mut input = commands();
        loop {
            host.tick().await;
            tokio::select! {
            _=term.recv()=>break,
            _=interrupt.recv()=>break,
            Some(line)=input.recv()=>match control(&mut host,&dir,&mut state,&line){
            Ok(true)=>break,Ok(false)=>println!("ok"),
            Err(e) if e.kind()==io::ErrorKind::InvalidData=>eprintln!("{e}"),
            Err(e)=>return Err(e)
            },
            _=sleep(Duration::from_millis(5))=>{}
            }
        }
        Ok(())
    }
    .await;
    host.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chain_progress_is_bounded_and_not_renewed_by_restarting_one_module() {
        let start = Instant::now();
        let mut progress = Verification::new(Duration::from_secs(30), start);
        let provider = "demo.pkg.provider".parse().unwrap();
        let consumer = "demo.pkg.consumer".parse().unwrap();
        progress.observe(&provider, start + Duration::from_secs(20));
        assert!(start + Duration::from_secs(40) < progress.end);
        progress.observe(&provider, start + Duration::from_secs(39));
        assert_eq!(progress.end, start + Duration::from_secs(50));
        progress.observe(&consumer, start + Duration::from_secs(40));
        assert_eq!(progress.end, start + Duration::from_secs(70));
    }
}
