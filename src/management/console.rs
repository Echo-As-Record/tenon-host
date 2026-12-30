use super::*;
mod online;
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

fn commands() -> mpsc::Receiver<(Instant, String)> {
    let (tx, rx) = mpsc::channel(8);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = String::new();
            match input.by_ref().take(4097).read_line(&mut line) {
                Ok(1..=4096) => {
                    if tx.blocking_send((Instant::now(), line)).is_err() {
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
        ["help"] | ["help", _] => {
            help::console(args.get(1).copied(), state.pending.is_some())?;
            return Ok(false);
        }
        ["help", ..] => return Err(invalid("usage: help [COMMAND]")),
        ["stop"] => return Ok(true),
        ["status", options @ ..] => {
            diagnostics::online(state, host, diagnostics::verbose(options)?);
            return Ok(false);
        }
        _ => (),
    }
    if state.pending.is_some() {
        return Err(invalid("pending verification: recover first"));
    }
    let mut next = StateFile {
        format: 1,
        active: state.active.clone(),
        pending: None,
        garbage: vec![],
    };
    let id = next.change(&args)?;
    // 在线控制只用已核验的运行快照，不在事件循环中重新读取整棵程序目录。
    let mut new = host.catalog().clone();
    let entry = new.get_mut(&id).ok_or(invalid("module unavailable"))?;
    let policy = next
        .active
        .values()
        .find_map(|p| p.modules.get(id.as_str()))
        .ok_or(invalid("missing policy"))?;
    entry.grants = policy.grants(&entry.module)?;
    entry.enabled = policy.enabled;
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
    remaining: BTreeMap<ModuleId, Duration>,
    end: Instant,
}
impl Verification {
    fn new(remaining: BTreeMap<ModuleId, Duration>, now: Instant) -> Self {
        let interval = remaining.values().copied().max().unwrap_or_default();
        Self {
            remaining,
            end: now + interval,
        }
    }
    fn start(host: &Host, selected: &BTreeSet<ModuleId>) -> Self {
        let budgets = selected
            .iter()
            .map(|id| (id.clone(), host.startup_budget(id)))
            .collect();
        Self::new(budgets, Instant::now())
    }
    fn ready(
        &mut self,
        host: &Host,
        targets: &BTreeSet<ModuleId>,
        selected: &BTreeSet<ModuleId>,
    ) -> io::Result<bool> {
        if targets.iter().all(|id| host.state(id) == State::Ready) {
            return Ok(true);
        }
        let now = Instant::now();
        for id in selected {
            if host.state(id) == State::Ready {
                self.observe(id, now);
            }
        }
        if let Some(id) = targets.iter().find(|id| host.state(id) == State::Failed) {
            let reason = host.fault(id).unwrap_or("startup failed");
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{id} failed: {reason}"),
            ));
        }
        if now >= self.end {
            let missing = targets
                .iter()
                .filter(|id| host.state(id) != State::Ready)
                .map(|id| format!("{id} ({:?})", host.state(id)))
                .collect::<Vec<_>>();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out waiting for {}", missing.join(", ")),
            ));
        }
        Ok(false)
    }
    fn observe(&mut self, id: &ModuleId, now: Instant) {
        if let Some(last) = self.remaining.remove(id) {
            // 下一层可能并行启动；已就绪的慢模块不再放宽后续窗口。
            self.end = now + self.remaining.values().copied().max().unwrap_or(last);
        }
    }
}

fn verification_scope(
    catalog: &Catalog,
    pkg: &Installed,
) -> (BTreeSet<ModuleId>, BTreeSet<ModuleId>) {
    let targets: BTreeSet<_> = catalog
        .keys()
        .filter(|id| pkg.modules.get(id.as_str()).is_some_and(|p| p.enabled))
        .cloned()
        .collect();
    let mut selected = targets.clone();
    loop {
        let before = selected.len();
        for id in selected.clone() {
            let e = &catalog[&id];
            for (candidate, p) in catalog {
                if e.module.requires.iter().any(|r| e.eligible(r, p).is_some()) {
                    selected.insert(candidate.clone());
                }
            }
        }
        if selected.len() == before {
            break;
        }
    }
    (targets, selected)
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
    let mut progress = Verification::start(host, selected);
    loop {
        host.tick().await;
        if progress.ready(host, targets, selected)? {
            break;
        }
        sleep(Duration::from_millis(5)).await;
    }
    check_candidate(root, state)?;
    finish_upgrade(root, state)?;
    storage::collect(root, state).map_err(cleanup_error)
}

fn pending_error(id: &str, e: io::Error) -> io::Error {
    io::Error::new(
        e.kind(),
        format!(
            "Upgrade applied: {id} pending verification: {e}. Check status --verbose, repair the cause and run tenon recover with the host stopped."
        ),
    )
}

fn cleanup_error(e: io::Error) -> io::Error {
    io::Error::new(
        e.kind(),
        format!("Upgrade verified but cleanup failed: {e}. Check status before retrying cleanup."),
    )
}

