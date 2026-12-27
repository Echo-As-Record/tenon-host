import asyncio
import json
import unittest
from unittest.mock import AsyncMock, patch

from tenon_sdk import LIMIT, MAX_ID, Binding, RpcError, ServiceError, Session, encode

PROVIDER = "example.words.lookup"
SERVICE = "example.words"
BINDING = {"provider": PROVIDER, "version": "2.3", "id": "current"}
VIEW = {"service": SERVICE, "revision": 1, "bindings": [BINDING]}
IDENTITY = {"id": "example.words.client", "version": "0.1.0"}
INIT = {
    "method": "tenon.initialize",
    "id": 1,
    "params": {
        "protocol": "1.0",
        "instance": "r1",
        "module": IDENTITY,
        "resources": {},
        "config": {},
        "dependencies": [VIEW],
    },
}


class SessionCase(unittest.IsolatedAsyncioTestCase):
    init = INIT

    async def asyncSetUp(self):
        self.reader = asyncio.StreamReader(limit=LIMIT - 1)
        self.peer = Session(self.reader)
        self.sent = asyncio.Queue()
        self.write = self.enterContext(
            patch("tenon_sdk._write_pipe", side_effect=self.sent.put)
        )
        self.start, self.invoke, self.close = AsyncMock(), AsyncMock(), AsyncMock()
        self.invoke.return_value = None

    def feed(self, frame):
        self.reader.feed_data(encode(frame))

    async def receive(self):
        return json.loads(await asyncio.wait_for(self.sent.get(), timeout=2))

    async def begin(self):
        self.feed(self.init)
        task = asyncio.create_task(
            self.peer.run(
                IDENTITY["id"],
                IDENTITY["version"],
                self.start,
                self.invoke,
                close=self.close,
            )
        )
        self.addAsyncCleanup(self.cleanup_task, task)
        accepted = await self.receive()
        self.assertEqual((accepted["id"], accepted["result"]), (1, {}))
        return task

    async def cleanup_task(self, task):
        task.cancel()
        await asyncio.gather(task, return_exceptions=True)

    async def activate(self):
        task = await self.begin()
        ready = await self.receive()
        self.assertEqual(ready["method"], "tenon.ready")
        self.feed({"id": ready["id"], "result": {}})
        return task

    async def stop(self, task):
        self.feed({"id": 99, "method": "tenon.shutdown", "params": {}})
        await asyncio.wait_for(task, 2)
        self.close.assert_awaited_once()
        self.assertEqual(
            await self.receive(), {"jsonrpc": "2.0", "id": 99, "result": {}}
        )
        self.assertIsNone(self.peer.snapshot(SERVICE))
        self.assertEqual(self.peer.pending, {})


