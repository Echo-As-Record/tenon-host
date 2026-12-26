//! 只读取一次 Git 提交的树和 blob。既不检出工作树，也不运行检出过滤器或仓库钩子。
use crate::{delivery::Selection, deployment::invalid, manifest::PackageManifest};
use serde::{Deserialize, Serialize};
use std::{
    env, fs, io,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Source {
    url: String,
    #[serde(rename = "ref")]
    reference: String,
    pub commit: String,
}

pub(super) struct Snapshot {
    _temp: TempDir,
    pub directory: PathBuf,
    pub source: Source,
}

fn oid(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_ref(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 1024
        && !name.starts_with('-')
        && name != "@"
        && !name.contains(['~', '^', ':', '?', '*', '[', '\\'])
        && !name.contains("..")
        && !name.contains("@{")
        && !name.ends_with('.')
        && !name.chars().any(|c| c.is_control() || c.is_whitespace())
        && !name
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with(".lock"))
        && (!name.starts_with("refs/")
            || name.starts_with("refs/heads/")
            || name.starts_with("refs/tags/"))
}

// 来源写入部署记录，不能包含密码、查询参数、远端 helper 或命令行选项。
fn remote(url: &str) -> bool {
    let (ssh, address) = if let Some(s) = url.strip_prefix("https://") {
        (false, s)
    } else if let Some(s) = url.strip_prefix("ssh://") {
        (true, s)
    } else {
        return false;
    };
    let Some((authority, path)) = address.split_once('/') else {
        return false;
    };
    let host = if let Some((user, host)) = authority.split_once('@') {
        if !ssh
            || user.is_empty()
            || user.starts_with('-')
            || !user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return false;
        }
        host
    } else {
        authority
    };
    let (name, port) = if let Some(ip) = host.strip_prefix('[') {
        let Some((ip, suffix)) = ip.split_once(']') else {
            return false;
        };
        if ip.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        (ip, suffix)
    } else {
        let (name, suffix) = host.split_at(host.find(':').unwrap_or(host.len()));
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        {
            return false;
        }
        (name, suffix)
    };
    !name.is_empty()
        && !name.starts_with('-')
        && (port.is_empty()
            || port
                .strip_prefix(':')
                .is_some_and(|p| p.parse::<u16>().is_ok_and(|n| n > 0)))
        && !path.is_empty()
        && !path.starts_with('-')
        && !url.contains(['?', '#', '\\'])
        && !url.chars().any(char::is_whitespace)
}

fn location(input: &str) -> io::Result<String> {
    if input.is_empty() || input.len() > 4096 || input.chars().any(char::is_control) {
        return Err(invalid("invalid Git location"));
    }
    if remote(input) {
        return Ok(input.to_owned());
    }
    let path = input.strip_prefix("file://").unwrap_or(input);
    if input.starts_with('-') || path.contains(':') || (path != input && !path.starts_with('/')) {
        return Err(invalid(
            "expected credential-free https://, ssh:// or local Git path",
        ));
    }
    let path = Path::new(path)
        .canonicalize()
        .map_err(|_| invalid("local Git directory unavailable"))?;
    let text = path.to_str().ok_or(invalid("non UTF-8 Git path"))?;
    if !path.is_dir() || text.chars().any(char::is_control) {
        return Err(invalid("invalid local Git directory"));
    }
    Ok(text.to_owned())
}

impl Source {
    pub fn validate(&self) -> io::Result<()> {
        if !(remote(&self.url) || Path::new(&self.url).is_absolute())
            || self.url.chars().any(char::is_control)
            || !valid_ref(&self.reference)
            || !oid(&self.commit)
            || (oid(&self.reference) && !self.reference.eq_ignore_ascii_case(&self.commit))
        {
            return Err(invalid("invalid recorded Git source"));
        }
        Ok(())
    }
    pub fn input(&self) -> super::Input<'_> {
        super::Input::Git(&self.url, &self.reference)
    }

    pub fn describe(&self) {
        println!(
            "git={:?} ref={:?} commit={}",
            self.url, self.reference, self.commit
        );
    }
}

