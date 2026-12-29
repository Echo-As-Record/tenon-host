//! 安装和升级共用候选快照、授权规划和原子发布路径。
use super::*;
use std::io::{IsTerminal, Write};

#[derive(Default)]
struct Options {
    yes: bool,
    expected: Option<Approval>,
    enable: bool,
    grant_all: bool,
    inherit_proxy: bool,
    cascade: bool,
}

impl Options {
    fn parse(upgrade: bool, online: bool, mut args: &[&str]) -> io::Result<Self> {
        let mut options = Self::default();
        while let [flag, rest @ ..] = args {
            args = rest;
            match *flag {
                "--expected-fingerprint" if options.expected.is_none() => {
                    let (value, tail) = args.split_first().ok_or(invalid("missing fingerprint"))?;
                    options.expected = Some(Approval::parse(value)?);
                    args = tail;
                }
                "--cascade" if online && upgrade && !options.cascade => options.cascade = true,
                "--inherit-proxy" if !online && upgrade && !options.inherit_proxy => {
                    options.inherit_proxy = true
                }
                "--yes" if !options.yes => options.yes = true,
                "--enable" if !upgrade && !options.enable => options.enable = true,
                "--grant-all" if !upgrade && !options.grant_all => options.grant_all = true,
                _ => return Err(invalid("unexpected or duplicate delivery option")),
            }
        }
        let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
        if !(options.yes || interactive) {
            return Err(invalid(
                "approval requires an interactive terminal or explicit --yes",
            ));
        }
        Ok(options)
    }

    async fn confirm(&self, upgrade: bool) -> io::Result<()> {
        if self.inherit_proxy {
            println!("Proxy variables will be shared with all verification modules.");
        }
        if self.yes {
            return Ok(());
        }
        // 提示期间响应 Ctrl+C，正常释放候选快照和根锁。阻塞的终端读不能放进
        // Tokio 的阻塞池，否则取消后主程序仍要等到下一行输入才退出。
        let mut interrupt =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        prompt(upgrade)?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let mut answer = String::new();
            let _ = tx.send(io::stdin().read_line(&mut answer).map(|_| answer));
        });
        let answer = tokio::select! {
            biased;
            _ = interrupt.recv() => return Err(io::ErrorKind::Interrupted.into()),
            result = rx => result.map_err(io::Error::other)??,
        };
        approved(&answer)
    }
}

pub(super) fn prompt(upgrade: bool) -> io::Result<()> {
    if upgrade {
        print!(
            "Modules may modify persistent data. Confirm storage compatibility and upgrade? [y/N] "
        );
    } else {
        print!("Approve this package and the changes above? [y/N] ");
    }
    io::stdout().flush()
}

pub(super) fn approved(answer: &str) -> io::Result<()> {
    if answer.ends_with('\n') && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    {
        Ok(())
    } else {
        Err(invalid("cancelled; deployment unchanged"))
    }
}

/// 新安装显式启用全部新模块；升级只沿用未改变的契约及原启用意图。
fn policies(
    root: &Root,
    pkg: &PackageManifest,
    prior: Option<&Installed>,
    old: &Catalog,
    enable: bool,
) -> io::Result<(BTreeMap<String, Policy>, BTreeSet<ModuleId>)> {
    let mut added = BTreeSet::new();
    let mut modules = BTreeMap::new();
    for m in pkg.modules() {
        let mut policy = Policy {
            enabled: enable,
            ..Policy::default()
        };
        if let Some(previous) = prior.and_then(|p| p.modules.get(m.id.as_str())) {
            // 无法核对旧契约时，替换包必须从停用、无授权重新开始。
            let Some(original) = old.get(&m.id).map(|e| &e.module) else {
                root.check_data(m)?;
                modules.insert(m.id.to_string(), policy);
                continue;
            };
            policy = previous.clone();
            policy.provide.retain(|s| {
                original
                    .provides
                    .iter()
                    .any(|(k, v)| k.as_str() == s && m.provides.get(k) == Some(v))
            });
            // 补充项若与新版声明冲突或模块取消许可，要求先显式清理，拒绝隐式转成包内授权。
            let effective = policy.effective(m)?;
            policy.retain_consume(original, &effective);
        } else {
            added.insert(m.id.clone());
        }
        modules.insert(m.id.to_string(), policy);
    }
    Ok((modules, added))
}

/// 工作线程只准备候选，不发布记录。守卫在取消或预检失败时回收本次暂存。
pub(super) struct Candidate {
    pub id: String,
    pub state: StateFile,
    pub deployment: Deployment,
    added: BTreeSet<ModuleId>,
    guard: storage::Stage,
    options: Options,
}

impl Candidate {
    pub fn needs_approval(&self) -> bool {
        !self.options.yes
    }
    pub fn cascade(&self) -> bool {
        self.options.cascade
    }

    pub fn preflight(&self, root: &Root) -> io::Result<()> {
        let installed = &self.state.active[&self.id];
        installed
            .fingerprint
            .verify(&storage::location(root.path(), &self.id, installed)?)?;
        for name in installed.modules.keys() {
            let id = name
                .parse::<ModuleId>()
                .map_err(|_| invalid("invalid module id"))?;
            let m = &self.deployment.require(&id)?.module;
            if self.added.contains(&id) {
                root.initialize_data(m)?;
            }
            requirements::preflight(root, m, &self.deployment.paths[&id])?;
        }
        Ok(())
    }

