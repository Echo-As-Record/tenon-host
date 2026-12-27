"""Linux Tenon Pipe: descriptor delivery and one-way, nonblocking byte I/O."""

from __future__ import annotations

import asyncio
import fcntl
import os
import socket
import stat
from array import array
from typing import Any, Self

_CHUNK = 64 * 1024


class Pipe:
    """One owned endpoint. Close it explicitly or use a context manager."""

    def __init__(self, pipe_id: str, fd: int, writable: bool):
        self.pipe_id = pipe_id
        self._writable = writable
        self._lock = asyncio.Lock()
        self._ready = asyncio.Event()
        self._ops = 0
        loop = asyncio.get_running_loop()
        self._add = loop.add_writer if writable else loop.add_reader
        self._remove = loop.remove_writer if writable else loop.remove_reader
        self._file = os.fdopen(fd, "wb" if writable else "rb", buffering=0)

    async def _checkpoint(self) -> None:
        # An always-ready peer must not starve RPC. Yield before consuming bytes.
        if self._ops >= 32:
            await asyncio.sleep(0)
            self._ops = 0
        self._ops += 1

    async def _wait(self) -> None:
        self._ops = 0
        self._ready.clear()
        fd = self._file.fileno()
        self._add(fd, self._ready.set)
        try:
            await self._ready.wait()
        finally:
            # close() may already have released this fd for reuse.
            if not self._file.closed:
                self._remove(fd)

    async def read(self, size: int) -> bytes:
        """Read at most size bytes (up to 64 KiB); b'' means EOF."""
        if self._writable or type(size) is not int or size <= 0:
            raise ValueError("expected a readable pipe and positive size")
        async with self._lock:
            await self._checkpoint()
            while (data := self._file.read(min(size, _CHUNK))) is None:
                await self._wait()
            return data

    async def write(self, data: bytes) -> None:
        """Write the entire buffer, waiting for space without copying it."""
        if not self._writable or self._file.closed:
            raise ValueError("expected a writable pipe")
        async with self._lock:
            rest = memoryview(data).cast("B")
            while rest:
                await self._checkpoint()
                n = self._file.write(rest[:_CHUNK])
                if n is None:
                    await self._wait()
                else:
                    rest = rest[n:]

    def close(self) -> None:
        if not self._file.closed:
            self._remove(self._file.fileno())
            self._file.close()
            self._ready.set()

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(self, *exc: object) -> None:
        self.close()


class Delivery:
    """Own the received fd until both the RPC and the datagram succeed."""

    def __init__(self, channel: PipeChannel, writable: bool, expected: dict | None = None):
        self.channel = channel
        self.writable = writable
        self.expected = expected
        self.ready = asyncio.Event()
        self.fd: int | None = None

    async def take(self, result: Any) -> Pipe:
        if (
            not isinstance(result, dict)
            or not isinstance(result.get("pipe_id"), str)
            or not result["pipe_id"]
            or any(result.get(k) != v for k, v in (self.expected or {}).items())
        ):
            raise ValueError("invalid or mismatched pipe metadata")
        await self.ready.wait()
        if self.fd is None:
            raise ConnectionError("pipe delivery channel closed")
        mode = os.O_WRONLY if self.writable else os.O_RDONLY
        if not stat.S_ISFIFO(os.fstat(self.fd).st_mode) or (
            fcntl.fcntl(self.fd, fcntl.F_GETFL) & os.O_ACCMODE != mode
        ):
            raise ValueError("invalid pipe endpoint")
        os.set_blocking(self.fd, False)
        pipe = Pipe(result["pipe_id"], self.fd, self.writable)
        self.fd = None
        return pipe

    def close(self) -> None:
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None
        self.ready.set()


class PipeChannel:
    def __init__(self, fd: int):
        if not stat.S_ISSOCK(os.fstat(fd).st_mode):
            os.close(fd)
            raise ValueError("expected a pipe delivery socket")
        self.sock = socket.socket(fileno=fd)
        self.pending: dict[int, Delivery] = {}
        self.loop = asyncio.get_running_loop()
        try:
            if (
                self.sock.family != socket.AF_UNIX
                or self.sock.type != socket.SOCK_SEQPACKET
            ):
                raise ValueError("unsupported pipe channel")
            self.sock.setblocking(False)
            self.loop.add_reader(fd, self._receive)
        except BaseException:
            self.sock.close()
            raise

    def _receive(self) -> None:
        fds = array("i")
        try:
            data, controls, flags, _ = self.sock.recvmsg(
                8, socket.CMSG_SPACE(fds.itemsize), socket.MSG_CMSG_CLOEXEC
            )
        except BlockingIOError:
            return
        except OSError:
            self.close()
            return
        # Alignment can leave room for a second descriptor even with CMSG_SPACE(4).
        for level, kind, payload in controls:
            if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                fds.frombytes(payload)
        delivery = self.pending.get(int.from_bytes(data, "big"))
        if (
            len(data) == 8
            and len(fds) == len(controls) == 1
            and not flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC)
            and delivery is not None
            and not delivery.ready.is_set()
        ):
            delivery.fd = fds.pop()
            delivery.ready.set()
        for fd in fds:
            os.close(fd)
        if not data and not controls:
            self.close()

    def close(self) -> None:
        if self.sock.fileno() >= 0:
            self.loop.remove_reader(self.sock.fileno())
            self.sock.close()
            for delivery in self.pending.values():
                delivery.close()
            self.pending.clear()
