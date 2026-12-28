"""Pass TLS through. Only APIBond listeners receive signed PROXY v2."""

import argparse
import asyncio
import hashlib
import hmac
import ipaddress
import logging
import ssl
import struct
import time
from pathlib import Path

DOMAIN = "apibond.neurondev.net"
KEY = Path(__file__).resolve().parents[1] / "work/live/.apibond/ingress.key"
ENABLED = KEY.with_name("native-https.enabled")
READY = KEY.parents[1] / "central-https/ready"
NATIVE_PORT = 18445


def server_name(tls, name, context):
    tls.apibond = bool(name and name.rstrip(".").lower() == DOMAIN)
    # Parse the ClientHello only. No handshake response goes to the client.
    return ssl.ALERT_DESCRIPTION_UNRECOGNIZED_NAME


HELLO = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
HELLO.sni_callback = server_name


async def inspect_hello(reader):
    incoming = ssl.MemoryBIO()
    tls = HELLO.wrap_bio(incoming, ssl.MemoryBIO(), server_side=True)
    prefix = bytearray()
    while len(prefix) < 65536:
        block = await reader.read(16384)
        if not block:
            raise EOFError
        prefix.extend(block)
        incoming.write(block)
        try:
            tls.do_handshake()
        except ssl.SSLWantReadError:
            continue
        except ssl.SSLError:
            break
        break
    return getattr(tls, "apibond", False), prefix


def proxy_header(key, peer, local):
    src, dst = (ipaddress.ip_address(addr[0]) for addr in (peer, local))
    signature = hmac.digest(key, src.packed, "sha256").hex().encode("ascii")
    body = src.packed + dst.packed + struct.pack("!HHBH", peer[1], local[1], 0xE0, len(signature)) + signature
    return b"\r\n\r\n\0\r\nQUIT\n" + struct.pack("!BBH", 0x21, 0x11 if src.version == 4 else 0x21, len(body)) + body


async def copy(reader, writer):
    while data := await reader.read(65536):
        writer.write(data)
        await writer.drain()
    writer.write_eof()


def native_enabled():
    try:
        return ENABLED.read_bytes() == b"on" and 0 <= time.time() - READY.stat().st_mtime < 45
    except OSError:
        return False


async def connect_upstream(args, bond):
    if not bond:
        return await asyncio.open_connection("127.0.0.1", args.other)
    # An explicit port is for isolated relay probes. The live listener uses
    # both the operator switch and the native process's renewable lease.
    port = getattr(args, "native", None)
    if port is None and native_enabled():
        port = NATIVE_PORT
    if port:
        try:
            async with asyncio.timeout(0.75):
                return await asyncio.open_connection("127.0.0.1", port)
        except (OSError, TimeoutError):
            pass
    # Only retry before writing the signed preface or any client data.
    return await asyncio.open_connection("127.0.0.1", args.bond)


async def relay(reader, client, key, args):
    upstream = None
    try:
        async with asyncio.timeout(15):
            bond, prefix = await inspect_hello(reader)
            response, upstream = await connect_upstream(args, bond)
            if bond:
                upstream.write(proxy_header(key, client.get_extra_info("peername"), client.get_extra_info("sockname")))
            upstream.write(prefix)
            await upstream.drain()
        async with asyncio.TaskGroup() as tasks:
            tasks.create_task(copy(reader, upstream))
            tasks.create_task(copy(response, client))
    except* (EOFError, OSError, TimeoutError):
        pass
    finally:
        if upstream:
            upstream.close()
        client.close()


async def main(args):
    secret = KEY.read_bytes().strip()
    if len(secret) < 32:
        raise ValueError("invalid ingress key")
    key = hashlib.sha256(secret).digest()
    if len({args.port, args.other, args.bond, NATIVE_PORT}) != 4:
        raise ValueError("listener and upstream ports must differ")
    server = await asyncio.start_server(lambda r, w: relay(r, w, key, args), args.bind, args.port, backlog=1024)
    logging.info("Listening on %s", server.sockets)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", default=None)
    parser.add_argument("--port", type=int, default=443)
    parser.add_argument("--other", type=int, default=18443)
    parser.add_argument("--bond", type=int, default=18444)
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
    asyncio.run(main(parser.parse_args()))
