#!/usr/bin/python3
"""Two real SDK peers. Release the readers only once RPC has stayed responsive."""
import asyncio
import hashlib
import os
import traceback
from pathlib import Path

from tenon_sdk import Session


async def main():
    session = await Session.stdio()
    module = Path.cwd().name
    release = asyncio.Event()
    jobs = {}

    async def transfer(pipe, writing, tag):
        digest = hashlib.sha256()
        block = bytes([tag]) * 65536
        with pipe:
            if writing:
                for _ in range(32):
                    await pipe.write(block)
                    digest.update(block)
            else:
                await release.wait()
                while data := await pipe.read(13717):
                    digest.update(data)
        return digest.hexdigest()

    async def invoke(_, p):
        if p['method'] == 'resume':
            release.set()
            return 123
        if p['method'] == 'results':
            return {str(k): await job for k, job in jobs.items()}
        args = p['arguments']
        tag = args['tag']
        direction = 'send' if tag % 2 else 'receive'
        pipe = await session.accept_pipe(
            args['pipe'], caller=p['caller'], service=p['service'],
            version=p['version'], direction=direction,
        )
        jobs[tag] = asyncio.create_task(transfer(pipe, direction == 'receive', tag))
        return {'accepted': True}

    async def start(_):
        pass

    async def work():
        binding = session.select('demo.x', 'demo.minimal.p', '1.1')
        before = len(os.listdir('/proc/self/fd'))
        async def begin(tag):
            writing = bool(tag % 2)
            pipe = await session.create_pipe(binding, 'send' if writing else 'receive')
            try:
                reply = await session.call(binding, 'start', {'tag': tag, 'pipe': pipe.pipe_id})
                assert reply == {'accepted': True}
                jobs[tag] = asyncio.create_task(transfer(pipe, writing, tag))
            except BaseException:
                pipe.close()
                raise

        await asyncio.gather(*(begin(i) for i in range(1, 9)))
        # Readers are gated, senders may be backpressured. The control lane must work.
        assert await session.call(binding, 'resume', {}) == 123
        release.set()
        results = await session.call(binding, 'results', {})
        for tag, job in jobs.items():
            assert await job == results[str(tag)] == hashlib.sha256(bytes([tag]) * 2097152).hexdigest()
        with await session.create_pipe(binding, 'receive') as pipe:
            await session.cancel_pipe(pipe.pipe_id)
            assert await pipe.read(1) == b''
        assert len(os.listdir('/proc/self/fd')) == before
        Path('verified').touch()
        await session.stopping.wait()

    async def close():
        for job in jobs.values():
            job.cancel()
        await asyncio.gather(*jobs.values(), return_exceptions=True)

    await session.run(module, '0.2.0', start, invoke, work if module.endswith('.c') else None, close)


try:
    asyncio.run(main())
except BaseException:
    Path('failure').write_text(traceback.format_exc())
    raise
