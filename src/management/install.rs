//! 安装和升级共用候选快照、授权规划和原子发布路径。
use super::*;
use std::io::{IsTerminal, Write};

#[derive(Default)]
struct Options {
    yes: bool,
    expected: Option<Approval>,
    enable: bool,
    grant_all: bool,
    grants: BTreeSet<plan::Grant>,
    inherit_proxy: bool,
    cascade: bool,
    online: bool,
}

impl Options {
    fn parse(upgrade: bool, online: bool, mut args: &[&str]) -> io::Result<Self> {
        let mut options = Self {
            online,
            ..Self::default()
        };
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
                "--grant-all" if !options.grant_all && options.grants.is_empty() => {
                    options.grant_all = true
                }
                "--grant" if upgrade && !options.grant_all => {
                    let [id, direction, service, tail @ ..] = args else {
                        return Err(invalid("expected --grant MODULE provide|consume SERVICE"));
                    };
                    if !options
                        .grants
                        .insert(plan::Grant::parse(id, direction, service)?)
                    {
                        return Err(invalid("duplicate --grant"));
                    }
                    args = tail;
                }
                "--grant" | "--grant-all" if upgrade => {
                    return Err(invalid("use either --grant or one --grant-all"));
                }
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
}

async fn ask(text: &str) -> io::Result<String> {
    // 提示期间响应 Ctrl+C，正常释放候选快照和根锁。阻塞的终端读不能放进
    // Tokio 的阻塞池，否则取消后主程序仍要等到下一行输入才退出。
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    prompt(text)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut answer = String::new();
        let _ = tx.send(io::stdin().read_line(&mut answer).map(|_| answer));
    });
    tokio::select! {
        biased;
        _ = interrupt.recv() => Err(io::ErrorKind::Interrupted.into()),
        result = rx => result.map_err(io::Error::other)?,
    }
}

pub(super) fn confirmation(upgrade: bool, interrupts: bool) -> &'static str {
    if interrupts {
        "Modules may modify persistent data. Confirm storage compatibility, upgrade and temporary interruptions? [y/N] "
    } else if upgrade {
        "Modules may modify persistent data. Confirm storage compatibility and upgrade? [y/N] "
    } else {
        "Approve this package and the changes above? [y/N] "
    }
}

pub(super) fn prompt(text: &str) -> io::Result<()> {
    print!("{text}");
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

/// 新安装显式启用全部新模块；升级按服务主版本继承已有许可，保留原启用意图。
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
                original.provides.iter().any(|(k, v)| {
                    k.as_str() == s && m.provides.get(k).is_some_and(|next| v.same_majors(next))
                })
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
    scope: plan::Scope,
    question: Option<plan::Question>,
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

    // 每轮只改候选，原包、其他包的授权和线上目录都保持不动。
    fn review(&mut self, old: &Catalog) -> io::Result<()> {
        let new = &self.deployment.catalog;
        plan::show(&self.state, &self.id, old, new, &self.scope);
        let waiting = blocked(new);
        if waiting.is_empty() {
            return Ok(());
        }
        if self.state.pending.is_some() {
            let before = blocked(old);
            let targets = &self.state.active[&self.id].modules;
            let conflicts = waiting
                .keys()
                .filter(|id| targets.contains_key(id.as_str()) || !before.contains_key(*id))
                .cloned()
                .collect::<BTreeSet<_>>();
            if conflicts.is_empty() {
                return Ok(());
            }
            if self.needs_approval() {
                self.question = plan::question(new, &waiting, &conflicts, &self.scope);
                if self.question.is_some() {
                    return Ok(());
                }
            }
            return Err(diagnostics::upgrade_error(
                new,
                &waiting,
                &conflicts,
                old,
                &self.scope,
            ));
        }
        diagnostics::install_waiting(new, &waiting, &self.added, self.options.online);
        Ok(())
    }

    pub fn permission_prompt(&self) -> Option<&'static str> {
        self.question.as_ref().map(plan::Question::prompt)
    }

    pub fn answer(&mut self, old: &Catalog, line: &str) -> io::Result<()> {
        let grants = self
            .question
            .take()
            .ok_or(invalid("no pending permission plan"))?
            .select(line)?;
        plan::apply(&mut self.state, &mut self.deployment.catalog, &grants)?;
        self.review(old)
    }

    pub fn preflight(&self, root: &Root) -> io::Result<()> {
        if self.question.is_some() {
            return Err(invalid("unconfirmed permission plan"));
        }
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
        storage::save(base, &self.state).map_err(|e| {
            let id = &self.id;
            io::Error::new(e.kind(), format!("Could not confirm publication of {id}: {e}. Check status; the deployment may have changed."))
        })?;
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
            if !options.grants.is_empty() {
                return Err(invalid(
                    "package unchanged; use grant to authorize existing declarations",
                ));
            }
            println!("{id} unchanged fingerprint={fp}");
            return Ok(None);
        }
    } else if prior.is_some() && (options.grant_all || !options.grants.is_empty()) {
        // 隔离包不能借新增模块的配对给旧身份授权。
        return Err(invalid(
            "cannot grant during replacement of a quarantined package; review and grant after replacement",
        ));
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
        if let Some((removed, _)) = previous
            .modules
            .iter()
            .find(|(m, p)| p.enabled && !modules.contains_key(*m))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Upgrade blocked: {removed} would be removed while enabled. Review its dependents and disable {removed} first. No changes applied."
                ),
            ));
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
    let scope = plan::Scope::new(old, new, &state.active[&id], &added);
    plan::apply(
        &mut state,
        new,
        scope.requested(options.grant_all, &options.grants)?,
    )?;
    let mut candidate = Candidate {
        id,
        state,
        deployment,
        added,
        scope,
        question: None,
        guard,
        options,
    };
    candidate.review(old)?;
    Ok(Some(candidate))
}

pub(super) async fn apply(
    root: Root,
    state: StateFile,
    old: Catalog,
    upgrade: bool,
    args: &[&str],
) -> io::Result<()> {
    let Some(mut candidate) = prepare(&root, state, &old, upgrade, false, args).await? else {
        return Ok(());
    };
    while let Some(text) = candidate.permission_prompt() {
        candidate.answer(&old, &ask(text).await?)?;
    }
    if candidate.options.inherit_proxy {
        println!("Proxy variables will be shared with all verification modules.");
    }
    if candidate.needs_approval() {
        approved(&ask(confirmation(upgrade, false)).await?)?;
    }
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
