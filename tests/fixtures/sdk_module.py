#!/usr/bin/python3
"""Synthetic consumer and provider for tests/python_sdk.rs."""

import asyncio
from pathlib import Path

from tenon_sdk import RpcError, ServiceError, Session


async def main():
    peer = await Session.stdio()
    module = Path.cwd().name
    service = "demo.math"
    provider = "demo.minimal.producer"
    release = asyncio.Event()

    async def start(config):
        assert (
            not config
            and peer.instance
            and Path(peer.resources["package"]) == Path.cwd()
        )

    async def invoke(request_id, params):
        assert params["caller"]["module"] == "demo.minimal.client"
        assert params["service"] == service and params["version"] == "1.2"
        if params["method"] == "reject":
            raise ServiceError("demo.math.invalid")
        if params["method"] == "block":
            await asyncio.Event().wait()
        n = params["arguments"]["n"]
        if n == 1:
            await release.wait()
        else:
            release.set()
        return n * 2

    async def work():
        view = await peer.services(service)
        binding = peer.select(service, provider, "1.1")
        assert binding == view.bindings[0].id
        assert peer.select(service, provider, "1.3") is None
        assert await asyncio.gather(
            *(peer.call(binding, "double", {"n": n}) for n in (1, 2))
        ) == [2, 4]
        try:
            await peer.call(binding, "reject", {})
        except RpcError as exc:
            assert (exc.code, exc.kind) == (-32020, "demo.math.invalid")
        else:
            raise AssertionError("missing business error")
        try:
            await peer.call(binding, "block", {}, timeout_ms=200)
        except RpcError as exc:
            assert (exc.code, exc.execution) == (-32004, "unknown")
        else:
            raise AssertionError("missing timeout")
        assert await peer.call(binding, "double", {"n": 3}) == 6
        Path("verified").touch()
        await peer.stopping.wait()

    async def close():
        Path("closed").touch()

    await peer.run(
        module, "0.2.0", start, invoke, None if module == provider else work, close
    )


asyncio.run(main())
