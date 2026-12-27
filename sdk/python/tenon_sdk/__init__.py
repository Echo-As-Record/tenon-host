"""Tenon 1.0 module peer for Linux / asyncio. No host, account or service policy."""

from __future__ import annotations

import asyncio
import json
import math
import os
import re
import sys
from collections.abc import Awaitable, Callable, Coroutine
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Self

# RPC-only modules may bundle this file alone as a package or tenon_sdk.py.
if TYPE_CHECKING or "__path__" in globals():
    try:
        from ._pipe import Delivery, Pipe as Pipe, PipeChannel
    except ModuleNotFoundError as exc:
        if exc.name != f"{__name__}._pipe":
            raise

Frame = dict[str, Any]
Handler = Callable[[int, Frame], Awaitable[Any]]
LIMIT = 1 << 20
MAX_ID = (1 << 53) - 1


class RpcError(Exception):
    """Local or forwarded RPC failure. Never include remote messages in diagnostics."""

    def __init__(self, code: int, execution: str = "unknown", kind: str | None = None):
        self.code = code
        self.execution = execution
        self.kind = kind
        super().__init__(f"RPC {code} ({execution})")


class ServiceError(Exception):
    """Raise from a handler to return a service-defined, public error identifier."""

    def __init__(self, kind: str):
        self.kind = kind
        super().__init__(kind)


def _id(value: object) -> int:
    if type(value) is not int or not 1 <= value <= MAX_ID:
        raise ValueError("invalid RPC id")
    return value


def _text(value: object) -> str:
    if not isinstance(value, str) or not value:
        raise ValueError("expected nonempty string")
    return value


def _pair(version: str) -> tuple[int, int]:
    if not re.fullmatch(
        r"(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})", _text(version)
    ):
        raise ValueError("invalid service version")
    major, minor = map(int, version.split("."))
    if max(major, minor) >= 2**32:
        raise ValueError("invalid service version")
    return major, minor


def _validate(frame: Frame) -> None:
    if not isinstance(frame, dict) or frame.get("jsonrpc") != "2.0":
        raise ValueError("invalid envelope")
    if "id" in frame:
        _id(frame["id"])
    if "method" in frame:
        _text(frame["method"])
        if (
            not isinstance(frame.get("params"), dict)
            or {"error", "result"} & frame.keys()
        ):
            raise ValueError("invalid request")
    else:
        if (
            "id" not in frame
            or "params" in frame
            or ("result" in frame) == ("error" in frame)
        ):
            raise ValueError("invalid reply")
        if "error" in frame:
            error = frame["error"]
            if (
                not isinstance(error, dict)
                or type(error.get("code")) is not int
                or not isinstance(error.get("message"), str)
            ):
                raise ValueError("invalid error")


def encode(frame: Frame) -> bytes:
    wire = {"jsonrpc": "2.0", **frame}
    _validate(wire)
    data = (
        json.dumps(
            wire, ensure_ascii=False, allow_nan=False, separators=(",", ":")
        ).encode()
        + b"\n"
    )
    if len(data) > LIMIT:
        raise ValueError("oversized RPC frame")
    return data


def _object(pairs: list[tuple[str, Any]]) -> Frame:
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate key")
    return result


def _finite(value: str) -> float:
    number = float(value)
    if not math.isfinite(number):
        raise ValueError("non-finite number")
    return number


@dataclass(frozen=True)
class Binding:
    id: str
    provider: str
    version: str  # Service contract, not the provider's software version.
    provider_version: str | None = None
    provider_name: str | None = None
    provider_description: str | None = None

    @classmethod
    def _from_wire(cls, item: Frame) -> Binding:
        # Older hosts send only the first three fields. Do not guess a module version.
        version = _text(item["version"])
        _pair(version)
        software = (
            _text(item["provider_version"]) if "provider_version" in item else None
        )
        name, description = item.get("provider_name"), item.get("provider_description")
        if any(v is not None and not isinstance(v, str) for v in (name, description)):
            raise ValueError("invalid provider metadata")
        return cls(
            _text(item["id"]),
            _text(item["provider"]),
            version,
            software,
            name,
            description,
        )


@dataclass(frozen=True)
class Snapshot:
    revision: int
    bindings: tuple[Binding, ...]


async def _write_pipe(data: bytes) -> None:
    """stdout is a nonblocking pipe. Cancellation during a write ends the session."""
    loop = asyncio.get_running_loop()
    fd = sys.stdout.fileno()
    rest = memoryview(data)
    while rest:
        try:
            n = os.write(fd, rest)
        except BlockingIOError:
            ready = asyncio.Event()
            loop.add_writer(fd, ready.set)
            try:
                await ready.wait()
            finally:
                loop.remove_writer(fd)
        else:
            if not n:
                raise BrokenPipeError
            rest = rest[n:]


