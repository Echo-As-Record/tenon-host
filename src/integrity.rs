//! 受信本地目录的内容一致性检查。指纹属于管理记录，不进入模块协议。
use crate::deployment::invalid;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

use tokio::sync::{Semaphore, oneshot};

const PREFIX: &str = "sha256-v1:";
pub(crate) const MAX_DEPTH: usize = 64;

/// 缺失表示旧交付没有内容审批。显式 null 或格式损坏不能静默退回旧模式。
#[derive(Clone, Default, Serialize)]
#[serde(transparent)]
pub(crate) struct Approval(Option<String>);

impl<'de> Deserialize<'de> for Approval {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

impl Approval {
    pub fn parse(text: &str) -> io::Result<Self> {
        if !text.strip_prefix(PREFIX).is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(invalid("expected sha256-v1:<64 lowercase hex digits>"));
        }
        Ok(Self(Some(text.to_owned())))
    }

    pub fn label(&self) -> &str {
        self.0.as_deref().unwrap_or("unbound")
    }

    pub fn unbound(&self) -> bool {
        self.0.is_none()
    }

    pub fn verify(&self, path: &Path) -> io::Result<()> {
        if let Some(expected) = &self.0
            && fingerprint(path)? != *expected
        {
            return Err(invalid("package fingerprint mismatch"));
        }
        Ok(())
    }
}

pub(crate) fn fingerprint(root: &Path) -> io::Result<String> {
    let mut digest = Sha256::new();
    digest.update(b"tenon.package.v1\0");
    walk(root, root, 0, &mut digest, &mut [0u8; 65536])?;
    Ok(format!("{PREFIX}{:x}", digest.finalize()))
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    digest: &mut Sha256,
    buffer: &mut [u8],
) -> io::Result<()> {
    if depth > MAX_DEPTH || !dir.symlink_metadata()?.is_dir() {
        return Err(invalid("invalid package directory"));
    }
    let mut names = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort_unstable();
    for name in names {
        let path = dir.join(name);
        let meta = path.symlink_metadata()?;
        if meta.is_dir() {
            walk(root, &path, depth + 1, digest, buffer)?;
            continue;
        }
        if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o6000 != 0 {
            return Err(invalid("links, privileged and special files forbidden"));
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        let opened = file.metadata()?;
        if !opened.is_file() || opened.dev() != meta.dev() || opened.ino() != meta.ino() {
            return Err(invalid("package changed during inspection"));
        }
        let mut content = Sha256::new();
        loop {
            match file.read(buffer) {
                Ok(0) => break,
                Ok(n) => content.update(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        let relative = path
            .strip_prefix(root)
            .expect("child of package root")
            .as_os_str()
            .as_bytes();
        digest.update((relative.len() as u64).to_be_bytes());
        digest.update(relative);
        // 与安装时的 0500 / 0400 归一化一致。其余 Unix 权限不属于制品内容。
        digest.update([u8::from(meta.mode() & 0o111 != 0)]);
        digest.update(content.finalize());
    }
    Ok(())
}

/// 同一调度轮内启动的同包模块共享一次读盘；之后重启必须发起新的检查。
#[derive(Default)]
pub(crate) struct LaunchChecks(BTreeMap<PathBuf, (Approval, Vec<oneshot::Sender<bool>>)>);

impl LaunchChecks {
    pub fn request(&mut self, path: &Path, approval: &Approval) -> oneshot::Receiver<bool> {
        let (send, receive) = oneshot::channel();
        self.0
            .entry(path.to_owned())
            .or_insert_with(|| (approval.clone(), Vec::new()))
            .1
            .push(send);
        receive
    }

    pub fn dispatch(self) {
        static READERS: Semaphore = Semaphore::const_new(2);
        for (path, (approval, waiting)) in self.0 {
            tokio::spawn(async move {
                let Ok(permit) = READERS.acquire().await else {
                    return;
                };
                if waiting.iter().all(oneshot::Sender::is_closed) {
                    return;
                }
                let verified = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    approval.verify(&path).is_ok()
                })
                .await
                .unwrap_or(false);
                for sender in waiting {
                    let _ = sender.send(verified);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn stable_byte_order_and_content_vector() {
        // 独立 Python hashlib 向量：按路径分量排序，不按拼接后的字节串排序。
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path();
        fs::write(p.join("工具"), b"foo").unwrap();
        fs::set_permissions(p.join("工具"), fs::Permissions::from_mode(0o701)).unwrap();
        fs::write(p.join("data.bin"), [1, 0]).unwrap();
        fs::create_dir(p.join("data")).unwrap();
        fs::write(p.join("data/a"), []).unwrap();
        assert_eq!(
            fingerprint(p).unwrap(),
            "sha256-v1:37f225be85f536c43bc00f091c615183dd49827e4881eaed444c4cc21d97e104"
        );
        fs::set_permissions(p.join("工具"), fs::Permissions::from_mode(0o500)).unwrap();
        assert_eq!(
            fingerprint(p).unwrap(),
            "sha256-v1:37f225be85f536c43bc00f091c615183dd49827e4881eaed444c4cc21d97e104"
        );
    }
}
