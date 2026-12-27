//! Linux 部署根目录及每次启动的只读交付快照。
use crate::manifest::ModuleManifest;
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(crate) fn owned(path: &Path, directory: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    // SAFETY: geteuid 无参数，无内存前置条件。
    if (if directory {
        !meta.is_dir()
    } else {
        !meta.is_file() || meta.nlink() != 1
    }) || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o022 != 0
    {
        return Err(invalid("expected trusted owner, type and permissions"));
    }
    Ok(())
}
pub(crate) fn directory(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        r => r?,
    }
    owned(path, true)
}

fn json_value(v: toml::Value) -> io::Result<Value> {
    use toml::Value::*;
    Ok(match v {
        String(s) => Value::String(s),
        Boolean(b) => json!(b),
        Integer(i) if i.unsigned_abs() <= 9007199254740991 => json!(i),
        Float(f) if f.is_finite() => json!(f),
        Array(a) => Value::Array(a.into_iter().map(json_value).collect::<io::Result<_>>()?),
        Table(t) => Value::Object(
            t.into_iter()
                .map(|(k, v)| Ok((k, json_value(v)?)))
                .collect::<io::Result<_>>()?,
        ),
        _ => return Err(invalid("unsupported deployment value")),
    })
}
fn config(path: &Path) -> io::Result<Value> {
    match owned(path, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
        r => r?,
    }
    let mut bytes = Vec::new();
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?
        .take(1048577)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 1048576 {
        return Err(invalid("configuration exceeds 1 MiB"));
    }
    let table =
        toml::from_slice::<toml::Table>(&bytes).map_err(|_| invalid("invalid deployment TOML"))?;
    json_value(toml::Value::Table(table))
}

pub struct Root {
    path: PathBuf,
    _lock: File,
    settings: Value,
}
impl Root {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        directory(path.as_ref())?;
        let path = path.as_ref().canonicalize()?;
        let lock = File::open(&path)?;
        lock.try_lock()?;
        let settings = config(&path.join("tenon.toml"))?;
        if settings != json!({}) {
            return Err(invalid("unknown host setting"));
        }
        // 管理状态存在后，不把数据盘失联误当成首次部署。
        let data = path.join("data");
        if path.join("state/deployment.json").try_exists()? {
            owned(&data, true)?;
        } else {
            directory(&data)?;
        }
        for name in [
            "packages", "config", "cache", "run", "secrets", "state", "logs",
        ] {
            directory(&path.join(name))?;
        }
        Ok(Self {
            path,
            _lock: lock,
            settings,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn settings(&self) -> &Value {
        &self.settings
    }

    /// 仅由安装方为新增模块调用；重装时复用保留的数据，绝不清空。
    pub fn initialize_data(&self, module: &ModuleManifest) -> io::Result<()> {
        let parent = self.path.join("data");
        owned(&parent, true)?;
        directory(&parent.join(module.id.as_str()))?;
        File::open(parent)?.sync_all()
    }

    pub(crate) fn check_data(&self, module: &ModuleManifest) -> io::Result<()> {
        let parent = self.path.join("data");
        owned(&parent, true)?;
        owned(&parent.join(module.id.as_str()), true)
            .map_err(|e| io::Error::new(e.kind(), "module data directory missing or untrusted"))
    }

    pub fn prepare(&self, module: &ModuleManifest, package: &Path) -> io::Result<Launch> {
        let id = module.id.as_str();
        let config = config(&self.path.join("config").join(format!("{id}.toml")))?;
        let package = package.canonicalize()?;
        let program = package.join(module.command.program()).canonicalize()?;
        let meta = program.metadata()?;
        if !program.starts_with(&package) || !meta.is_file() || meta.mode() & 0o111 == 0 {
            return Err(invalid("invalid executable"));
        }
        let data = self.path.join("data").join(id);
        let cache = self.path.join("cache").join(id);
        self.check_data(module)?;
        directory(&cache)?;
        let mut nonce = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let instance = format!("r{:032x}", u128::from_ne_bytes(nonce));
        let runtime = self.path.join("run").join(&instance);
        for p in [&package, &data, &cache, &runtime] {
            p.to_str().ok_or(invalid("non UTF-8 resource path"))?;
        }
        DirBuilder::new().mode(0o700).create(&runtime)?;
        let mut command = Command::new(program);
        command
            .current_dir(&package)
            .args(module.command.args())
            .env_clear()
            .env("TENON_MODULE_CACHE", &cache);
        let params = json!({"protocol":module.protocol.to_string(),"module":{"id":id,"version":module.version.to_string()},
 "instance":instance,"config":config,"resources":{"package":package,"data":data,"cache":cache,"runtime":runtime},"dependencies":[]});
        Ok(Launch {
            command,
            pipe: module.pipe,
            params,
            runtime,
        })
    }
}

pub struct Launch {
    pub(crate) pipe: bool,
    command: Command,
    pub(crate) params: Value,
    runtime: PathBuf,
}
impl Launch {
    pub fn context(&self) -> &Value {
        &self.params
    }
    pub fn command(&self) -> &Command {
        &self.command
    }
}
impl Drop for Launch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.runtime);
    }
}
