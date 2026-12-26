//! 仅供系统 CLI 使用。管理记录不进入模块协议。
mod console;
mod git;
mod requirements;
mod storage;
use crate::{
    deployment::{Root, invalid},
    discovery::{Catalog, Entry, Grants, blocked},
    host::Host,
    identity::{ModuleId, PackageId},
    integrity::Approval,
    manifest::{ModuleManifest, PackageManifest},
    version::SoftwareVersion,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    enabled: bool,
    provide: BTreeSet<String>,
    consume: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    additional_requires: Vec<requirements::Additional>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Installed {
    version: String,
    token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<git::Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Approval::unbound")]
    fingerprint: Approval,
    modules: BTreeMap<String, Policy>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Upgrade {
    package: String,
    previous: Installed,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateFile {
    format: u8,
    active: BTreeMap<String, Installed>,
    pending: Option<Upgrade>,
    garbage: Vec<(String, Installed)>,
}
type Paths = BTreeMap<ModuleId, PathBuf>;

fn declarations(m: &ModuleManifest) -> Grants {
    Grants {
        provide: m.provides.keys().cloned().collect(),
        consume: m.requires.iter().map(|r| r.service.clone()).collect(),
    }
}
impl Policy {
    fn grants(&self, m: &ModuleManifest) -> io::Result<Grants> {
        let mut allowed = declarations(m);
        allowed
            .provide
            .retain(|s| self.provide.contains(s.as_str()));
        allowed
            .consume
            .retain(|s| self.consume.contains(s.as_str()));
        if self.provide.len() != allowed.provide.len()
            || self.consume.len() != allowed.consume.len()
        {
            return Err(invalid("undeclared access"));
        }
        Ok(allowed)
    }
}
struct Deployment {
    catalog: Catalog,
    paths: Paths,
    isolated: BTreeSet<String>,
    legacy: BTreeSet<String>,
}

impl Deployment {
    fn require(&self, id: &ModuleId) -> io::Result<&Entry> {
        self.catalog
            .get(id)
            .ok_or(invalid("module unavailable: check package integrity"))
    }
}

impl StateFile {
    fn deployment(&self, root: &Path) -> io::Result<Deployment> {
        let mut isolated = BTreeSet::new();
        let mut legacy = BTreeSet::new();
        let mut catalog = Catalog::new();
        let mut paths = Paths::new();
        for (id, pkg) in &self.active {
            pkg.source()?;
            // 完整性失败只移除该包的运行资格，不从异常目录读取声明或推导授权。
            let checked = (|| {
                let dir = storage::location(root, id, pkg)?;
                crate::deployment::owned(&dir, true)?;
                pkg.fingerprint.verify(&dir)?;
                let (manifest, had_extensions) = storage::installed_manifest(&dir)?;
                if had_extensions {
                    legacy.insert(id.clone());
                }
                Ok::<_, io::Error>((dir, manifest))
            })();
            let (dir, manifest) = match checked {
                Ok(pair) => pair,
                Err(e) if !pkg.fingerprint.unbound() => {
                    eprintln!("tenon: quarantined {id}: {e}");
                    isolated.insert(id.clone());
                    continue;
                }
                Err(e) => return Err(e),
            };
            if manifest.id().as_str() != id
                || manifest.version.to_string() != pkg.version
                || manifest.modules().len() != pkg.modules.len()
            {
                return Err(invalid("installed identity mismatch"));
            }
            for m in manifest.modules() {
                let p = pkg
                    .modules
                    .get(m.id.as_str())
                    .ok_or(invalid("missing policy"))?;
                let module = p.effective(m)?;
                paths.insert(m.id.clone(), dir.clone());
                catalog.insert(
                    m.id.clone(),
                    Entry {
                        grants: p.grants(&module)?,
                        module,
                        enabled: p.enabled,
                    },
                );
            }
        }
        Ok(Deployment {
            catalog,
            paths,
            isolated,
            legacy,
        })
    }
    fn change(&mut self, words: &[&str]) -> io::Result<ModuleId> {
        let name = *words.get(1).ok_or(invalid("missing module"))?;
        let id = name
            .parse::<ModuleId>()
            .map_err(|_| invalid("invalid module"))?;
        let p = self
            .active
            .values_mut()
            .find_map(|pkg| pkg.modules.get_mut(name))
            .ok_or(invalid("unknown module"))?;
        match words {
            ["enable", _] => p.enabled = true,
            ["disable", _] | ["disable", _, "--cascade"] => p.enabled = false,
            [op @ ("grant" | "revoke"), _, kind, service] => {
                let set = match *kind {
                    "provide" => &mut p.provide,
                    "consume" => &mut p.consume,
                    _ => return Err(invalid("expected provide or consume")),
                };
                if *op == "grant" {
                    set.insert(service.to_string());
                } else {
                    set.remove(*service);
                }
            }
            _ => return Err(invalid("invalid management command")),
        }
        Ok(id)
    }
}

fn describe(pkg: &PackageManifest) {
    println!("{} {}", pkg.id(), pkg.version);
    for m in pkg.modules() {
        println!(
            "{} provide={:?} consume={:?} allow_additional_requires={}",
            m.id, m.provides, m.requires, m.allow_additional_requires
        );
    }
}
fn protect(old: &Catalog, new: &Catalog) -> io::Result<()> {
    let before = blocked(old);
    if blocked(new).keys().any(|id| !before.contains_key(id)) {
        return Err(invalid("would break required service"));
    }
    Ok(())
}

enum Input<'a> {
    Directory(&'a Path),
    Git(&'a str, &'a str),
}

impl<'a> Input<'a> {
    fn parse(args: &'a [&'a str]) -> io::Result<(Self, &'a [&'a str])> {
        match args {
            ["--git", url, "--ref", name, rest @ ..] => Ok((Self::Git(url, name), rest)),
            ["--git", url, rest @ ..] => Ok((Self::Git(url, "HEAD"), rest)),
            [path, rest @ ..] if !path.starts_with("--") => {
                Ok((Self::Directory(Path::new(path)), rest))
            }
            _ => Err(invalid("expected DIR or --git URL [--ref REF]")),
        }
    }

    async fn fetch(self, root: &Path) -> io::Result<Snapshot<'a>> {
        match self {
            Self::Directory(dir) => Ok(Snapshot::Directory(dir)),
            Self::Git(url, name) => Ok(Snapshot::Git(git::fetch(root, url, name).await?)),
        }
    }
}

