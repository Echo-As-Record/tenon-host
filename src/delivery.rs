//! 本地交付视图。按分量选择，检查和复制使用同一棵树；落盘后不再筛选。
use crate::{deployment::invalid, manifest::PackageManifest};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

pub(crate) const MAX_DEPTH: usize = 64;

#[derive(Default)]
pub(crate) struct Selection {
    recursive: bool,
    directory_only: bool,
    children: BTreeMap<OsString, Self>,
}

impl Selection {
    pub fn all() -> Self {
        Self {
            recursive: true,
            ..Self::default()
        }
    }

    pub fn source(pkg: &PackageManifest) -> io::Result<Self> {
        let Some(files) = pkg.files() else {
            return Ok(Self::all());
        };
        let mut root = Self::default();
        root.children.insert("package.toml".into(), Self::all());
        for path in files {
            let mut node = &mut root;
            for (depth, part) in Path::new(path).iter().enumerate() {
                if depth > MAX_DEPTH {
                    return Err(invalid("package.files path too deep"));
                }
                node = node.children.entry(part.to_owned()).or_default();
            }
            node.recursive = true;
            node.directory_only |= path.ends_with('/');
        }
        for module in pkg.modules() {
            if !root.includes(Path::new(module.command.program())) {
                return Err(invalid("package.files excludes a module entry"));
            }
        }
        Ok(root)
    }

    pub(crate) fn includes(&self, path: &Path) -> bool {
        let mut node = self;
        for part in path.strip_prefix(".").unwrap_or(path).iter() {
            if node.recursive {
                return true;
            }
            let Some(child) = node.children.get(part) else {
                return false;
            };
            node = child;
        }
        node.recursive
    }

    // 未选的相邻目录不读取。递归选择与显式后代取并集，保留缺失项以便报错。
    pub fn children(mut self, dir: &Path) -> io::Result<BTreeMap<OsString, Self>> {
        if self.recursive {
            for entry in fs::read_dir(dir)? {
                self.children
                    .entry(entry?.file_name())
                    .or_default()
                    .recursive = true;
            }
        }
        Ok(self.children)
    }

    pub fn metadata(&self, path: &Path) -> io::Result<fs::Metadata> {
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() {
            if self.directory_only || !self.children.is_empty() {
                return Err(invalid("expected directory in package.files"));
            }
            if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o6000 != 0 {
                return Err(invalid("links, privileged and special files forbidden"));
            }
        }
        Ok(meta)
    }
}

// 检查和暂存都只从刚刚核对过的普通文件读取，拒绝被换成别的文件或管道。
pub(crate) fn open_file(path: &Path, expected: &fs::Metadata) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file()
        || opened.dev() != expected.dev()
        || opened.ino() != expected.ino()
        || opened.nlink() != 1
        || opened.mode() != expected.mode()
    {
        return Err(invalid("package changed during delivery"));
    }
    Ok(file)
}
