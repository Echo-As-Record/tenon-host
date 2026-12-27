import asyncio
import importlib.util
import os
import socket
import sys
from unittest.mock import patch

import tenon_sdk
from tenon_sdk import Pipe, RpcError
from test_tenon_sdk import INIT, SERVICE, SessionCase

EXPECTED = {
    "caller": {"module": "example.words.client", "instance": "r1"},
    "service": SERVICE,
    "version": "2.3",
    "direction": "send",
}


class TestChannel(SessionCase):
    def test_rpc_only_single_file_and_package_imports(self):
        # Search a regular file rather than a directory to simulate no siblings.
        for locations in (None, [tenon_sdk.__file__]):
            spec = importlib.util.spec_from_file_location(
                "legacy_sdk", tenon_sdk.__file__, submodule_search_locations=locations
            )
            sdk = importlib.util.module_from_spec(spec)
            with patch.dict(sys.modules, {spec.name: sdk}):
                spec.loader.exec_module(sdk)
                self.assertFalse(hasattr(sdk, "Pipe"))
                self.assertTrue(callable(sdk.Session.call))

    async def test_continuously_ready_small_io_yields_to_other_tasks(self):
        reader, writer = os.pipe2(os.O_NONBLOCK)
        with Pipe("p", reader, False) as source, Pipe("p", writer, True) as out:
            tick = asyncio.Event()
            asyncio.get_running_loop().call_soon(tick.set)
            for _ in range(64):
                await out.write(b"x")
            self.assertTrue(tick.is_set())
            tick.clear()
            asyncio.get_running_loop().call_soon(tick.set)
            for _ in range(64):
                self.assertEqual(await source.read(1), b"x")
            self.assertTrue(tick.is_set())

    async def test_invalid_initialization_releases_inherited_fd(self):
        reader, writer = os.pipe2(os.O_NONBLOCK)
        self.addCleanup(os.close, reader)
        info = {"version": "1.0", "fd": writer}
        self.feed(INIT | {"params": INIT["params"] | {"pipe": info}})
        module = INIT["params"]["module"]
        with self.assertRaises(ValueError):
            await self.peer.run(module["id"], module["version"], self.start, self.invoke)
        self.assertEqual(os.read(reader, 1), b"")
        self.assertTrue(self.sent.empty())


