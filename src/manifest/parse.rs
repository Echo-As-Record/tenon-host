use super::{
    CommandSpec, LoadError, MANIFEST_VERSION, ManifestError, ModuleManifest, PackageManifest,
    ServiceRequirement,
};
use crate::{
    identity::{Namespace, PackageId, ServiceId},
    version::OfferedVersions,
};
use std::{collections::BTreeMap, fs, io::Read, path::Path, str::FromStr};
use toml::{Table, Value};

/// 本地读取器的输入上限（1 MiB），与 RPC 帧大小无关。
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

impl PackageManifest {
    /// 只读包根目录的 package.toml；不查找、加载或启动其中声明的程序。
    pub fn read_from(root: impl AsRef<Path>) -> Result<Self, LoadError> {
        let path = root.as_ref().join("package.toml");
        if !fs::symlink_metadata(&path)
            .map_err(LoadError::Io)?
            .is_file()
        {
            return Err(LoadError::NotRegularFile);
        }
        let file = fs::File::open(path).map_err(LoadError::Io)?;
        let mut bytes = Vec::new();
        file.take(MAX_MANIFEST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(LoadError::Io)?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(LoadError::TooLarge);
        }
        let text = std::str::from_utf8(&bytes).map_err(|e| LoadError::InvalidUtf8 {
            offset: e.valid_up_to(),
        })?;
        text.parse()
    }
}

impl FromStr for PackageManifest {
    type Err = LoadError;

    fn from_str(text: &str) -> Result<Self, LoadError> {
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(LoadError::TooLarge);
        }
        let mut root = text.parse::<Table>().map_err(|e| LoadError::Syntax {
            // 解析器的偏移按字节计，面向读者的列号按字符计。
            location: e
                .span()
                .and_then(|span| text.get(..span.start))
                .map(|before| {
                    let line = before.bytes().filter(|b| *b == b'\n').count() + 1;
                    let column = before
                        .rsplit('\n')
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .count()
                        + 1;
                    (line, column)
                }),
        })?;
        // 先选择格式代际，不能用第一版字段规则解释未来的格式。
        let Some(Value::Integer(format)) = root.remove("manifest_version") else {
            return Err(field("manifest_version", "必须显式提供整数"));
        };
        if format != MANIFEST_VERSION {
            return Err(invalid(
                "manifest_version",
                ManifestError::UnsupportedFormat(format),
            ));
        }
        let Some(Value::Table(mut package)) = root.remove("package") else {
            return Err(field("package", "缺少软件包表或类型错误"));
        };
        let Some(Value::Array(modules)) = root.remove("modules") else {
            return Err(field("modules", "缺少模块数组或类型错误"));
        };
        finish(root, "")?;

        let namespace: Namespace = required(&mut package, "package", "namespace")?;
        let local: String = required(&mut package, "package", "id")?;
        let id: PackageId = parse(&format!("{namespace}.{local}"), "package.id")?;
        let version = required(&mut package, "package", "version")?;
        let name = display_text(&mut package, "package", "name")?;
        let description = display_text(&mut package, "package", "description")?;
        finish(package, "package.")?;

        let modules = modules
            .into_iter()
            .enumerate()
            .map(|(i, value)| module(&id, value, &format!("modules[{i}]")))
            .collect::<Result<_, _>>()?;
        let mut manifest =
            Self::new(format, id, version, modules).map_err(|e| invalid("modules", e))?;
        manifest.name = name;
        manifest.description = description;
        Ok(manifest)
    }
}

