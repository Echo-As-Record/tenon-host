//! 同一时间只有一个管理写者。慢工作只拿部署副本，切换始终在控制台串行完成。
use super::*;
use tokio::sync::oneshot;

type Ids = BTreeSet<ModuleId>;

enum Failure {
    Rejected(io::Error),
    // 保存失败时 rename 可能已经成功，不能继续按旧的内存权限运行。
    Fatal(io::Error),
    Stop,
}
impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Rejected(e)
    }
}
type Result<T> = std::result::Result<T, Failure>;

struct Console<'a> {
    host: &'a mut Host,
    dir: &'a Path,
    state: &'a mut StateFile,
    input: mpsc::Receiver<(Instant, String)>,
}

pub(super) async fn serve(host: &mut Host, dir: &Path, state: &mut StateFile) -> io::Result<()> {
    let mut console = Console {
        host,
        dir,
        state,
        input: commands(),
    };
    loop {
        console.host.tick().await;
        tokio::select! {
            Some((_, line)) = console.input.recv() => match console.command(&line).await {
                Ok(()) => println!("ok"),
                Err(Failure::Rejected(e)) => eprintln!("tenon: {e}"),
                Err(Failure::Fatal(e)) => return Err(e),
                Err(Failure::Stop) => return Ok(()),
            },
            _ = sleep(Duration::from_millis(5)) => {}
        }
    }
}

fn modules(pkg: &Installed) -> io::Result<Ids> {
    pkg.modules
        .keys()
        .map(|name| name.parse().map_err(|_| invalid("invalid module id")))
        .collect()
}

