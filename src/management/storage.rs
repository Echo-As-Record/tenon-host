//! 同文件系统内先持久化程序，再原子发布自描述的部署记录。
use super::*;
use crate::deployment::{directory, owned};
use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
};

fn nonce() -> io::Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
fn sync(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

pub(super) fn save(root: &Path, state: &StateFile) -> io::Result<()> {
    let dir = root.join("state");
    let tmp = dir.join(nonce()?);
    let bytes = serde_json::to_vec(state)?;
    if bytes.len() > 8388608 {
        return Err(invalid("state too large"));
    }
    let mut f = OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(&tmp)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    fs::rename(tmp, dir.join("deployment.json"))?;
    sync(&dir)?;
    sync(root)
}
pub(super) fn load(root: &Path) -> io::Result<StateFile> {
    let path = root.join("state/deployment.json");
    match owned(&path, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if fs::read_dir(root.join("packages"))?.next().is_some() {
                return Err(invalid("missing installation state"));
            }
            let empty = StateFile {
                format: 1,
                active: BTreeMap::new(),
                pending: None,
                garbage: vec![],
            };
            save(root, &empty)?;
            return Ok(empty);
        }
        r => r?,
    }
    let mut bytes = vec![];
    File::open(path)?.take(8388609).read_to_end(&mut bytes)?;
    if bytes.len() > 8388608 {
        return Err(invalid("state too large"));
    }
    let state: StateFile =
        serde_json::from_slice(&bytes).map_err(|_| invalid("corrupt installation state"))?;
    if state.format != 1 {
        return Err(invalid("unknown state format"));
    }
    Ok(state)
}

fn copy_tree(source: &Path, target: &Path, depth: usize) -> io::Result<()> {
    if depth > crate::integrity::MAX_DEPTH || !source.symlink_metadata()?.is_dir() {
        return Err(invalid("invalid package directory"));
    }
    fs::create_dir(target)?;
    for child in fs::read_dir(source)? {
        let child = child?;
        let to = target.join(child.file_name());
        let meta = child.path().symlink_metadata()?;
        if meta.is_dir() {
            copy_tree(&child.path(), &to, depth + 1)?;
        } else if meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o6000 == 0 {
            let mut input = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(child.path())?;
            let mut output = OpenOptions::new()
                .create_new(true)
                .mode(0o600)
                .write(true)
                .open(to)?;
            io::copy(&mut input, &mut output)?;
            output.set_permissions(Permissions::from_mode(if meta.mode() & 0o111 != 0 {
                0o500
            } else {
                0o400
            }))?;
            output.sync_all()?;
        } else {
            return Err(invalid("links, privileged and special files forbidden"));
        }
    }
    if depth > 0 {
        fs::set_permissions(target, Permissions::from_mode(0o500))?;
    }
    sync(target)
}

pub(super) fn manifest(p: &Path) -> io::Result<PackageManifest> {
    let pkg = PackageManifest::read_from(p).map_err(|error| {
        if matches!(error, crate::manifest::LoadError::RemovedExtensions { .. }) {
            invalid("modules.extensions is no longer accepted; migrate to service contracts")
        } else {
            invalid("invalid package manifest")
        }
    })?;
    check_entry(p, &pkg)?;
    Ok(pkg)
}

pub(super) fn installed_manifest(p: &Path) -> io::Result<(PackageManifest, bool)> {
    let (pkg, legacy) =
        PackageManifest::read_installed(p).map_err(|_| invalid("invalid installed manifest"))?;
    check_entry(p, &pkg)?;
    Ok((pkg, legacy))
}

fn check_entry(p: &Path, pkg: &PackageManifest) -> io::Result<()> {
    pkg.check_protocols(&["1.0".parse().unwrap()])
        .map_err(|_| invalid("incompatible protocol"))?;
    for m in pkg.modules() {
        let path = p.join(m.command.program());
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.mode() & 0o100 == 0 || !path.canonicalize()?.starts_with(p) {
            return Err(invalid("invalid package entry"));
        }
    }
    Ok(())
}

pub(super) struct Stage(Option<PathBuf>);
impl Stage {
    pub(super) fn keep(mut self) {
        self.0 = None;
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = remove_program(&path);
        }
    }
}
pub(super) fn stage(
    root: &Path,
    source: &Path,
    approval: &Approval,
) -> io::Result<(PackageManifest, String, Stage)> {
    let base = root.join("packages");
    if !source.symlink_metadata()?.is_dir() || base.starts_with(source.canonicalize()?) {
        return Err(invalid("invalid source directory"));
    }
    let token = nonce()?;
    let staging = base.join(format!(".stage-{token}"));
    if staging.try_exists()? {
        return Err(invalid("staging collision"));
    }
    let mut guard = Stage(Some(staging.clone()));
    copy_tree(source, &staging, 0)?;
    approval.verify(&staging)?;
    let pkg = manifest(&staging)?;
    let parent = base.join(pkg.id().as_str());
    directory(&parent)?;
    let target = parent.join(format!("{}-{token}", pkg.version));
    fs::rename(&staging, &target)?;
    guard.0 = Some(target.clone());
    fs::set_permissions(&target, Permissions::from_mode(0o500))?;
    sync(&target)?;
    sync(&parent)?;
    sync(&base)?;
    Ok((pkg, token, guard))
}

pub(super) fn location(root: &Path, id: &str, pkg: &Installed) -> io::Result<PathBuf> {
    id.parse::<PackageId>()
        .map_err(|_| invalid("invalid package id"))?;
    pkg.version
        .parse::<SoftwareVersion>()
        .map_err(|_| invalid("invalid package version"))?;
    if pkg.token.len() != 32 || !pkg.token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("invalid package location"));
    }
    let parent = root.join("packages").join(id);
    owned(&parent, true)?;
    Ok(parent.join(format!("{}-{}", pkg.version, pkg.token)))
}

/// 写入回收意图之前检查目标，避免已隔离的非目录在下次管理命令中阻塞整个运行根。
/// 不会跟随悬空链接；程序已不存在则没有待清理的文件。
pub(super) fn check_retirement(root: &Path, id: &str, pkg: &Installed) -> io::Result<()> {
    let path = location(root, id, pkg)?;
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => Ok(()),
        _ => Err(invalid(
            "unsafe retired package path; restore the directory first",
        )),
    }
}

fn remove_program(path: &Path) -> io::Result<()> {
    if !path.symlink_metadata()?.is_dir() {
        return Err(invalid("invalid program directory"));
    }
    fs::set_permissions(path, Permissions::from_mode(0o700))?;
    for child in fs::read_dir(path)? {
        let child = child?;
        if child.file_type()?.is_dir() {
            remove_program(&child.path())?
        } else {
            fs::remove_file(child.path())?
        }
    }
    fs::remove_dir(path)
}
pub(super) fn collect(root: &Path, state: &mut StateFile) -> io::Result<()> {
    if state.garbage.is_empty() {
        return Ok(());
    }
    for (id, pkg) in &state.garbage {
        if state.active.get(id).is_some_and(|p| p.token == pkg.token) || state.pending.is_some() {
            return Err(invalid("unsafe cleanup record"));
        }
        let path = location(root, id, pkg)?;
        if path.try_exists()? {
            remove_program(&path)?;
        }
        sync(path.parent().unwrap())?;
    }
    state.garbage.clear();
    save(root, state)
}