fn check_candidate(root: &Path, state: &StateFile) -> io::Result<()> {
    // 最终提交前再次核对成品；隔离的目标不能进入此处。
    let pending = state.pending.as_ref().unwrap();
    let pkg = &state.active[&pending.package];
    let path = storage::location(root, &pending.package, pkg)?;
    pkg.fingerprint.verify(&path)?;
    storage::check_retirement(root, &pending.package, &pending.previous)
}

fn finish_upgrade(root: &Path, state: &mut StateFile) -> io::Result<()> {
    let up = state.pending.take().unwrap();
    state.garbage.push((up.package, up.previous));
    storage::save(root, state).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("Could not finalize upgrade: {e}. Check status before recovery."),
        )
    })
}

pub(super) async fn run(
    root: Root,
    mut state: StateFile,
    catalog: Catalog,
    paths: Paths,
    verify_only: bool,
    inherit_proxy: bool,
) -> io::Result<()> {
    let dir = root.path().to_owned();
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    // 离线验证只启动升级目标及其声明可见的候选，避免触发无关自主任务。
    let mut catalog = catalog;
    let mut targets = BTreeSet::new();
    let mut selected = BTreeSet::new();
    let mut deferred = false;
    if let Some(up) = &state.pending {
        let pkg = &state.active[&up.package];
        let waiting = blocked(&catalog);
        deferred = pkg.modules.keys().any(|name| {
            name.parse::<ModuleId>().map_or(true, |id| {
                !catalog.contains_key(&id) || waiting.contains_key(&id)
            })
        });
        if deferred && verify_only {
            return Err(invalid(
                "upgrade pending: restore package integrity and dependencies before recovery",
            ));
        }
        if deferred {
            eprintln!("tenon: upgrade pending; verification deferred, management restricted");
        }
        (targets, selected) = verification_scope(&catalog, pkg);
    }
    if verify_only {
        for (id, entry) in &mut catalog {
            entry.enabled &= selected.contains(id);
        }
    }
    let mut host = Host::new(root, catalog, paths).map_err(|e| match &state.pending {
        Some(up) => pending_error(&up.package, e),
        None => e,
    })?;
    host.inherit_proxy = inherit_proxy;
    for pkg in state.active.values() {
        for id in pkg.modules.keys() {
            host.bind_approval(
                id.parse().map_err(|_| invalid("invalid module id"))?,
                pkg.fingerprint.clone(),
            );
        }
    }
    let result = async {
        if !deferred {
            let checked = tokio::select! {
                result=verify(&mut host,&dir,&mut state,&targets,&selected)=>result,
                _=term.recv()=>Err(io::ErrorKind::Interrupted.into()),
                _=interrupt.recv()=>Err(io::ErrorKind::Interrupted.into()),
            };
            checked.map_err(|e| match &state.pending {
                Some(up) => pending_error(&up.package, e),
                None => e,
            })?;
        }
        if verify_only {
            return Ok(());
        }
        tokio::select! {
            result = online::serve(&mut host, &dir, &mut state) => result,
            _ = term.recv() => Ok(()),
            _ = interrupt.recv() => Ok(()),
        }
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
        let provider: ModuleId = "demo.pkg.provider".parse().unwrap();
        let consumer: ModuleId = "demo.pkg.consumer".parse().unwrap();
        let interval = Duration::from_secs(30);
        let mut progress = Verification::new(
            BTreeMap::from([(provider.clone(), interval), (consumer.clone(), interval)]),
            start,
        );
        progress.observe(&provider, start + Duration::from_secs(20));
        assert!(start + Duration::from_secs(40) < progress.end);
        progress.observe(&provider, start + Duration::from_secs(39));
        assert_eq!(progress.end, start + Duration::from_secs(50));
        progress.observe(&consumer, start + Duration::from_secs(40));
        assert_eq!(progress.end, start + Duration::from_secs(70));
    }

    #[test]
    fn verification_allows_slow_dependencies_and_the_next_startup_window() {
        let start = Instant::now();
        let slow: ModuleId = "demo.pkg.slow".parse().unwrap();
        let fast: ModuleId = "demo.pkg.fast".parse().unwrap();
        let target: ModuleId = "demo.pkg.target".parse().unwrap();
        let mut progress = Verification::new(
            BTreeMap::from([
                (fast.clone(), Duration::from_secs(30)),
                (slow.clone(), Duration::from_secs(300)),
                (target, Duration::from_secs(30)),
            ]),
            start,
        );
        assert_eq!(progress.end, start + Duration::from_secs(300));
        progress.observe(&fast, start + Duration::from_secs(20));
        assert_eq!(progress.end, start + Duration::from_secs(320));
        progress.observe(&slow, start + Duration::from_secs(315));
        assert_eq!(progress.end, start + Duration::from_secs(345));
        progress.observe(&slow, start + Duration::from_secs(340));
        assert_eq!(progress.end, start + Duration::from_secs(345));
    }
}
