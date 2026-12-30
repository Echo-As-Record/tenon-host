//! 部署者提交整份补充列表；原始包声明、部署补充和授权集合分别保存。
use super::*;
use crate::{deployment::owned, identity::ServiceId, version::ServiceVersion};
use serde_json::json;
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt};

const INPUT_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Additional {
    service: String,
    version: String,
}

fn read(path: &Path) -> io::Result<Vec<Additional>> {
    owned(path, false)?;
    let mut bytes = Vec::new();
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?
        .take(INPUT_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > INPUT_LIMIT {
        return Err(invalid("additional requirements exceed 1 MiB"));
    }
    // 空文件和拼错字段不是清空指令。只接受明确提供的数组。
    // serde 可把位置数组反序列化为结构体。必须先检验表的形状，不能靠字段顺序解释。
    let mut doc: toml::Table =
        toml::from_slice(&bytes).map_err(|_| invalid("invalid requirements TOML"))?;
    let Some(toml::Value::Array(items)) = doc.remove("additional_requires") else {
        return Err(invalid("expected additional_requires array"));
    };
    if !doc.is_empty() {
        return Err(invalid("unknown deployment field"));
    }
    items
        .into_iter()
        .map(|value| {
            if !value.is_table() {
                return Err(invalid("additional requirement must be a table"));
            }
            value
                .try_into()
                .map_err(|_| invalid("expected service and version only"))
        })
        .collect()
}

impl Policy {
    pub(super) fn effective(&self, module: &ModuleManifest) -> io::Result<ModuleManifest> {
        let extra = self
            .additional_requires
            .iter()
            .map(|item| {
                let service = item
                    .service
                    .parse::<ServiceId>()
                    .map_err(|_| invalid("invalid additional service"))?;
                let version = item
                    .version
                    .parse::<ServiceVersion>()
                    .map_err(|_| invalid("invalid additional service version"))?;
                Ok((service, version))
            })
            .collect::<io::Result<Vec<_>>>()?;
        module
            .with_additional_requires(&extra)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub(super) fn retain_consume(&mut self, old: &ModuleManifest, new: &ModuleManifest) {
        // 只继承旧许可。次版本和可选性改变可行性，不改变许可所属的契约主版本。
        let majors: BTreeMap<_, _> = old
            .requires
            .iter()
            .map(|r| (&r.service, r.version.major))
            .collect();
        let compatible: BTreeSet<_> = new
            .requires
            .iter()
            .filter(|r| majors.get(&r.service) == Some(&r.version.major))
            .map(|r| r.service.as_str())
            .collect();
        self.consume
            .retain(|name| compatible.contains(name.as_str()));
    }

    fn replace_additional(&mut self, items: Vec<Additional>) {
        // 同一服务换版本也必须重新授权。只保留完全相同的旧补充项和未涉及的固有授权。
        let keep: BTreeSet<_> = items.iter().map(|r| (&r.service, &r.version)).collect();
        for old in &self.additional_requires {
            if !keep.contains(&(&old.service, &old.version)) {
                self.consume.remove(&old.service);
            }
        }
        self.additional_requires = items;
    }
}

impl StateFile {
    pub(super) fn set_requires(&mut self, root: &Root, name: &str, path: &Path) -> io::Result<()> {
        let id: ModuleId = name.parse().map_err(|_| invalid("invalid module"))?;
        let policy = self
            .active
            .values_mut()
            .find_map(|pkg| pkg.modules.get_mut(name))
            .ok_or(invalid("unknown module"))?;
        policy.replace_additional(read(path)?);
        // 仅更改内存中的候选；完整校验过后再原子发布，不保存外部文件路径。
        let deployment = self.deployment(root.path())?;
        preflight(
            root,
            &deployment.require(&id)?.module,
            &deployment.paths[&id],
        )?;
        storage::save(root.path(), self)
    }

    pub(super) fn show_requirements(&self, id: &ModuleId, module: &ModuleManifest) {
        let p = self
            .active
            .values()
            .find_map(|p| p.modules.get(id.as_str()))
            .expect("validated deployment");
        let extras: BTreeSet<_> = p
            .additional_requires
            .iter()
            .map(|item| item.service.as_str())
            .collect();
        for r in &module.requires {
            let source = if extras.contains(r.service.as_str()) {
                "deployment"
            } else {
                "manifest"
            };
            println!(
                "{id} requires {} {} optional={} source={source} granted={}",
                r.service,
                r.version,
                r.optional,
                p.consume.contains(r.service.as_str())
            );
        }
    }
}

/// 在没有 Ready 提供者时，依赖名称、版本和空快照也必须装入初始化帧。
pub(super) fn preflight(root: &Root, module: &ModuleManifest, path: &Path) -> io::Result<()> {
    let mut launch = root.prepare(module, path)?;
    let snapshots: Vec<_> = module
        .requires
        .iter()
        .map(|r| {
            json!({
                "service": r.service.as_str(), "version": r.version.to_string(),
                "revision": 1, "bindings": []
            })
        })
        .collect();
    launch.params["dependencies"] = serde_json::Value::Array(snapshots);
    crate::rpc::encode(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "tenon.initialize", "params": launch.context()
    }))?;
    Ok(())
}