enum Snapshot<'a> {
    Directory(&'a Path),
    Git(git::Snapshot),
}
impl Snapshot<'_> {
    fn path(&self) -> &Path {
        match self {
            Self::Directory(dir) => dir,
            Self::Git(s) => &s.directory,
        }
    }
    fn origin(&self) -> Option<&git::Source> {
        match self {
            Self::Directory(_) => None,
            Self::Git(s) => Some(&s.source),
        }
    }
}

impl Installed {
    // 读取已装记录不应访问来源；只有管理员主动检查或替换时才需要它在线。
    fn source(&self) -> io::Result<Option<Input<'_>>> {
        match (&self.git, &self.directory) {
            (Some(git), None) if !self.fingerprint.unbound() => {
                git.validate()?;
                Ok(Some(git.input()))
            }
            (None, Some(dir)) if dir.is_absolute() => Ok(Some(Input::Directory(dir))),
            (None, None) => Ok(None),
            _ => Err(invalid("invalid installation source")),
        }
    }
}

async fn outdated(root: &Path, state: &StateFile, only: Option<&str>) -> io::Result<()> {
    if state.pending.is_some() {
        return Err(invalid("pending verification: recover first"));
    }
    if only.is_some_and(|id| !state.active.contains_key(id)) {
        return Err(invalid("unknown package"));
    }
    let mut failed = false;
    for (id, installed) in &state.active {
        if only.is_some_and(|name| name != id) {
            continue;
        }
        id.parse::<PackageId>()
            .map_err(|_| invalid("invalid package id"))?;
        let Some(source) = installed.source()? else {
            println!("{id} untracked");
            continue;
        };
        let check = async {
            let directory = storage::location(root, id, installed)?;
            let actual = crate::integrity::fingerprint(&directory)?;
            if !installed.fingerprint.unbound() && installed.fingerprint.label() != actual {
                return Err(invalid("installed package failed integrity check"));
            }
            let snapshot = source.fetch(root).await?;
            let (pkg, next) = storage::inspect(snapshot.path())?;
            if pkg.id().as_str() != id {
                return Err(invalid("source package ID changed"));
            }
            let status = if next == actual {
                "unchanged"
            } else {
                "changed"
            };
            println!(
                "{id} {status} installed={} candidate={} fingerprint={next}",
                installed.version, pkg.version
            );
            if let Some(git) = snapshot.origin() {
                git.describe();
            }
            if next != actual {
                let (previous, _) = storage::installed_manifest(&directory)?;
                println!("installed declarations:");
                describe(&previous);
                println!("candidate declarations:");
                describe(&pkg);
            }
            Ok(())
        }
        .await;
        if let Err(err) = check {
            failed = true;
            eprintln!("{id} unavailable: {err}");
        }
    }
    if failed {
        return Err(invalid("could not verify every requested source"));
    }
    Ok(())
}