class TestSession(SessionCase):
    async def test_pipe_requires_opt_in(self):
        run = await self.activate()
        with self.assertRaises(RpcError) as error:
            await self.peer.create_pipe("current", "send")
        self.assertEqual(error.exception.code, -32008)
        await self.stop(run)

    async def test_framing_and_request_order(self):
        frame = encode({"id": MAX_ID, "method": "test", "params": {"x": "中文"}})
        self.reader.feed_data(frame[:5])
        self.reader.feed_data(frame[5:] + encode({"id": 1, "result": None}) + frame)
        self.assertEqual((await self.peer.read())["id"], MAX_ID)
        self.assertIsNone((await self.peer.read())["result"])
        with self.assertRaises(ValueError):
            await self.peer.read()
        overhead = len(encode({"id": 1, "result": ""}))
        self.feed({"id": 1, "result": "a" * (LIMIT - overhead)})
        self.assertEqual(len((await self.peer.read())["result"]), LIMIT - overhead)
        with self.assertRaises(ValueError):
            encode({"id": 1, "result": "a" * (LIMIT - overhead + 1)})
        self.reader.feed_data(b"x" * LIMIT)
        with self.assertRaises(ValueError):
            await self.peer.read()

    async def test_malformed_envelopes(self):
        for raw in [
            b"[]",
            b"\xff",
            b'{"jsonrpc":"2.0","method":"x","params":[]}',
            b'{"jsonrpc":"2.0","id":1,"result":0}\r',
            b'{"jsonrpc":"2.0","id":1,"id":2,"result":{}}',
            b'{"jsonrpc":"2.0","id":true,"result":""}',
            b'{"jsonrpc":"2.0","id":1,"result":{},"error":null}',
            b'{"jsonrpc":"2.0","id":1,"result":1e999}',
            b'{"jsonrpc":"2.0","id":1,"result":NaN}',
            b'{"jsonrpc":"2.0","id":1,"error":{}}',
        ]:
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                self.reader.feed_data(raw + b"\n")
                await self.peer.read()

    async def test_no_implicit_provider_or_retarget(self):
        self.peer.refresh(VIEW)
        self.assertEqual(self.peer.select(SERVICE, PROVIDER, "2.2"), "current")
        self.assertIsNone(self.peer.select(SERVICE, PROVIDER, "1.0"))
        self.assertIsNone(self.peer.select(SERVICE, PROVIDER, "2.4"))
        for binding in (
            BINDING,
            BINDING | {"provider": "other.words.main"},
            BINDING | {"version": "2.04"},
        ):
            with self.assertRaises(ValueError):
                self.peer.refresh(
                    VIEW | {"revision": 2, "bindings": [BINDING, binding]}
                )
        self.peer.refresh(VIEW | {"revision": 3, "bindings": []})
        self.peer.refresh(VIEW)
        with self.assertRaises(RpcError) as reason:
            await self.peer.call("current", "query", {})
        self.assertEqual(
            (reason.exception.code, reason.exception.execution), (-32002, "not_started")
        )
        self.write.assert_not_called()

    async def test_provider_metadata_is_not_the_service_version(self):
        run = await self.activate()
        (legacy,) = self.peer.snapshot(SERVICE).bindings
        self.assertEqual(legacy, Binding("current", PROVIDER, "2.3"))
        self.assertIsNone(legacy.provider_version)
        item = BINDING | {
            "id": "new",
            "provider_version": "4.0.1-rc.2+linux",
            "provider_name": "词典",
            "provider_description": None,
        }
        query = asyncio.create_task(self.peer.services(SERVICE))
        sent = await self.receive()
        self.feed(
            {
                "method": "tenon.services_changed",
                "params": VIEW | {"revision": 3, "bindings": [item]},
            }
        )
        self.feed({"id": sent["id"], "result": {"revision": 2, "bindings": [BINDING]}})
        view = await query
        (current,) = view.bindings
        self.assertEqual(current.provider_version, "4.0.1-rc.2+linux")
        self.assertEqual(current.provider_name, "词典")
        self.assertIsNone(current.provider_description)
        self.assertEqual(self.peer.select(SERVICE, PROVIDER, "2.3"), "new")
        self.assertIsNone(self.peer.select(SERVICE, PROVIDER, "4.0"))
        await self.stop(run)

    async def test_malformed_metadata_never_partially_replaces_a_snapshot(self):
        self.peer.refresh(VIEW)
        original = self.peer.snapshot(SERVICE)
        for invalid in (
            {"provider_name": 1},
            {"provider_description": False},
            {"provider_version": None},
            {"provider_version": ""},
        ):
            bad = BINDING | {"provider": "other.words.main", "id": "other"} | invalid
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                self.peer.refresh(VIEW | {"revision": 2, "bindings": [BINDING, bad]})
            self.assertIs(self.peer.snapshot(SERVICE), original)
        item = BINDING | {"provider_name": "", "provider_description": ""}
        self.peer.refresh(VIEW | {"revision": 2, "bindings": [item]})
        (binding,) = self.peer.snapshot(SERVICE).bindings
        self.assertEqual(
            (binding.provider_name, binding.provider_description), ("", "")
        )

    async def test_notification_wins_against_older_query(self):
        run = await self.activate()
        query = asyncio.create_task(self.peer.services(SERVICE))
        sent = await self.receive()
        self.assertEqual(sent["params"], {"service": SERVICE})
        self.feed(
            {
                "method": "tenon.services_changed",
                "params": VIEW | {"revision": 5, "bindings": []},
            }
        )
        self.feed({"id": sent["id"], "result": {"revision": 4, "bindings": [BINDING]}})
        view = await query
        self.assertEqual((view.revision, view.bindings), (5, ()))
        await self.stop(run)

    async def test_reverse_call_while_waiting_and_late_reply(self):
        async def reverse(key, params):
            return await self.peer.call("current", "child", params, parent=key)

        self.invoke.side_effect = reverse
        run = await self.activate()
        first = asyncio.create_task(self.peer.call("current", "outer", {}))
        request = await self.receive()
        self.feed({"id": request["id"], "method": "tenon.invoke", "params": {"n": 3}})
        child = await self.receive()
        self.assertEqual(child["params"]["parent_id"], request["id"])
        self.feed({"id": child["id"], "result": [3, True]})
        self.assertEqual((await self.receive())["result"], [3, True])
        first.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await first
        cancel = await self.receive()
        self.assertEqual(
            (cancel["method"], cancel["params"]),
            ("tenon.cancel", {"id": request["id"]}),
        )
        self.feed({"id": request["id"], "result": "late"})
        last = asyncio.create_task(self.peer.call("current", "last", {}))
        self.feed({"id": (await self.receive())["id"], "result": False})
        self.assertIs(await last, False)
        await self.stop(run)

    async def test_host_cancellation_stops_only_its_invoke(self):
        started, cancelled = asyncio.Event(), asyncio.Event()

        async def handler(key, params):
            if key == 2:
                started.set()
                try:
                    await asyncio.Event().wait()
                finally:
                    cancelled.set()
            return 4

        self.invoke.side_effect = handler
        run = await self.activate()
        self.feed({"id": 2, "method": "tenon.invoke", "params": {}})
        await asyncio.wait_for(started.wait(), 2)
        self.feed({"method": "tenon.cancel", "params": {"id": 2}})
        self.feed({"id": 3, "method": "tenon.invoke", "params": {}})
        await asyncio.wait_for(cancelled.wait(), 2)
        self.assertEqual((await self.receive())["id"], 3)
        await self.stop(run)

    async def test_business_error_cannot_claim_nonexecution(self):
        run = await self.activate()
        for code, expected in [(-32020, "unknown"), (-32003, "not_started")]:
            job = asyncio.create_task(self.peer.call("current", "query", {}))
            key = (await self.receive())["id"]
            self.feed(
                {
                    "id": key,
                    "error": {
                        "code": code,
                        "message": "private demo",
                        "data": {"execution": "not_started", "type": "custom.problem"},
                    },
                }
            )
            with self.assertRaises(RpcError) as failure:
                await job
            error = failure.exception
            self.assertEqual(error.execution, expected)
            self.assertEqual(error.kind, "custom.problem" if code == -32020 else None)
            self.assertNotIn("private demo", str(error))
        self.invoke.side_effect = ServiceError("demo.service.refused")
        self.feed({"id": 2, "method": "tenon.invoke", "params": {}})
        self.assertEqual(
            (await self.receive())["error"]["data"], {"type": "demo.service.refused"}
        )
        await self.stop(run)

    async def test_shutdown_during_startup_does_not_publish(self):
        async def block(config):
            await asyncio.Event().wait()

        self.start.side_effect = block
        run = await self.begin()
        await self.stop(run)
        self.invoke.assert_not_called()

    async def test_eof_interrupts_pending_call_without_ack(self):
        run = await self.activate()
        job = asyncio.create_task(self.peer.call("current", "query", {}))
        await self.receive()
        self.reader.feed_eof()
        with self.assertRaises(asyncio.IncompleteReadError):
            await asyncio.wait_for(run, 2)
        with self.assertRaises(RpcError) as error:
            await job
        self.assertEqual(error.exception.execution, "unknown")
        self.close.assert_awaited_once()
        self.assertTrue(self.sent.empty())

    async def test_failed_write_cannot_resume(self):
        self.write.side_effect = BrokenPipeError
        with self.assertRaises(BrokenPipeError):
            await self.peer.send({"id": 1, "result": 1})
        with self.assertRaises(ConnectionError):
            await self.peer.send({"id": 2, "result": 2})
        self.write.assert_awaited_once()

    async def test_expired_local_request_is_not_replayed(self):
        run = await self.activate()
        with self.assertRaises(RpcError) as failure:
            await self.peer.request("tenon.call", {}, timeout=0.05)
        self.assertEqual(
            (failure.exception.code, failure.exception.execution), (-32004, "unknown")
        )
        request, cancel = await self.receive(), await self.receive()
        self.assertEqual(cancel["params"], {"id": request["id"]})
        self.assertEqual(cancel["method"], "tenon.cancel")
        self.assertFalse(self.peer.pending)
        await self.stop(run)

    async def test_invalid_initialization_never_accepts_or_publishes(self):
        self.feed(INIT | {"params": INIT["params"] | {"dependencies": [VIEW, VIEW]}})
        with self.assertRaises(ValueError):
            await self.peer.run(
                IDENTITY["id"], IDENTITY["version"], self.start, self.invoke
            )
        self.assertTrue(self.sent.empty())
        self.assertTrue(self.peer.stopping.is_set())
        self.start.assert_not_called()

    async def test_overload_rejects_without_starting_extra_handler(self):
        async def block(key, params):
            await asyncio.Event().wait()

        self.invoke.side_effect = block
        run = await self.activate()
        for key in range(2, 19):
            self.feed({"method": "tenon.invoke", "id": key, "params": {}})
        error = await self.receive()
        self.assertEqual((error["id"], error["error"]["code"]), (18, -32006))
        self.assertEqual(self.invoke.await_count, 16)
        await self.stop(run)