    pub fn publish(self, base: &Path) -> io::Result<(StateFile, Deployment)> {
        // rename 成功而 fsync 失败时不能删除可能已生效的程序。
        self.guard.keep();
        storage::save(base, &self.state)?;
        Ok((self.state, self.deployment))
    }
}

pub(super) async fn prepare(
    root: &Root,
    mut state: StateFile,
    old: &Catalog,
    upgrade: bool,
    online: bool,
    args: &[&str],
) -> io::Result<Option<Candidate>> {
    let base = root.path();
    let tracked = match args {
        [id, tail @ ..] if upgrade && id.parse::<PackageId>().is_ok() => Some((*id, tail)),
        _ => None,
    };
    let (source, rest) = if let Some((id, rest)) = tracked {
        let prior = state
            .active
            .get(id)
            .ok_or(invalid("unknown package; use ./DIR for a local directory"))?;
        (
            prior
                .source()?
                .ok_or(invalid("package has no recorded source"))?,
            rest,
        )
    } else {
        Input::parse(args)?
    };
    let options = Options::parse(upgrade, online, rest)?;
    let snapshot = source.fetch(base).await?;
    let (candidate, fp) = storage::inspect(snapshot.path())?;
    let id = candidate.id().to_string();
    if tracked.is_some_and(|(name, _)| id != name) {
        return Err(invalid("source package ID changed"));
    }
    if options
        .expected
        .as_ref()
        .is_some_and(|expected| expected.label() != fp)
    {
        return Err(invalid("package fingerprint mismatch"));
    }
    let prior = state.active.get(&id);
    if upgrade != prior.is_some() {
        return Err(invalid(
            "install requires absent package, upgrade requires installed package",
        ));
    }
    if let Some(previous) = prior
        && previous
            .modules
            .keys()
            .all(|name| name.parse::<ModuleId>().is_ok_and(|m| old.contains_key(&m)))
    {
        // 离线入口刚核验过旧包；在线目录可能已经运行很久，不能在旧包损坏时
        // 按正常升级沿用许可，须先停机核对隔离状态。
        if online {
            previous
                .fingerprint
                .verify(&storage::location(base, &id, previous)?)?;
        }
        if tracked.is_some() && previous.fingerprint.label() == fp {
            println!("{id} unchanged fingerprint={fp}");
            return Ok(None);
        }
    }
    let approval = Approval::parse(&fp)?;
    let directory = match &snapshot {
        Snapshot::Directory(dir) => Some(dir.canonicalize()?),
        Snapshot::Git(_) => None,
    };
    // 先固定候选再展示计划。管理员确认后不重取分支，也不重读可变工作树。
    let (pkg, token, guard) = storage::stage(base, snapshot.path(), &approval)?;
    if pkg != candidate {
        return Err(invalid("manifest changed during delivery"));
    }
    let git = snapshot.origin().cloned();
    drop(snapshot);
    let (modules, added) = policies(root, &pkg, prior, old, options.enable)?;
    if let Some(previous) = prior {
        // 同版替换和降版也走同一份兼容确认、审批与恢复日志。
        if previous
            .modules
            .iter()
            .any(|(m, p)| p.enabled && !modules.contains_key(m))
        {
            return Err(invalid("disable removed modules first"));
        }
        storage::check_retirement(base, &id, previous)?;
        state.pending = Some(Upgrade {
            package: id.clone(),
            previous: previous.clone(),
        });
    }
    state.active.insert(
        id.clone(),
        Installed {
            version: pkg.version.to_string(),
            token,
            fingerprint: approval,
            git,
            directory,
            modules,
        },
    );

    let mut deployment = state.deployment(base)?;
    if deployment.isolated.contains(&id) {
        return Err(invalid("staged package failed integrity check"));
    }
    let new = &mut deployment.catalog;
    if options.grant_all {
        plan::grant_all(&mut state, new, &added)?;
    }
    plan::show(&state, &id, old, new, options.grant_all);
    let waiting = blocked(new);
    if upgrade {
        protect(old, new)?;
        if pkg.modules().iter().any(|m| waiting.contains_key(&m.id)) {
            return Err(invalid("resolve pending dependencies before upgrading"));
        }
    } else {
        for (module, needs) in waiting.iter().filter(|(m, _)| added.contains(*m)) {
            println!("  {module} waiting {needs:?}");
        }
    }
    Ok(Some(Candidate {
        id,
        state,
        deployment,
        added,
        guard,
        options,
    }))
}

pub(super) async fn apply(
    root: Root,
    state: StateFile,
    old: Catalog,
    upgrade: bool,
    args: &[&str],
) -> io::Result<()> {
    let Some(candidate) = prepare(&root, state, &old, upgrade, false, args).await? else {
        return Ok(());
    };
    candidate.options.confirm(upgrade).await?;
    candidate.preflight(&root)?;
    let inherit_proxy = candidate.options.inherit_proxy;
    let id = candidate.id.clone();
    let (state, deployment) = candidate.publish(root.path())?;
    let version = state.active[&id].version.clone();
    if upgrade {
        console::run(
            root,
            state,
            deployment.catalog,
            deployment.paths,
            true,
            inherit_proxy,
        )
        .await?;
        println!("Upgrade completed: {id} {version}");
    } else {
        println!("Installed {id} {version}");
    }
    Ok(())
}