class Session:
    """One module instance. A provider needs no dependencies or default target."""

    def __init__(self, reader: asyncio.StreamReader, *, busy_type: str | None = None):
        self.reader = reader
        self.resources: Frame = {}
        self.instance = ""
        self.stopping = asyncio.Event()
        self.changed = asyncio.Event()
        self.pending: dict[int, asyncio.Future[Frame]] = {}
        self._views: dict[str, Snapshot] = {}
        self._active: dict[int, asyncio.Task[None]] = {}
        self._busy_type = busy_type
        self._last_host = 0
        self._next = 1
        self._shutdown: int | None = None
        self._ready_id: int | None = None
        self._ready = False
        self._broken = False
        self._lock = asyncio.Lock()
        self._transport: asyncio.ReadTransport | None = None
        self._pipes: PipeChannel | None = None

    @classmethod
    async def stdio(cls, **options: Any) -> Self:
        reader = asyncio.StreamReader(limit=LIMIT - 1)
        session = cls(reader, **options)
        os.set_blocking(sys.stdout.fileno(), False)
        session._transport, _ = await asyncio.get_running_loop().connect_read_pipe(
            lambda: asyncio.StreamReaderProtocol(reader), sys.stdin.buffer
        )
        return session

    async def read(self) -> Frame:
        try:
            data = await self.reader.readuntil(b"\n")
        except asyncio.LimitOverrunError:
            raise ValueError("oversized RPC frame") from None
        if len(data) > LIMIT or b"\r" in data:
            raise ValueError("invalid RPC frame")
        frame: Frame = json.loads(
            data.decode("utf-8"),
            object_pairs_hook=_object,
            parse_constant=_finite,
            parse_float=_finite,
        )
        _validate(frame)
        if "method" in frame and "id" in frame:
            if frame["id"] <= self._last_host:
                raise ValueError("host request ids must increase")
            self._last_host = frame["id"]
        return frame

    async def send(self, frame: Frame) -> None:
        data = encode(frame)
        async with self._lock:
            if self._broken:
                raise ConnectionError("closed RPC output")
            if self.stopping.is_set() and "method" in frame:
                raise RpcError(-32008, "not_started")
            try:
                async with asyncio.timeout(10):
                    await _write_pipe(data)
            except BaseException:
                # No continuation after a possibly partial frame.
                self._broken = True
                self.stopping.set()
                raise

    def snapshot(self, service: str) -> Snapshot | None:
        return None if self.stopping.is_set() else self._views.get(service)

    def refresh(self, update: Frame) -> None:
        service, revision = _text(update["service"]), update["revision"]
        if (
            type(revision) is not int
            or revision < 1
            or not isinstance(update["bindings"], list)
        ):
            raise ValueError("invalid snapshot")
        old = self._views.get(service)
        if old and old.revision >= revision:
            return
        bindings: list[Binding] = []
        providers: set[str] = set()
        ids: set[str] = set()
        for item in update["bindings"]:
            binding = Binding._from_wire(item)
            if binding.provider in providers or binding.id in ids:
                raise ValueError("ambiguous snapshot")
            providers.add(binding.provider)
            ids.add(binding.id)
            bindings.append(binding)
        self._views[service] = Snapshot(revision, tuple(bindings))
        self.changed.set()

    def select(self, service: str, provider: str, version: str) -> str | None:
        view = self.snapshot(service)
        if view is None:
            return None
        major, minor = _pair(version)
        for item in view.bindings:
            if item.provider == provider:
                offered, level = _pair(item.version)
                if offered == major and level >= minor:
                    return item.id
        return None

    async def services(self, service: str) -> Snapshot:
        result = await self.request("tenon.services", {"service": service})
        if not isinstance(result, dict):
            raise TypeError("invalid service query result")
        self.refresh({**result, "service": service})
        return self._views[service]

    def _pipe_channel(self) -> PipeChannel:
        if not self._ready or self._pipes is None or self._pipes.sock.fileno() < 0:
            raise RpcError(-32008, "not_started")
        return self._pipes

    async def create_pipe(
        self, binding: str, direction: str, *, timeout: float = 5
    ) -> Pipe:
        """Create a one-way endpoint on an existing binding after Ready."""
        if direction not in ("send", "receive"):
            raise ValueError("invalid pipe direction")
        channel = self._pipe_channel()
        return await self._request(
            "tenon.pipe.create",
            {"binding": _text(binding), "direction": direction},
            timeout,
            Delivery(channel, direction == "send"),
        )

    async def accept_pipe(
        self,
        pipe_id: str,
        *,
        caller: Frame,
        service: str,
        version: str,
        direction: str,
        timeout: float = 5,
    ) -> Pipe:
        """Match the invoke identity and the contract's creator-relative direction."""
        if direction not in ("send", "receive") or not isinstance(caller, dict):
            raise ValueError("invalid pipe caller or direction")
        channel = self._pipe_channel()
        _pair(version)
        expected = {
            "pipe_id": _text(pipe_id),
            "caller": {
                "module": _text(caller.get("module")),
                "instance": _text(caller.get("instance")),
            },
            "service": _text(service),
            "version": version,
            "direction": direction,
        }
        return await self._request(
            "tenon.pipe.accept",
            {"pipe_id": pipe_id},
            timeout,
            Delivery(channel, direction == "receive", expected),
        )

    async def cancel_pipe(self, pipe_id: str) -> None:
        """Withdraw an offer that has not yet been accepted."""
        self._pipe_channel()
        if await self.request("tenon.pipe.cancel", {"pipe_id": _text(pipe_id)}) != {}:
            raise ValueError("invalid pipe cancellation reply")

    async def request(self, method: str, params: Frame, timeout: float = 5) -> Any:
        return await self._request(method, params, timeout)

    async def _request(
        self, method: str, params: Frame, timeout: float, delivery: Delivery | None = None
    ) -> Any:
        if not math.isfinite(timeout) or timeout <= 0:
            raise ValueError("timeout must be finite and positive")
        if self.stopping.is_set() or self._next > MAX_ID:
            raise RpcError(-32008, "not_started")
        if len(self.pending) >= 128:
            raise RpcError(-32006, "not_started")
        key = self._next
        self._next += 1
        if method == "tenon.ready":
            self._ready_id = key
        waiter = asyncio.get_running_loop().create_future()
        self.pending[key] = waiter
        if delivery:
            delivery.channel.pending[key] = delivery
        dispatched = False
        try:
            async with asyncio.timeout(timeout):
                await self.send({"id": key, "method": method, "params": params})
                dispatched = True
                reply = await waiter
                if delivery and "result" in reply:
                    return await delivery.take(reply["result"])
        except (TimeoutError, asyncio.CancelledError) as exc:
            if dispatched and not self.stopping.is_set() and method != "tenon.ready":
                # Best effort only. Cancellation cannot extend a deadline indefinitely.
                try:
                    async with asyncio.timeout(0.1):
                        await self.send(
                            {"method": "tenon.cancel", "params": {"id": key}}
                        )
                except (OSError, RpcError):
                    pass
            if isinstance(exc, asyncio.CancelledError):
                raise
            state = "unknown" if dispatched or self._broken else "not_started"
            raise RpcError(-32004, state) from None
        finally:
            self.pending.pop(key, None)
            if delivery:
                delivery.channel.pending.pop(key, None)
                delivery.close()
            # A disconnect may wake the reply while the writer is still unwinding.
            if waiter.done() and not waiter.cancelled():
                waiter.exception()
        if "result" in reply:
            return reply["result"]
        error = reply["error"]
        data = error.get("data")
        code = error["code"]
        if not isinstance(data, dict):
            data = {}
        if code == -32020:
            # Business data cannot attest that the host never dispatched a call.
            kind = data.get("type")
            raise RpcError(code, kind=kind if isinstance(kind, str) else None)
        state = "not_started" if data.get("execution") == "not_started" else "unknown"
        raise RpcError(code, state)

    async def call(
        self,
        binding: str,
        method: str,
        arguments: Frame,
        *,
        parent: int | None = None,
        timeout_ms: int = 10000,
    ) -> Any:
        if type(timeout_ms) is not int or not 1 <= timeout_ms <= 30000:
            raise ValueError("invalid timeout")
        if not isinstance(arguments, dict):
            raise TypeError("expected an arguments object")
        if self.stopping.is_set() or not any(
            item.id == binding
            for view in self._views.values()
            for item in view.bindings
        ):
            raise RpcError(-32002, "not_started")
        params: Frame = {
            "binding": binding,
            "method": _text(method),
            "arguments": arguments,
            "timeout_ms": timeout_ms,
        }
        if parent is not None:
            params["parent_id"] = _id(parent)
        return await self.request("tenon.call", params, timeout_ms / 1000 + 1)

    async def _failure(self, key: int, code: int, kind: str | None = None) -> None:
        error: Frame = {"code": code, "message": "request failed"}
        if kind:
            error["data"] = {"type": kind}
        await self.send({"id": key, "error": error})

    async def _invoke(self, key: int, params: Frame, handler: Handler) -> None:
        try:
            result = await handler(key, params)
            await self.send({"id": key, "result": result})
        except ServiceError as exc:
            await self._failure(key, -32020, exc.kind)
        except Exception:
            if self._broken:
                raise
            await self._failure(key, -32603)

    def _finished(self, task: asyncio.Task[None]) -> None:
        if not task.cancelled() and task.exception() is not None:
            self.stopping.set()

    async def _pump(self, handler: Handler) -> None:
        try:
            while True:
                frame = await self.read()
                method = frame.get("method")
                if method is None:
                    key = frame["id"]
                    reply = self.pending.get(key)
                    if reply is not None and not reply.done():
                        if key == self._ready_id and frame.get("result") == {}:
                            self._ready = True
                        reply.set_result(frame)
                    continue
                params = frame["params"]
                if "id" not in frame:
                    if method == "tenon.services_changed":
                        self.refresh(params)
                    elif method == "tenon.cancel":
                        job = self._active.get(_id(params["id"]))
                        if job:
                            job.cancel()
                    continue
                key = frame["id"]
                if method == "tenon.shutdown":
                    self._shutdown = key
                    return
                if method != "tenon.invoke":
                    await self._failure(key, -32601)
                elif not self._ready:
                    await self._failure(key, -32008)
                elif len(self._active) >= 16:
                    await self._failure(
                        key, -32020 if self._busy_type else -32006, self._busy_type
                    )
                else:
                    job = asyncio.create_task(self._invoke(key, params, handler))
                    self._active[key] = job
                    job.add_done_callback(lambda _, k=key: self._active.pop(k, None))
                    job.add_done_callback(self._finished)
        finally:
            self.stopping.set()
            if self._pipes:
                self._pipes.close()
            for waiter in self.pending.values():
                if not waiter.done():
                    waiter.set_exception(RpcError(-32007))

    def _initialize(self, params: Frame, module: str, version: str) -> None:
        if "pipe" in params:
            info = params["pipe"]
            fd = info.get("fd") if isinstance(info, dict) else None
            if type(fd) is not int or fd < 3:
                raise ValueError("invalid pipe channel")
            os.set_inheritable(fd, False)
            if "PipeChannel" not in globals() or info.get("version") != "1.0":
                os.close(fd)
                raise ValueError("unsupported or missing Tenon Pipe extension")
            self._pipes = PipeChannel(fd)
        if params["protocol"] != "1.0" or params["module"] != {
            "id": module,
            "version": version,
        }:
            raise ValueError("unexpected module or protocol")
        self.instance = _text(params["instance"])
        self.resources = params["resources"]
        if (
            not isinstance(self.resources, dict)
            or not isinstance(params["config"], dict)
            or not isinstance(params["dependencies"], list)
        ):
            raise TypeError("invalid initialization context")
        for item in params["dependencies"]:
            if item["service"] in self._views:
                raise ValueError("duplicate dependency")
            self.refresh(item)

    async def run(
        self,
        module: str,
        version: str,
        start: Callable[[Frame], Awaitable[None]],
        handler: Handler,
        work: Callable[[], Coroutine[Any, Any, object]] | None = None,
        close: Callable[[], Awaitable[None]] | None = None,
    ) -> None:
        """Accept initialization, start the module, then serve until shutdown or failure."""
        if self.instance or self.stopping.is_set():
            raise RuntimeError("session cannot be reused")
        try:
            init = await self.read()
            if init.get("method") != "tenon.initialize" or "id" not in init:
                raise ValueError("expected initialization request")
            self._initialize(init["params"], module, version)
            await self.send({"id": init["id"], "result": {}})
            await self._serve(start, init["params"]["config"], handler, work, close)
            if self._shutdown is None:
                raise ConnectionError("session ended without shutdown")
            await self.send({"id": self._shutdown, "result": {}})
        finally:
            self.stopping.set()
            if self._pipes:
                self._pipes.close()
            if self._transport:
                self._transport.close()

    async def _serve(
        self,
        start: Callable[[Frame], Awaitable[None]],
        config: Frame,
        handler: Handler,
        work: Callable[[], Coroutine[Any, Any, object]] | None,
        close: Callable[[], Awaitable[None]] | None,
    ) -> None:
        async def activate() -> None:
            if self.stopping.is_set():
                return
            await start(config)
            if not self.stopping.is_set():
                await self.request("tenon.ready", {})
                if not self._ready:
                    raise ValueError("invalid ready reply")

        reader = asyncio.create_task(self._pump(handler))
        stop = asyncio.create_task(self.stopping.wait())
        job: asyncio.Task[object] = asyncio.create_task(activate())
        try:
            await asyncio.wait([reader, job, stop], return_when=asyncio.FIRST_COMPLETED)
            if not self.stopping.is_set():
                job.result()
                if work is not None:
                    job = asyncio.create_task(work())
                    await asyncio.wait(
                        [reader, job, stop], return_when=asyncio.FIRST_COMPLETED
                    )
                else:
                    await stop
            if reader.done():
                reader.result()
            if job.done() and not self.stopping.is_set():
                job.result()
        finally:
            self.stopping.set()
            jobs = [job, reader, stop, *self._active.values()]
            for task in jobs:
                task.cancel()
            await asyncio.gather(*jobs, return_exceptions=True)
            if close:
                await close()
