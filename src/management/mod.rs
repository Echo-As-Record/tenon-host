//! 仅供系统 CLI 使用。管理记录不进入模块协议。
mod console;
mod git;
mod help;
mod install;
mod plan;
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
pub use help::shell as help;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, IsTerminal},
    path::{Path, PathBuf},
};
pub use storage::init;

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
    fingerprint: Approval,
    modules: BTreeMap<String, Policy>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Upgrade {
    package: String,
    previous: Installed,
}
#[derive(Clone, Serialize, Deserialize)]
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
        let mut catalog = Catalog::new();
        let mut paths = Paths::new();
        for (id, pkg) in &self.active {
            pkg.source()?;
            // 完整性失败只移除该包的运行资格，不从异常目录读取声明或推导授权。
            let checked = (|| {
                let dir = storage::location(root, id, pkg)?;
                crate::deployment::owned(&dir, true)?;
                pkg.fingerprint.verify(&dir)?;
                let manifest = storage::installed_manifest(&dir)?;
                Ok::<_, io::Error>((dir, manifest))
            })();
            let (dir, manifest) = match checked {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("tenon: quarantined {id}: {e}");
                    isolated.insert(id.clone());
                    continue;
                }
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
        })
    }
    fn remove_package(
        &mut self,
        base: &Path,
        id: &str,
        old: &Catalog,
        cascade: bool,
    ) -> io::Result<Deployment> {
        let removed = self.active.remove(id).ok_or(invalid("unknown package"))?;
        let deployment = self.deployment(base)?;
        if !cascade {
            protect(old, &deployment.catalog)?;
        }
        storage::check_retirement(base, id, &removed)?;
        self.garbage.push((id.to_string(), removed));
        Ok(deployment)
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
            (Some(git), None) => {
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
    let table = io::stdout().is_terminal() && only.is_none();
    let mut changed = 0;
    if table {
        println!(
            "{:<28} {:<16} {:<16} STATUS",
            "PACKAGE", "INSTALLED", "CANDIDATE"
        );
    }
    for (id, installed) in &state.active {
        if only.is_some_and(|name| name != id) {
            continue;
        }
        id.parse::<PackageId>()
            .map_err(|_| invalid("invalid package id"))?;
        let row = |candidate: &str, status: &str| {
            println!(
                "{id:<28} {:<16} {candidate:<16} {status}",
                installed.version
            );
        };
        let Some(source) = installed.source()? else {
            if table {
                row("-", "untracked");
            } else {
                println!("{id} untracked");
            }
            continue;
        };
        let check = async {
            let directory = storage::location(root, id, installed)?;
            let actual = crate::integrity::fingerprint(&directory)?;
            if installed.fingerprint.label() != actual {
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
            if table {
                changed += usize::from(next != actual);
                row(&pkg.version.to_string(), status);
                return Ok(());
            }
            println!(
                "{id} {status} installed={} candidate={} fingerprint={next}",
                installed.version, pkg.version
            );
            if let Some(git) = snapshot.origin() {
                git.describe();
            }
            if next != actual {
                let previous = storage::installed_manifest(&directory)?;
                println!("installed declarations:");
                describe(&previous);
                println!("candidate declarations:");
                describe(&pkg);
            }
            Ok(())
        }
        .await;
        if let Err(err) = check {
            if table {
                row("-", "unavailable");
            }
            failed = true;
            eprintln!("{id} unavailable: {err}");
        }
    }
    if table {
        println!("Changed packages: {changed}");
    }
    if failed {
        return Err(invalid("could not verify every requested source"));
    }
    Ok(())
}

/// 管理命令只在取得运行根独占锁后执行。
pub async fn execute(root: Root, args: &[&str]) -> io::Result<()> {
    let base = root.path();
    let mut state = storage::load(base)?;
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
        return outdated(base, &state, only).await;
    }
    storage::collect(base, &mut state)?;
    let Deployment {
        catalog: old,
        paths,
        isolated,
    } = state.deployment(base)?;
    let launch = matches!(
        args,
        ["run" | "recover"] | ["run" | "recover", "--inherit-proxy"]
    );
    if let Some(up) = &state.pending {
        let current = state
            .active
            .get(&up.package)
            .ok_or(invalid("missing upgrade target"))?;
        if current.token == up.previous.token {
            return Err(invalid("invalid upgrade journal"));
        }
        storage::location(base, &up.package, &up.previous)?;
        if !launch && args != ["status"] {
            return Err(invalid("pending verification: recover first"));
        }
    }
    match args {
        ["set-requires", name, source] => {
            state.set_requires(&root, name, Path::new(source))?;
        }
        [action @ ("install" | "upgrade"), args @ ..] => {
            return install::apply(root, state, old, *action == "upgrade", args).await;
        }
        ["uninstall", id] | ["uninstall", id, "--cascade"] => {
            state.remove_package(base, id, &old, args.len() == 3)?;
            storage::save(base, &state)?;
            storage::collect(base, &mut state)?;
        }
        _ if launch => {
            if args[0] == "recover" && state.pending.is_none() {
                return Ok(());
            }
            return console::run(
                root,
                state,
                old,
                paths,
                args[0] == "recover",
                args.len() == 2,
            )
            .await;
        }
        ["status"] => {
            for (id, p) in &state.active {
                let status = if isolated.contains(id) {
                    "quarantined"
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
