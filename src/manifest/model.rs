use super::ManifestError;
use crate::{
    identity::{ModuleId, PackageId, ServiceId},
    version::{OfferedVersions, ProtocolVersion, ServiceVersion, SoftwareVersion},
};
use std::collections::{BTreeMap, BTreeSet};

/// 描述文件的格式代际，与软件版本和通信协议版本无关。
pub const MANIFEST_VERSION: i64 = 1;

/// 包内的程序入口和独立参数。只检查 Linux 路径的字面形式，不访问文件系统。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec(Vec<String>);

impl CommandSpec {
    /// 入口必须显式包含路径分隔符，如 `./worker` 或 `bin/worker`。
    /// 后续参数不按路径解释，不展开变量或拆词。
    pub fn new(command: Vec<String>) -> Result<Self, ManifestError> {
        let program = command.first().ok_or(ManifestError::MissingProgram)?;
        if let Some(index) = command.iter().position(|s| s.contains('\0')) {
            return Err(ManifestError::NulInCommand { index });
        }
        if program.starts_with('/')
            || !program.contains('/')
            || program.ends_with('/')
            || program.ends_with("/.")
            || program.split('/').any(|part| part == "..")
        {
            return Err(ManifestError::InvalidProgram);
        }
        Ok(Self(command))
    }

    pub fn program(&self) -> &str {
        &self.0[0]
    }

    pub fn args(&self) -> &[String] {
        &self.0[1..]
    }
}

/// 消费者对一项服务的最低版本要求。可选与否不改变版本匹配规则。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRequirement {
    pub service: ServiceId,
    pub version: ServiceVersion,
    pub optional: bool,
}

/// 单个模块的核心声明。组装软件包时检查归属和依赖唯一性。
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleManifest {
    pub id: ModuleId,
    pub version: SoftwareVersion,
    pub name: Option<String>,
    pub description: Option<String>,
    pub protocol: ProtocolVersion,
    pub command: CommandSpec,
    /// 单次启动预算（毫秒）；未声明时沿用宿主设置。
    pub startup_timeout_ms: Option<u64>,
    /// 显式使用 Linux Pipe 1.0 端点通道，不授予额外服务许可。
    pub pipe: bool,
    pub provides: BTreeMap<ServiceId, OfferedVersions>,
    pub requires: Vec<ServiceRequirement>,
    /// 允许部署者补充明确的可选需求；本身不授予任何服务的使用许可。
    pub allow_additional_requires: bool,
}

impl ModuleManifest {
    pub(crate) fn check_startup_timeout(&self) -> Result<(), ManifestError> {
        if self
            .startup_timeout_ms
            .is_some_and(|ms| !(1000..=600_000).contains(&ms))
        {
            return Err(ManifestError::InvalidStartupTimeout(self.id.clone()));
        }
        Ok(())
    }

    /// 从原始声明生成独立的部署副本。补充项没有必要性和提供者参数。
    pub fn with_additional_requires(
        &self,
        extra: &[(ServiceId, ServiceVersion)],
    ) -> Result<Self, ManifestError> {
        if !extra.is_empty() && !self.allow_additional_requires {
            return Err(ManifestError::AdditionalRequiresDenied(self.id.clone()));
        }
        let mut effective = self.clone();
        let mut seen: BTreeSet<_> = self.requires.iter().map(|r| &r.service).collect();
        for (service, version) in extra {
            if !seen.insert(service) {
                return Err(ManifestError::DuplicateRequirement {
                    module: self.id.clone(),
                    service: service.clone(),
                });
            }
            effective.requires.push(ServiceRequirement {
                service: service.clone(),
                version: *version,
                optional: true,
            });
        }
        Ok(effective)
    }
}

/// 已检查包内一致性的核心描述。包身份和模块列表仅允许只读访问。
#[derive(Debug, Clone, PartialEq)]
pub struct PackageManifest {
    id: PackageId,
    pub version: SoftwareVersion,
    pub name: Option<String>,
    pub description: Option<String>,
    pub(super) files: Option<Vec<String>>,
    modules: Vec<ModuleManifest>,
}

impl PackageManifest {
    /// 输入为完整身份。保留模块声明顺序，不要求依赖的提供者位于本包内。
    pub fn new(
        manifest_version: i64,
        id: PackageId,
        version: SoftwareVersion,
        modules: Vec<ModuleManifest>,
    ) -> Result<Self, ManifestError> {
        if manifest_version != MANIFEST_VERSION {
            return Err(ManifestError::UnsupportedFormat(manifest_version));
        }
        if modules.is_empty() {
            return Err(ManifestError::NoModules);
        }
        let mut seen = BTreeSet::new();
        for module in &modules {
            module.check_startup_timeout()?;
            let owner = module.id.as_str().rsplit_once('.').map(|(pkg, _)| pkg);
            if owner != Some(id.as_str()) {
                return Err(ManifestError::ForeignModule(module.id.clone()));
            }
            if !seen.insert(&module.id) {
                return Err(ManifestError::DuplicateModule(module.id.clone()));
            }
            let mut required = BTreeSet::new();
            for requirement in &module.requires {
                if !required.insert(&requirement.service) {
                    return Err(ManifestError::DuplicateRequirement {
                        module: module.id.clone(),
                        service: requirement.service.clone(),
                    });
                }
            }
        }
        Ok(Self {
            id,
            version,
            name: None,
            description: None,
            files: None,
            modules,
        })
    }

    pub fn id(&self) -> &PackageId {
        &self.id
    }

    /// 源码交付范围。None 表示完整目录；根清单始终交付。
    pub fn files(&self) -> Option<&[String]> {
        self.files.as_deref()
    }

    pub fn modules(&self) -> &[ModuleManifest] {
        &self.modules
    }
}