impl Console<'_> {
    async fn command(&mut self, line: &str) -> Result<()> {
        let args: Vec<_> = line.split_whitespace().collect();
        if self.state.pending.is_some()
            && !matches!(args.first(), Some(&("status" | "help" | "stop")))
        {
            return Err(invalid("pending verification: recover first").into());
        }
        match args.as_slice() {
            ["install" | "upgrade", ..] => self.deliver(line, args[0] == "upgrade").await,
            ["uninstall", id] | ["uninstall", id, "--cascade"] => {
                self.uninstall(id, args.len() == 3).await
            }
            ["restart", name] | ["restart", name, "--cascade"] => {
                let id = name
                    .parse::<ModuleId>()
                    .map_err(|_| invalid("invalid module"))?;
                if !self.host.catalog().get(&id).is_some_and(|e| e.enabled) {
                    return Err(invalid("restart requires an enabled, available module").into());
                }
                // 配置或程序已经损坏时不要为了重启先杀死仍在工作的旧实例。
                let (package, installed) = self
                    .state
                    .active
                    .iter()
                    .find(|(_, pkg)| pkg.modules.contains_key(*name))
                    .ok_or(invalid("missing installation"))?;
                let package = package.clone();
                let installed = installed.clone();
                let module = self.host.catalog()[&id].module.clone();
                self.work(async move |root| {
                    let path = storage::location(root.path(), &package, &installed)?;
                    installed.fingerprint.verify(&path)?;
                    requirements::preflight(&root, &module, &path)
                })
                .await?;
                let ids = Ids::from([id]);
                self.quiesce(&ids, args.len() == 3, &Ids::new()).await?;
                self.host.resume(&ids);
                println!("Restart scheduled: {name}");
                Ok(())
            }
            _ => match control(self.host, self.dir, self.state, line) {
                Ok(true) => Err(Failure::Stop),
                Ok(false) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(e.into()),
                Err(e) => Err(Failure::Fatal(e)),
            },
        }
    }

    // 等待交付、人工确认、排空和验证期间继续调度。只有这里消费确认行，
    // 不另开 stdin 读者，也不把提示前排队的 y 当成本次批准。
    async fn step(&mut self, prompt: Option<Instant>) -> Result<Option<String>> {
        self.host.tick().await;
        tokio::select! {
            _ = sleep(Duration::from_millis(5)) => {},
            item = self.input.recv(), if !self.input.is_closed() || !self.input.is_empty() => {
                if let Some((received, line)) = item {
                    match line.split_whitespace().next() {
                        Some("status" | "help" | "stop") => match control(self.host, self.dir, self.state, &line) {
                            Ok(true) => return Err(Failure::Stop),
                            Ok(false) => println!("ok"),
                            Err(e) => eprintln!("tenon: {e}"),
                        },
                        Some("install" | "upgrade" | "uninstall" | "restart" | "enable" | "disable" | "grant" | "revoke") => {
                            eprintln!("tenon: deployment in progress; use help, status or stop");
                        }
                        _ if prompt.is_some_and(|start| received >= start) => {
                            return Ok(Some(line));
                        }
                        _ => eprintln!("tenon: deployment in progress; use help, status or stop"),
                    }
                }
            }
        }
        if prompt.is_some() && self.input.is_closed() && self.input.is_empty() {
            return Err(invalid("cancelled; deployment unchanged").into());
        }
        Ok(None)
    }

    async fn ask(&mut self, text: &str) -> Result<String> {
        // 先划定本轮输入边界再发布提示。flush 返回前，终端就可能读到提示并回送答案。
        let start = Instant::now();
        install::prompt(text)?;
        loop {
            if let Some(line) = self.step(Some(start)).await? {
                return Ok(line);
            }
        }
    }

    // 当前运行时是单线程的；连 Git 快照导出也包含同步文件 IO。工作线程
    // 持有同一把根锁，控制台退出时通过接收端关闭取消尚在等待的 Git 操作。
    async fn work<T: Send + 'static>(
        &mut self,
        job: impl AsyncFnOnce(Root) -> io::Result<T> + Send + 'static,
    ) -> Result<T> {
        let root = self.host.deployment_root().for_delivery()?;
        let (mut tx, mut rx) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(async {
                tokio::select! {
                    biased;
                    _ = tx.closed() => {},
                    result = job(root) => { let _ = tx.send(result); }
                }
            });
        });
        loop {
            match rx.try_recv() {
                Ok(result) => return Ok(result?),
                Err(oneshot::error::TryRecvError::Empty) => {
                    self.step(None).await?;
                }
                Err(_) => return Err(invalid("delivery worker stopped").into()),
            }
        }
    }

    fn impact(&self, ids: &Ids, cascade: bool, preview: &Ids) -> io::Result<Ids> {
        let affected = self.host.impact(ids);
        for id in affected.difference(preview) {
            println!("  affected consumer: {id}");
        }
        if !cascade && !affected.is_subset(preview) {
            return Err(invalid("would interrupt required services; use --cascade"));
        }
        Ok(affected)
    }

    async fn quiesce(&mut self, ids: &Ids, cascade: bool, preview: &Ids) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        // 准备和确认期间可能有消费者刚刚就绪，切换前必须再检查一次。
        self.impact(ids, cascade, preview)?;
        for id in ids {
            println!("Draining {id}");
        }
        self.host.pause(ids);
        while !self.host.drained(ids)? {
            self.step(None).await?;
        }
        Ok(())
    }

    // 重建目录时发现无关包隔离状态变化，不能把它夹带进本次发布。
    fn check_scope(&self, old: &Ids, new: &Ids, next: &Catalog) -> io::Result<()> {
        let same = self
            .host
            .catalog()
            .keys()
            .filter(|id| !old.contains(*id))
            .eq(next.keys().filter(|id| !new.contains(*id)));
        if !same {
            return Err(invalid(
                "another package changed integrity; check deployment offline",
            ));
        }
        Ok(())
    }

    async fn deliver(&mut self, line: &str, upgrade: bool) -> Result<()> {
        println!("Preparing package...");
        let line = line.to_owned();
        let state = self.state.clone();
        let old = self.host.catalog().clone();
        let Some(mut candidate) = self
            .work(async move |root| {
                let args: Vec<_> = line.split_whitespace().skip(1).collect();
                install::prepare(&root, state, &old, upgrade, true, &args).await
            })
            .await?
        else {
            return Ok(());
        };
        let id = candidate.id.clone();
        let ids = self
            .state
            .active
            .get(&id)
            .map(modules)
            .transpose()?
            .unwrap_or_default();
        let new = modules(&candidate.state.active[&id])?;
        self.check_scope(&ids, &new, &candidate.deployment.catalog)?;
        while let Some(text) = candidate.permission_prompt() {
            let answer = self.ask(text).await?;
            candidate.answer(self.host.catalog(), &answer)?;
        }
        let installed = &candidate.state.active[&id];
        let approvals = new
            .into_iter()
            .map(|m| (m, installed.fingerprint.clone()))
            .collect();
        // 非交互仍需显式 --cascade。交互确认只覆盖已展示的消费者，排空前再查一次。
        let affected = self.impact(
            &ids,
            candidate.cascade() || candidate.needs_approval(),
            &Ids::new(),
        )?;
        if candidate.needs_approval() {
            let prompt = install::confirmation(upgrade, !affected.is_empty());
            install::approved(&self.ask(prompt).await?)?;
        }
        let candidate = self
            .work(async move |root| {
                candidate.preflight(&root)?;
                Ok(candidate)
            })
            .await?;
        self.quiesce(&ids, candidate.cascade(), &affected).await?;
        let (state, deployment) = candidate.publish(self.dir).map_err(Failure::Fatal)?;
        self.host
            .publish(&ids, deployment.catalog, deployment.paths, approvals)
            .map_err(|e| Failure::Fatal(if upgrade { pending_error(&id, e) } else { e }))?;
        *self.state = state;
        if upgrade {
            println!("Verifying {id}...");
            self.verify(&id).await?;
            println!("Upgrade completed: {id} {}", self.state.active[&id].version);
        } else {
            println!("Installed {id} {}", self.state.active[&id].version);
        }
        Ok(())
    }

    async fn verify(&mut self, id: &str) -> Result<()> {
        let (targets, selected) = verification_scope(self.host.catalog(), &self.state.active[id]);
        let mut progress = Verification::start(self.host, &selected);
        let result = async {
            while !progress.ready(self.host, &targets, &selected)? {
                self.step(None).await?;
            }
            let snapshot = self.state.clone();
            self.work(async move |root| check_candidate(root.path(), &snapshot))
                .await?;
            if !targets.iter().all(|id| self.host.state(id) == State::Ready) {
                return Err(invalid("upgrade unverified: target lost readiness").into());
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            // 防止超时或失败的新版被调度器自动重试；保留 pending 和两份程序。
            self.host.pause(&targets);
            return Err(match e {
                Failure::Rejected(err) => Failure::Rejected(pending_error(id, err)),
                Failure::Stop => {
                    eprintln!(
                        "tenon: Upgrade applied: {id} pending verification; check status before recovery."
                    );
                    Failure::Stop
                }
                fatal => fatal,
            });
        }
        finish_upgrade(self.dir, self.state).map_err(Failure::Fatal)?;
        self.collect().await.map_err(|failure| match failure {
            Failure::Fatal(e) => Failure::Fatal(cleanup_error(e)),
            other => other,
        })
    }

    async fn uninstall(&mut self, id: &str, cascade: bool) -> Result<()> {
        let ids = modules(
            self.state
                .active
                .get(id)
                .ok_or(invalid("unknown package"))?,
        )?;
        let affected = self.impact(&ids, cascade, &Ids::new())?;
        let package = id.to_owned();
        let mut state = self.state.clone();
        let old = self.host.catalog().clone();
        let (state, deployment) = self
            .work(async move |root| {
                let deployment = state.remove_package(root.path(), &package, &old, cascade)?;
                Ok((state, deployment))
            })
            .await?;
        self.check_scope(&ids, &Ids::new(), &deployment.catalog)?;
        self.quiesce(&ids, cascade, &affected).await?;
        storage::save(self.dir, &state).map_err(Failure::Fatal)?;
        self.host
            .publish(&ids, deployment.catalog, deployment.paths, BTreeMap::new())
            .map_err(Failure::Fatal)?;
        *self.state = state;
        self.collect().await?;
        println!("Uninstalled {id}");
        Ok(())
    }

    async fn collect(&mut self) -> Result<()> {
        let mut state = self.state.clone();
        match self
            .work(async move |root| storage::collect(root.path(), &mut state))
            .await
        {
            Ok(()) => {
                self.state.garbage.clear();
                Ok(())
            }
            Err(Failure::Rejected(e)) => Err(Failure::Fatal(e)),
            Err(e) => Err(e),
        }
    }
}