/// 管理员通过 inspect 审查声明。安装不授予任何能力。
pub async fn execute(root: Root, args: &[&str]) -> io::Result<()> {
    let base = root.path();
    if let ["inspect", args @ ..] = args {
        let (source, rest) = Input::parse(args)?;
        if !rest.is_empty() {
            return Err(invalid("unexpected inspect arguments"));
        }
        let snapshot = source.fetch(base).await?;
        let (pkg, value) = storage::inspect(snapshot.path())?;
        describe(&pkg);
        if let Some(git) = snapshot.origin() {
            git.describe();
        }
        println!("fingerprint={value}");
        return Ok(());
    }
    if let ["outdated", tail @ ..] = args {
        let only = match tail {
            [] => None,
            [id] => Some(*id),
            _ => return Err(invalid("expected outdated [PACKAGE]")),
        };
        // 不回收历史版本、不写入 seen 或候选，不初始化空根的部署记录。
        if !base.join("state/deployment.json").try_exists()?
            && std::fs::read_dir(base.join("packages"))?.next().is_none()
        {
            return if only.is_some() {
                Err(invalid("unknown package"))
            } else {
                Ok(())
            };
        }
        return outdated(base, &storage::load(base)?, only).await;
    }
    let mut state = storage::load(base)?;
    storage::collect(base, &mut state)?;
    let Deployment {
        catalog: old,
        paths,
        isolated,
        legacy,
    } = state.deployment(base)?;
    if let Some(up) = &state.pending {
        let current = state
            .active
            .get(&up.package)
            .ok_or(invalid("missing upgrade target"))?;
        if current.token == up.previous.token {
            return Err(invalid("invalid upgrade journal"));
        }
        storage::location(base, &up.package, &up.previous)?;
        if !matches!(args, ["status"] | ["recover"] | ["run"]) {
            return Err(invalid("pending verification: recover first"));
        }
    }
    match args {
        ["set-requires", name, source] => {
            state.set_requires(&root, name, Path::new(source))?;
        }
        ["pin", id, "--approve", "--expected-fingerprint", approved] => {
            let pkg = state
                .active
                .get_mut(*id)
                .ok_or(invalid("unknown package"))?;
            if !pkg.fingerprint.unbound() {
                return Err(invalid("already bound; use an approved upgrade"));
            }
            let approval = Approval::parse(approved)?;
            approval.verify(&storage::location(base, id, pkg)?)?;
            pkg.fingerprint = approval;
            storage::save(base, &state)?;
        }
        [action @ ("install" | "upgrade"), args @ ..] => {
            let upgrade = *action == "upgrade";
            let (source, tracked, rest) = match args {
                ["--tracked", id, rest @ ..] if upgrade => {
                    let prior = state.active.get(*id).ok_or(invalid("unknown package"))?;
                    let source = prior
                        .source()?
                        .ok_or(invalid("package has no recorded source"))?;
                    (source, Some(*id), rest)
                }
                _ => {
                    let (source, rest) = Input::parse(args)?;
                    (source, None, rest)
                }
            };
            let rest = match (upgrade, rest) {
                (false, ["--approve", r @ ..]) | (true, ["--approve", "--compatible", r @ ..]) => r,
                _ => return Err(invalid("expected --approve and, for upgrade, --compatible")),
            };
            let approval = match rest {
                [] => Approval::default(),
                ["--expected-fingerprint", value] => Approval::parse(value)?,
                _ => return Err(invalid("expected --expected-fingerprint VALUE")),
            };
            if (tracked.is_some() || matches!(source, Input::Git(..))) && approval.unbound() {
                return Err(invalid(
                    "Git or tracked delivery requires --expected-fingerprint",
                ));
            }
            let snapshot = source.fetch(base).await?;
            if let Some(id) = tracked {
                let (pkg, fp) = storage::inspect(snapshot.path())?;
                if pkg.id().as_str() != id {
                    return Err(invalid("source package ID changed"));
                }
                if fp != approval.label() {
                    return Err(invalid("package fingerprint mismatch"));
                }
                if !isolated.contains(id) {
                    let prior = &state.active[id];
                    let same = if prior.fingerprint.unbound() {
                        crate::integrity::fingerprint(&storage::location(base, id, prior)?)? == fp
                    } else {
                        prior.fingerprint.label() == fp
                    };
                    if same {
                        // 比较不是批准：未绑定的记录仍需显式 pin。
                        println!("{id} unchanged fingerprint={fp}");
                        return Ok(());
                    }
                }
            }
            let directory = match &snapshot {
                Snapshot::Directory(dir) => Some(dir.canonicalize()?),
                Snapshot::Git(_) => None,
            };
            let (pkg, token, guard) = storage::stage(base, snapshot.path(), &approval)?;
            if tracked.is_some_and(|id| pkg.id().as_str() != id) {
                return Err(invalid("source package ID changed"));
            }
            let git = snapshot.origin().cloned();
            drop(snapshot);
            describe(&pkg);
            let id = pkg.id().to_string();
            let prior = state.active.get(&id);
            if upgrade != prior.is_some() {
                return Err(invalid(
                    "install requires absent package, upgrade requires installed package",
                ));
            }
            if approval.unbound() && prior.is_some_and(|p| !p.fingerprint.unbound()) {
                return Err(invalid("bound package requires --expected-fingerprint"));
            }
            let mut added = BTreeSet::new();
            let mut modules = BTreeMap::new();
            for m in pkg.modules() {
                let mut policy = Policy::default();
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
            let deployment = state.deployment(base)?;
            let new = &deployment.catalog;
            if deployment.isolated.contains(&id) {
                return Err(invalid("staged package failed integrity check"));
            }
            protect(&old, new)?;
            let waiting = blocked(new);
            for m in pkg.modules() {
                if waiting.contains_key(&m.id) {
                    return Err(invalid("resolve pending dependencies before upgrading"));
                }
                if added.contains(&m.id) {
                    root.initialize_data(m)?;
                }
                requirements::preflight(&root, &new[&m.id].module, &deployment.paths[&m.id])?;
            }
            // rename 已成功而 fsync 失败时也不能移除可能已经生效的程序。
            guard.keep();
            storage::save(base, &state)?;
            if upgrade {
                return console::run(root, state, deployment.catalog, deployment.paths, true).await;
            }
        }
        ["uninstall", id] | ["uninstall", id, "--cascade"] => {
            let removed = state.active.remove(*id).ok_or(invalid("unknown package"))?;
            if args.len() == 2 {
                protect(&old, &state.deployment(base)?.catalog)?;
            }
            storage::check_retirement(base, id, &removed)?;
            state.garbage.push((id.to_string(), removed));
            storage::save(base, &state)?;
            storage::collect(base, &mut state)?;
        }
        ["run"] | ["recover"] => {
            if args[0] == "recover" && state.pending.is_none() {
                return Ok(());
            }
            return console::run(root, state, old, paths, args[0] == "recover").await;
        }
        ["status"] => {
            for (id, p) in &state.active {
                let status = if isolated.contains(id) {
                    "quarantined"
                } else if p.fingerprint.unbound() {
                    "unbound"
                } else {
                    "verified"
                };
                println!(
                    "{id} {} integrity={status} fingerprint={}",
                    p.version,
                    p.fingerprint.label()
                );
                if let Some(source) = &p.git {
                    source.describe();
                } else if let Some(path) = &p.directory {
                    println!("directory={path:?}");
                }
                if legacy.contains(id) {
                    println!("{id} legacy_extensions=true");
                }
            }
            if let Some(u) = &state.pending {
                println!("verifying {} from {}", u.package, u.previous.version);
            }
            for (id, e) in &old {
                println!(
                    "{id} enabled={} {:?} allow_additional_requires={}",
                    e.enabled, e.grants, e.module.allow_additional_requires
                );
                state.show_requirements(id, &e.module);
            }
            for (id, needs) in blocked(&old) {
                println!("{id} waiting {needs:?}");
            }
        }
        _ => {
            let id = state.change(args)?;
            let deployment = state.deployment(base)?;
            // 隔离期间仍允许收紧现有策略；不得授权或启动未核对的程序。
            if !deployment.catalog.contains_key(&id) && matches!(args[0], "disable" | "revoke") {
                return storage::save(base, &state);
            }
            let entry = deployment.require(&id)?;
            if args[0] == "disable" && args.len() == 2 {
                protect(&old, &deployment.catalog)?;
            }
            if args[0] == "enable" {
                requirements::preflight(&root, &entry.module, &deployment.paths[&id])?;
            }
            storage::save(base, &state)?;
        }
    }
    Ok(())
}
