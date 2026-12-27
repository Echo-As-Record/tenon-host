#!/usr/bin/python3 -ISB
"""无 SDK 教学例：一个消费方和一个提供方，只处理一次下载。"""
import array
import hashlib
import json
import os
from pathlib import Path
import select
import socket
import sys
import time


def send(**fields):
    print(json.dumps(dict(jsonrpc="2.0", **fields)), flush=True)


def recv():
    raw = sys.stdin.buffer.readline(1048577)
    if not raw.endswith(b"\n") or len(raw) > 1048576:
        raise ValueError("bad frame")
    return json.loads(raw)


def request(number, operation, **params):
    send(id=number, method="tenon." + operation, params=params)
    reply = recv()
    if 'method' in reply or reply.get('id') != number or 'result' not in reply:
        raise ValueError("unexpected reply")
    return reply['result']


def endpoint(channel, number):
    # 只允许一次在途请求。并发实现必须像 SDK 一样按编号匹配两条通道。
    fds = array.array('i')
    tag, ancillary, flags, _ = channel.recvmsg(
        8, socket.CMSG_SPACE(fds.itemsize), socket.MSG_CMSG_CLOEXEC
    )
    try:
        for level, kind, data in ancillary:
            if (level, kind) == (socket.SOL_SOCKET, socket.SCM_RIGHTS):
                fds.frombytes(data)
        if (tag != number.to_bytes(8, 'big') or len(fds) != 1 or len(ancillary) != 1
                or flags & (socket.MSG_CTRUNC | socket.MSG_TRUNC)):
            raise ValueError("bad descriptor delivery")
        return fds.pop()
    finally:
        for fd in fds:
            os.close(fd)


BLOCK = bytes(range(256)) * 256
COUNT = 32


def download(init, channel):
    (binding,) = init['dependencies'][0]['bindings']
    if binding['provider'] != 'demo.pipe.source' or binding['version'] != '1.0':
        raise ValueError("unexpected provider")
    ref = request(2, 'pipe.create', binding=binding['id'], direction='receive')
    with os.fdopen(endpoint(channel, 2), 'rb', buffering=0) as reader:
        receipt = request(3, 'call', binding=binding['id'], method='download', arguments=ref)
        size, digest = 0, hashlib.sha256()
        until = time.monotonic() + 5
        while select.select([reader], [], [], max(0, until - time.monotonic()))[0]:
            block = reader.read(65536)
            if not block:
                break
            size += len(block)
            if size > len(BLOCK) * COUNT:
                raise ValueError('too much data')
            digest.update(block)
        else:
            raise TimeoutError
    if size != len(BLOCK) * COUNT or receipt != {'size': size, 'sha256': digest.hexdigest()}:
        raise ValueError('incomplete transfer')
    (Path(init['resources']['data']) / 'received.txt').write_text(f'{size} {digest.hexdigest()}\n')


def provide(msg, channel):
    p = msg['params']
    if (msg['method'] != 'tenon.invoke' or p['caller']['module'] != 'demo.pipe.client'
            or (p['service'], p['version'], p['method']) != ('demo.bytes', '1.0', 'download')):
        raise ValueError('unexpected invocation')
    key = p['arguments']['pipe_id']
    meta = request(2, 'pipe.accept', pipe_id=key)
    with os.fdopen(endpoint(channel, 2), 'wb', buffering=0) as writer:
        if meta != dict(pipe_id=key, direction='receive', caller=p['caller'],
                        service=p['service'], version=p['version']):
            raise ValueError('wrong endpoint')
        digest = hashlib.sha256()
        for _ in range(COUNT):
            digest.update(BLOCK)
        # 先返回预期信息，再写大块数据：不能让读端等响应、写端等空位。
        send(id=msg['id'], result={'size': len(BLOCK) * COUNT, 'sha256': digest.hexdigest()})
        until = time.monotonic() + 5
        for _ in range(COUNT):
            rest = memoryview(BLOCK)
            while rest:
                if not select.select([], [writer], [], max(0, until - time.monotonic()))[1]:
                    raise TimeoutError
                n = writer.write(rest)
                if not n:
                    raise OSError('write made no progress')
                rest = rest[n:]


first = recv()
init = first['params']
if first['method'] != 'tenon.initialize' or init['protocol'] != '1.0' or init['pipe']['version'] != '1.0':
    raise ValueError('wrong protocol')
with socket.socket(fileno=init['pipe']['fd']) as channel:
    channel.set_inheritable(False)
    channel.settimeout(5)
    send(id=first['id'], result={})
    request(1, 'ready')
    if init['module']['id'] == 'demo.pipe.client':
        download(init, channel)
    else:
        request_or_stop = recv()
        if request_or_stop['method'] == 'tenon.shutdown':
            send(id=request_or_stop['id'], result={})
            sys.exit(0)
        provide(request_or_stop, channel)
    while True:
        msg = recv()
        if msg['method'] == 'tenon.shutdown':
            send(id=msg['id'], result={})
            break