class TestPipe(SessionCase):
    async def asyncSetUp(self):
        await super().asyncSetUp()
        self.host, client = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        self.addCleanup(self.host.close)
        self.fd = client.detach()
        os.set_inheritable(self.fd, True)
        info = {"version": "1.0", "fd": self.fd}
        self.init = INIT | {"params": INIT["params"] | {"pipe": info}}
        self.session = await self.activate()
        await asyncio.sleep(0)  # Dispatch the Ready response.
        self.assertFalse(os.get_inheritable(self.fd))

    def send_fd(self, key, fd, copies=1, extra=b""):
        try:
            socket.send_fds(self.host, [key.to_bytes(8, "big") + extra], [fd] * copies)
        finally:
            os.close(fd)

    def offer_writer(self, key, **options):
        reader, writer = os.pipe2(os.O_NONBLOCK)
        self.addCleanup(os.close, reader)
        self.send_fd(key, writer, **options)
        return reader

    async def assert_released(self, reader):
        # EOF proves even queued SCM_RIGHTS copies of the writer were released.
        loop = asyncio.get_running_loop()
        ready = asyncio.Event()
        loop.add_reader(reader, ready.set)
        try:
            await asyncio.wait_for(ready.wait(), 2)
            self.assertEqual(os.read(reader, 1), b"")
        finally:
            loop.remove_reader(reader)

    async def create(self, **options):
        task = asyncio.create_task(self.peer.create_pipe("current", "send", **options))
        frame = await self.receive()
        self.assertEqual(frame["method"], "tenon.pipe.create")
        self.assertEqual(frame["params"], {"binding": "current", "direction": "send"})
        return task, frame["id"]

    async def test_concurrent_delivery_in_both_orders_and_backpressure(self):
        create, key = await self.create()
        accept = asyncio.create_task(self.peer.accept_pipe("p1", **EXPECTED))
        request = await self.receive()
        self.assertEqual(request["method"], "tenon.pipe.accept")
        self.assertEqual(request["params"], {"pipe_id": "p1"})
        reader, writer = os.pipe()
        self.send_fd(key, writer)
        self.feed({"id": request["id"], "result": EXPECTED | {"pipe_id": "p1"}})
        await self.assert_released(self.offer_writer(key))  # Duplicate datagram.
        self.assertFalse(create.done() or accept.done())
        self.feed({"id": key, "result": {"pipe_id": "p1"}})
        self.send_fd(request["id"], reader)
        async with asyncio.timeout(3), await create as out, await accept as source:
            self.assertIsInstance(out, Pipe)
            self.assertEqual(out.pipe_id, source.pipe_id)
            for pipe in (out, source):
                self.assertFalse(os.get_inheritable(pipe._file.fileno()))
                self.assertFalse(os.get_blocking(pipe._file.fileno()))
            with self.assertRaises(ValueError):
                await out.read(1)
            with self.assertRaises(ValueError):
                await source.write(b"x")
            data = bytes(range(256)) * 4096
            writing = asyncio.create_task(out.write(data))
            await asyncio.sleep(0)
            self.assertFalse(writing.done())
            received = bytearray()
            while len(received) < len(data):
                chunk = await source.read(10000)
                self.assertTrue(0 < len(chunk) <= 10000)
                received.extend(chunk)
            await writing
            self.assertEqual(received, data)
            out.close()
            self.assertEqual(await source.read(1), b"")
        await self.stop(self.session)

    async def test_reverse_direction_close_wakes_blocked_read(self):
        task = asyncio.create_task(self.peer.create_pipe("current", "receive"))
        key = (await self.receive())["id"]
        reader, writer = os.pipe2(os.O_NONBLOCK)
        self.addCleanup(os.close, writer)
        self.send_fd(key, reader)
        self.feed({"id": key, "result": {"pipe_id": "p2"}})
        with await task as pipe:
            read = asyncio.create_task(pipe.read(8))
            await asyncio.sleep(0)
            self.assertFalse(read.done())
        with self.assertRaises(ValueError):
            await asyncio.wait_for(read, 2)
        cancel = asyncio.create_task(self.peer.cancel_pipe(pipe.pipe_id))
        frame = await self.receive()
        self.assertEqual(frame["method"], "tenon.pipe.cancel")
        self.assertEqual(frame["params"], {"pipe_id": "p2"})
        self.feed({"id": frame["id"], "result": {}})
        self.assertIsNone(await cancel)
        await self.stop(self.session)

    async def test_reject_misrouted_accept_and_release_fd(self):
        expected = EXPECTED | {"direction": "receive"}
        for field, value in (
            ("pipe_id", "another"),
            ("caller", EXPECTED["caller"] | {"module": "other"}),
            ("caller", EXPECTED["caller"] | {"instance": "r2"}),
            ("service", "other"), ("version", "2.4"), ("direction", "send"),
        ):
            with self.subTest(field=field, value=value):
                task = asyncio.create_task(self.peer.accept_pipe("p", **expected))
                key = (await self.receive())["id"]
                reader = self.offer_writer(key)
                result = expected | {"pipe_id": "p", field: value}
                self.feed({"id": key, "result": result})
                with self.assertRaises(ValueError):
                    await task
                await self.assert_released(reader)
        await self.stop(self.session)

    async def test_bad_or_unexpected_datagrams_and_rpc_error(self):
        task, key = await self.create()
        await self.assert_released(self.offer_writer(key + 1))
        await self.assert_released(self.offer_writer(key, copies=2))
        await self.assert_released(self.offer_writer(key, copies=4))
        await self.assert_released(self.offer_writer(key, extra=b"!"))
        reader = self.offer_writer(key)
        self.feed({"id": key, "error": {"code": -32002, "message": "expired"}})
        with self.assertRaises(RpcError) as error:
            await task
        self.assertEqual(error.exception.code, -32002)
        await self.assert_released(reader)
        await self.stop(self.session)

    async def test_cancellation_deadline_and_late_descriptors(self):
        task, key = await self.create()
        reader = self.offer_writer(key)
        await self.assert_released(self.offer_writer(key + 100))
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        self.assertEqual((await self.receive())["params"], {"id": key})
        await self.assert_released(reader)
        task, key = await self.create(timeout=0.05)
        self.feed({"id": key, "result": {"pipe_id": "late"}})
        with self.assertRaises(RpcError) as error:
            await task
        self.assertEqual(error.exception.code, -32004)
        self.assertEqual((await self.receive())["params"], {"id": key})
        await self.assert_released(self.offer_writer(key))
        await self.stop(self.session)

    async def test_cancel_after_rpc_success_closes_late_fd(self):
        task, key = await self.create()
        self.feed({"id": key, "result": {"pipe_id": "late"}})
        await self.assert_released(self.offer_writer(key + 1))
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        self.assertEqual((await self.receive())["params"], {"id": key})
        await self.assert_released(self.offer_writer(key))
        await self.stop(self.session)

    async def test_shutdown_wakes_both_halves_and_closes_channel(self):
        early, first = await self.create()
        late, second = await self.create()
        reader = self.offer_writer(first)
        self.feed({"id": second, "result": {"pipe_id": "missing"}})
        await self.assert_released(self.offer_writer(second + 1))
        self.feed({"id": 99, "method": "tenon.shutdown", "params": {}})
        with self.assertRaises(RpcError):
            await early
        with self.assertRaises(ConnectionError):
            await asyncio.wait_for(late, 2)
        await asyncio.wait_for(self.session, 2)
        await self.assert_released(reader)
        with self.assertRaises(OSError):
            os.fstat(self.fd)
