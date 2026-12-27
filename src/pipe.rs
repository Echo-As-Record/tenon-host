//! Linux Pipe 扩展的系统调用边界。只有宿主能交付端点，业务字节不走此连接。
use std::{
    io, mem,
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    ptr,
};

fn pair(create: impl FnOnce(*mut libc::c_int) -> libc::c_int) -> io::Result<[OwnedFd; 2]> {
    let mut fds = [-1; 2];
    if create(fds.as_mut_ptr()) != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: 本模块的两种创建调用成功时都给出两个新 fd，各接管一次。
    Ok(fds.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) }))
}

pub(crate) fn data_pipe() -> io::Result<[OwnedFd; 2]> {
    // SAFETY: pair 提供可写的两个 int，pipe2 按读、写顺序填入。
    pair(|fds| unsafe { libc::pipe2(fds, libc::O_CLOEXEC | libc::O_NONBLOCK) })
}

pub(crate) struct Channel(OwnedFd);

impl Channel {
    pub(crate) fn new() -> io::Result<(Self, OwnedFd)> {
        // SAFETY: pair 确保 fds 可写，两个端点在创建时即带 CLOEXEC。
        let [host, mut child] = pair(|fds| unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
                0,
                fds,
            )
        })?;
        // 不让子进程的标准流重定向覆盖继承的端点。
        if child.as_raw_fd() < 3 {
            child = child.as_fd().try_clone_to_owned()?;
        }
        Ok((Self(host), child))
    }

    /// 一条包对应一个模块发出的请求，拥塞时立即失败，不阻塞 Host::tick。
    pub(crate) fn deliver(&self, request: u64, end: BorrowedFd<'_>) -> io::Result<()> {
        let mut tag = request.to_be_bytes();
        let mut iov = libc::iovec {
            iov_base: tag.as_mut_ptr().cast(),
            iov_len: tag.len(),
        };
        const SIZE: u32 = size_of::<libc::c_int>() as u32;
        // SAFETY: CMSG_SPACE 只计算一个 int 所需的空间，缓冲区按 cmsghdr 对齐。
        #[repr(C)]
        struct Control(
            [libc::cmsghdr; 0],
            [u8; unsafe { libc::CMSG_SPACE(SIZE) } as usize],
        );
        // SAFETY: msghdr 可全零初始化；消息、控制区和 iov 在同步 sendmsg 期间均有效。
        // 单个 SCM_RIGHTS 仅借用 end；发送成功后内核持有副本，不转移本地所有权。
        let sent = unsafe {
            let mut control: Control = mem::zeroed();
            let mut msg: libc::msghdr = mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.1.as_mut_ptr().cast();
            msg.msg_controllen = control.1.len() as _;
            let hdr = libc::CMSG_FIRSTHDR(&msg);
            (*hdr).cmsg_level = libc::SOL_SOCKET;
            (*hdr).cmsg_type = libc::SCM_RIGHTS;
            (*hdr).cmsg_len = libc::CMSG_LEN(SIZE) as _;
            ptr::write_unaligned(libc::CMSG_DATA(hdr).cast(), end.as_raw_fd());
            libc::sendmsg(
                self.0.as_raw_fd(),
                &msg,
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        if sent as usize != tag.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_full_or_closed_channel_never_blocks_the_router() {
        let (host, child) = Channel::new().unwrap();
        let [reader, writer] = data_pipe().unwrap();
        let mut full = false;
        for id in 1..=4096 {
            if let Err(e) = host.deliver(id, reader.as_fd()) {
                assert!(
                    e.kind() == io::ErrorKind::WouldBlock
                        || e.raw_os_error() == Some(libc::ETOOMANYREFS)
                );
                full = true;
                break;
            }
        }
        assert!(full);
        drop(child);
        assert!(host.deliver(4097, reader.as_fd()).is_err());
        drop(reader);
        // 所有排队的端点都应由内核释放。
        use std::io::Write;
        assert_eq!(
            std::fs::File::from(writer).write(b"x").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