// 使用临时裸仓库；不继承调用方仓库、URL 重写、凭据助手或外部 Git 命令。
struct Git(PathBuf);
impl Git {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.0).env_clear();
        for k in [
            "PATH",
            "HOME",
            "SSH_AUTH_SOCK",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "HTTPS_PROXY",
            "https_proxy",
            "NO_PROXY",
            "no_proxy",
        ] {
            if let Some(v) = env::var_os(k) {
                cmd.env(k, v);
            }
        }
        let ssh = concat!(
            "ssh -oBatchMode=yes -oStrictHostKeyChecking=yes ",
            "-oUpdateHostKeys=no -oClearAllForwardings=yes"
        );
        cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
            .env("GIT_SSH_COMMAND", ssh)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "http.followRedirects=false",
                "-c",
                "fetch.fsckObjects=true",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        cmd
    }
    async fn read(&self, args: &[&str], max: u64) -> io::Result<Vec<u8>> {
        let mut child = self.command(args).spawn()?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(max + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() as u64 > max {
            return Err(invalid("Git response too large"));
        }
        if !child.wait().await?.success() {
            return Err(invalid("Git command failed; check source, ref and access"));
        }
        Ok(bytes)
    }
    async fn resolve(&self, url: &str, name: &str) -> io::Result<String> {
        if name == "HEAD" || name.starts_with("refs/") || oid(name) {
            return Ok(name.to_owned());
        }
        let branch = format!("refs/heads/{name}");
        let tag = format!("refs/tags/{name}");
        let advertised = self
            .read(&["ls-remote", "--refs", "--", url, &branch, &tag], 65536)
            .await?;
        let mut matches = advertised
            .split(|b| *b == b'\n')
            .filter_map(|line| {
                std::str::from_utf8(line)
                    .ok()?
                    .split_once('\t')
                    .map(|(_, r)| r)
            })
            .filter(|r| *r == branch || *r == tag);
        match (matches.next(), matches.next()) {
            (Some(r), None) => Ok(r.to_owned()),
            (None, _) => Err(invalid("Git ref not found")),
            _ => Err(invalid("ambiguous Git ref; use refs/heads/ or refs/tags/")),
        }
    }
    async fn export(&self, commit: &str, dir: &Path) -> io::Result<()> {
        let raw = self
            .read(
                &["ls-tree", "-rzl", "--full-tree", commit],
                16 * 1024 * 1024,
            )
            .await?;
        let mut entries = Vec::new();
        for line in raw.split(|&b| b == 0).filter(|l| !l.is_empty()) {
            let mut fields = line.splitn(2, |&b| b == b'\t');
            let header = std::str::from_utf8(fields.next().unwrap())
                .map_err(|_| invalid("invalid Git entry"))?;
            let name = fields.next().ok_or(invalid("missing Git path"))?;
            if name
                .split(|&b| b == b'/')
                .any(|c| c.is_empty() || c == b".." || c == b"." || c.eq_ignore_ascii_case(b".git"))
            {
                return Err(invalid("unsafe Git path"));
            }
            let path = Path::new(std::ffi::OsStr::from_bytes(name));
            let parts: Vec<_> = header.split_ascii_whitespace().collect();
            let [mode, _, id, size] = parts[..] else {
                return Err(invalid("invalid Git entry"));
            };
            if !oid(id) {
                return Err(invalid("invalid Git object id"));
            }
            entries.push((path, mode, id, size));
        }
        let (_, mode, id, size) = entries
            .iter()
            .find(|e| e.0 == Path::new("package.toml"))
            .ok_or(invalid("Git snapshot lacks package.toml"))?;
        if !matches!(*mode, "100644" | "100755")
            || size.parse::<usize>().unwrap_or(usize::MAX) > crate::manifest::MAX_MANIFEST_BYTES
        {
            return Err(invalid("invalid Git manifest"));
        }
        let bytes = self
            .read(
                &["cat-file", "blob", id],
                crate::manifest::MAX_MANIFEST_BYTES as u64,
            )
            .await?;
        let pkg: PackageManifest = std::str::from_utf8(&bytes)
            .map_err(|_| invalid("invalid manifest encoding"))?
            .parse()
            .map_err(|_| invalid("invalid package manifest"))?;
        let selection = Selection::source(&pkg)?;
        let mut remaining = 512 * 1024 * 1024u64;
        for (path, mode, id, size) in entries {
            if !selection.includes(path) {
                continue;
            }
            if !matches!(mode, "100644" | "100755")
                || path.iter().count() > crate::delivery::MAX_DEPTH + 1
            {
                return Err(invalid(
                    "unsupported Git entry (link, submodule or excessive depth)",
                ));
            }
            let size = size
                .parse::<u64>()
                .map_err(|_| invalid("unknown Git file size"))?;
            remaining = remaining
                .checked_sub(size)
                .ok_or(invalid("Git delivery exceeds 512 MiB"))?;
            let dest = dir.join(path);
            fs::create_dir_all(dest.parent().unwrap())?;
            let out = fs::File::create_new(&dest)?;
            let result = self
                .command(&["cat-file", "blob", id])
                .stdout(out)
                .status()
                .await?;
            if !result.success() || dest.metadata()?.len() != size {
                return Err(invalid("incomplete Git blob"));
            }
            fs::set_permissions(
                dest,
                fs::Permissions::from_mode(if mode == "100755" { 0o700 } else { 0o600 }),
            )?;
        }
        Ok(())
    }
}

pub(super) async fn fetch(root: &Path, input: &str, name: &str) -> io::Result<Snapshot> {
    if !valid_ref(name) {
        return Err(invalid("invalid Git ref"));
    }
    let url = location(input)?;
    let temp = tempfile::Builder::new()
        .prefix("git-")
        .tempdir_in(root.join("run"))?;
    let git = Git(temp.path().join("objects.git"));
    let directory = temp.path().join("snapshot");
    fs::create_dir(&git.0)?;
    fs::create_dir(&directory)?;
    timeout(Duration::from_secs(180), async {
        git.read(&["init", "--quiet", "--bare", "--template="], 1024)
            .await?;
        let reference = git.resolve(&url, name).await?;
        git.read(
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--depth=1",
                "--",
                &url,
                &reference,
            ],
            1024,
        )
        .await?;
        let id = git
            .read(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"], 100)
            .await?;
        let commit = String::from_utf8(id)
            .map_err(|_| invalid("invalid Git commit"))?
            .trim()
            .to_owned();
        let source = Source {
            url,
            reference,
            commit,
        };
        source.validate()?;
        git.export(&source.commit, &directory).await?;
        Ok(Snapshot {
            _temp: temp,
            directory,
            source,
        })
    })
    .await
    .map_err(|_| invalid("Git source timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn git_transport_accepts_no_web_credentials_or_ssh_options() {
        for good in [
            "https://example.org/a.git",
            "ssh://git@host:2222/a.git",
            "ssh://git@[::1]/a.git",
        ] {
            assert!(remote(good));
        }
        for bad in [
            "ssh://-option@host/a",
            "ssh://-host/path",
            "https://user@example.org/a",
            "ssh://git:pass@host/path",
            "https://host:abc/path",
            "ssh://git@host/-x",
        ] {
            assert!(!remote(bad));
        }
    }
}