fn module(package: &PackageId, value: Value, path: &str) -> Result<ModuleManifest, LoadError> {
    let Value::Table(mut data) = value else {
        return Err(field(path, "模块必须是表"));
    };
    let local: String = required(&mut data, path, "id")?;
    let id = parse(&format!("{package}.{local}"), &format!("{path}.id"))?;
    let version = required(&mut data, path, "version")?;
    let protocol = required(&mut data, path, "protocol")?;
    let command_path = format!("{path}.command");
    let command = data
        .remove("command")
        .ok_or_else(|| field(&command_path, "缺少启动命令"))?;
    let command = CommandSpec::new(strings(command, &command_path)?).map_err(|source| {
        let path = match source {
            ManifestError::InvalidProgram => format!("{command_path}[0]"),
            ManifestError::NulInCommand { index } => format!("{command_path}[{index}]"),
            _ => command_path,
        };
        LoadError::Invalid { path, source }
    })?;
    let name = display_text(&mut data, path, "name")?;
    let description = display_text(&mut data, path, "description")?;

    let mut provides = BTreeMap::new();
    for (key, value) in optional_table(&mut data, path, "provides")? {
        let service: ServiceId = parse(&key, &format!("{path}.provides"))?;
        let at = format!("{path}.provides.\"{service}\"");
        let versions = strings(value, &at)?
            .into_iter()
            .enumerate()
            .map(|(i, s)| parse(&s, &format!("{at}[{i}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let offered = OfferedVersions::new(versions).map_err(|e| field(&at, e.to_string()))?;
        provides.insert(service, offered);
    }
    let allow_additional_requires = match data.remove("allow_additional_requires") {
        None => false,
        Some(Value::Boolean(value)) => value,
        _ => {
            return Err(field(
                &format!("{path}.allow_additional_requires"),
                "应为布尔值",
            ));
        }
    };
    let mut requires = Vec::new();
    if let Some(value) = data.remove("requires") {
        let Value::Array(items) = value else {
            return Err(field(&format!("{path}.requires"), "应为依赖表数组"));
        };
        for (i, item) in items.into_iter().enumerate() {
            requires.push(requirement(item, &format!("{path}.requires[{i}]"))?);
        }
    }
    let mut extensions = BTreeMap::new();
    for (key, value) in optional_table(&mut data, path, "extensions")? {
        let ns: Namespace = parse(&key, &format!("{path}.extensions"))?;
        let Value::Table(extension) = value else {
            return Err(field(&format!("{path}.extensions.{ns}"), "扩展必须是表"));
        };
        extensions.insert(ns, extension);
    }
    finish(data, &format!("{path}."))?;
    Ok(ModuleManifest {
        id,
        version,
        name,
        description,
        protocol,
        command,
        provides,
        requires,
        allow_additional_requires,
        extensions,
    })
}

fn requirement(value: Value, path: &str) -> Result<ServiceRequirement, LoadError> {
    let Value::Table(mut data) = value else {
        return Err(field(path, "依赖必须是表"));
    };
    let service = required(&mut data, path, "service")?;
    let version = required(&mut data, path, "version")?;
    let optional = match data.remove("optional") {
        None => false,
        Some(Value::Boolean(value)) => value,
        _ => return Err(field(&format!("{path}.optional"), "应为布尔值")),
    };
    finish(data, &format!("{path}."))?;
    Ok(ServiceRequirement {
        service,
        version,
        optional,
    })
}

fn parse<T: FromStr>(text: &str, path: &str) -> Result<T, LoadError>
where
    T::Err: std::fmt::Display,
{
    text.parse::<T>()
        .map_err(|error| field(path, error.to_string()))
}

fn required<T: FromStr>(data: &mut Table, path: &str, key: &str) -> Result<T, LoadError>
where
    T::Err: std::fmt::Display,
{
    let at = format!("{path}.{key}");
    match data.remove(key) {
        Some(Value::String(text)) => parse(&text, &at),
        Some(_) => Err(field(&at, "应为字符串")),
        None => Err(field(&at, "缺少必填字段")),
    }
}

fn display_text(data: &mut Table, path: &str, key: &str) -> Result<Option<String>, LoadError> {
    match data.remove(key) {
        Some(Value::String(text)) => Ok(Some(text)),
        None => Ok(None),
        _ => Err(field(&format!("{path}.{key}"), "应为字符串")),
    }
}

fn optional_table(data: &mut Table, path: &str, key: &str) -> Result<Table, LoadError> {
    match data.remove(key) {
        Some(Value::Table(table)) => Ok(table),
        None => Ok(Table::new()),
        _ => Err(field(&format!("{path}.{key}"), "应为表")),
    }
}

fn strings(value: Value, path: &str) -> Result<Vec<String>, LoadError> {
    let Value::Array(items) = value else {
        return Err(field(path, "应为字符串数组"));
    };
    items
        .into_iter()
        .enumerate()
        .map(|(i, v)| match v {
            Value::String(s) => Ok(s),
            _ => Err(field(&format!("{path}[{i}]"), "应为字符串")),
        })
        .collect()
}

// 已知字段逐个取走；只在内核表上检查剩余键，不进入应用扩展内容。
fn finish(data: Table, prefix: &str) -> Result<(), LoadError> {
    if let Some(key) = data.keys().next() {
        return Err(field(
            &format!("{prefix}{}", key.escape_debug()),
            "未知内核字段",
        ));
    }
    Ok(())
}

fn field(path: &str, reason: impl Into<String>) -> LoadError {
    LoadError::Field {
        path: path.to_owned(),
        reason: reason.into(),
    }
}

fn invalid(path: &str, source: ManifestError) -> LoadError {
    LoadError::Invalid {
        path: path.to_owned(),
        source,
    }
}
