"""Measure direct GF HTTP and NPM HTTPS, including upload and SSE completion.

APIBOND_DOMAIN_TOKEN optionally supplies a raw Bearer token for the verified
production domain on port 443. Direct LAN requests never use credentials.
"""

import argparse
from contextlib import ExitStack
import csv
from datetime import datetime
import http.client
import json
import os
from pathlib import Path
import ssl
import time
import uuid


DOMAIN = 'apibond.neurondev.net'


def payload(size):
    data = json.dumps({
        'model': 'qwen4-35b',
        'messages': [{'role': 'user', 'content': 'Reply only OK.'}],
        'stream': True,
        'stream_options': {'include_usage': True},
        'temperature': 0,
    }, separators=(',', ':')).encode()
    if not size:
        return data
    if size < len(data):
        raise ValueError('Requested size is smaller than the test message')
    return data[:-1] + b' ' * (size - len(data)) + b'}'


def connect(route, https_port):
    if route == 'lan':
        return http.client.HTTPConnection('192.168.0.128', 18180, timeout=90)
    if route != 'https':
        raise ValueError('Unknown relay route')
    return http.client.HTTPSConnection(DOMAIN, https_port, timeout=90)


def authorize_domain(conn, port, token):
    # Recheck the actual TLS connection, including callers supplying a shared socket.
    sock = conn.sock
    if (port != 443 or not isinstance(conn, http.client.HTTPSConnection)
            or conn.host != DOMAIN or conn.port != 443 or conn.debuglevel
            or not isinstance(sock, ssl.SSLSocket) or sock.server_hostname != DOMAIN
            or sock.getpeername()[1] != 443 or sock.context.keylog_filename
            or not sock.context.check_hostname or sock.context.verify_mode != ssl.CERT_REQUIRED):
        raise ValueError('Domain credentials require verified APIBond HTTPS on port 443')
    if not token.isascii() or not token.isprintable() or ' ' in token:
        raise ValueError('Invalid APIBOND_DOMAIN_TOKEN format')
    return 'Bearer ' + token


def measure(route, pipeline, index, data, https_port, shared=None, *, standard=False):
    # Preserve the bool API for imported callers. None tests gateway auto-selection.
    if standard and pipeline is True:
        raise ValueError('Required mode needs fixed route headers')
    headers = {'Content-Type': 'application/json'}
    if not standard:
        headers.update({
            'X-ApiBond-Backend': 'qwen-tuf',
            'X-ApiBond-Model': 'qwen4-35b',
            'X-Session-Id': 'abtest-' + uuid.uuid4().hex,
        })
    if pipeline is not None:
        headers['X-ApiBond-Pipeline'] = 'true' if pipeline else 'false'
    token = os.environ.get('APIBOND_DOMAIN_TOKEN') if route == 'https' else None
    if token and https_port != 443:
        raise ValueError('Domain credentials cannot be used on a test port')
    conn = shared if shared is not None else connect(route, https_port)
    row = dict(time=datetime.now().astimezone().isoformat(timespec='milliseconds'),
               route=route, pipeline='auto' if pipeline is None else pipeline, standard=standard, i=index, size=len(data))
    start = time.perf_counter()

    def ms():
        return round(1000 * (time.perf_counter() - start), 3)

    try:
        if conn.sock is None:
            conn.connect()
        sock = conn.sock
        row['connect_ms'] = ms()
        if token:
            headers['Authorization'] = authorize_domain(conn, https_port, token)
        conn.request('POST', '/v1/chat/completions', data, headers)
        row['send_ms'] = ms()
        response = conn.getresponse()
        row.update(head_ms=ms(), status=response.status, backend=response.getheader('X-ApiBond-Backend'))
        if response.status != 200 or row['backend'] != 'qwen-tuf':
            raise RuntimeError(row)
        first = visible = reason = None
        done = False
        usage = {}
        for line in response:
            if not line.startswith(b'data:'):
                continue
            if line[5:].strip() == b'[DONE]':
                done = True
                continue
            event = json.loads(line[5:])
            usage = event.get('usage') or usage
            for choice in event.get('choices', []):
                delta = choice.get('delta', {})
                if delta.get('content'):
                    visible = visible or ms()
                if visible or delta.get('reasoning_content') or delta.get('reasoning'):
                    first = first or ms()
                reason = choice.get('finish_reason') or reason
        counts = (usage.get('prompt_tokens'), usage.get('completion_tokens'))
        if any(count is not None and type(count) is not int for count in counts):
            raise RuntimeError('Invalid usage counters')
        row.update(first_ms=first, visible_ms=visible, total_ms=ms(), done=done, finish=reason,
                   prompt_tokens=counts[0], completion_tokens=counts[1])
        if not done or reason != 'stop' or not visible:
            raise RuntimeError(row)
        if shared is not None and conn.sock is not sock:
            raise RuntimeError('Connection closed during reuse test')
        return row
    except Exception:
        if token:
            # HTTP parser errors and server-controlled fields may echo request headers.
            status = row.get('status')
            detail = f' (HTTP {status})' if type(status) is int else ''
            raise RuntimeError('Authenticated HTTPS measurement failed' + detail) from None
        raise
    finally:
        if shared is None:
            conn.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('csv', type=Path)
    parser.add_argument('--route', choices=['lan', 'https', 'both'], default='both')
    parser.add_argument('--https-port', type=int, default=443, help='Nonstandard ports require APIBOND_DOMAIN_TOKEN to be unset')
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--compare-pipeline', action='store_true', help='Compare explicit false and true pipeline headers')
    modes.add_argument('--compare-auto', action='store_true', help='Compare explicit false against header omission')
    modes.add_argument('--pipeline', choices=['false', 'true', 'auto'], help='Omit the pipeline header in auto mode')
    parser.add_argument('--standard', action='store_true', help='Omit backend, model and session headers')
    parser.add_argument('--reuse', action='store_true', help='Keep one connection per route after warm-up')
    parser.add_argument('--rounds', type=int, default=5)
    args = parser.parse_args()
    if args.route != 'lan' and args.https_port != 443 and os.environ.get('APIBOND_DOMAIN_TOKEN'):
        parser.error('Domain credentials cannot be used on a test port')
    routes = ['lan', 'https'] if args.route == 'both' else [args.route]
    if args.standard and (args.compare_pipeline or args.pipeline == 'true'):
        parser.error('Required mode needs fixed route headers')
    mode = args.pipeline or ('auto' if args.standard else 'false')
    initial = {'false': False, 'true': True, 'auto': None}[mode]
    choices = [False, None] if args.compare_auto else [False, True] if args.compare_pipeline else [initial]
    cases = [(r, p) for p in choices for r in routes]
    warm_mode = None if args.standard else False
    data = payload(32 * 1024 * 1024)
    with ExitStack() as stack, args.csv.open('x', newline='', encoding='utf-8') as output:
        pool = {}
        if args.reuse:
            for route in routes:
                pool[route] = connect(route, args.https_port)
                stack.callback(pool[route].close)
        warm = measure(routes[0], warm_mode, -1, payload(0), args.https_port, pool.get(routes[0]), standard=args.standard)
        writer = csv.DictWriter(output, fieldnames=list(warm), lineterminator='\n')
        writer.writeheader()
        writer.writerow(warm)
        if args.reuse:
            for route in routes[1:]:
                writer.writerow(measure(route, warm_mode, -1, payload(0), args.https_port, pool[route], standard=args.standard))
        for i in range(args.rounds):
            for route, pipeline in (cases if i % 2 == 0 else reversed(cases)):
                row = measure(route, pipeline, i, data, args.https_port, pool.get(route), standard=args.standard)
                writer.writerow(row)
                output.flush()
                print(route, row['pipeline'], i, row['head_ms'], row['first_ms'], row['total_ms'], flush=True)
                if row['head_ms'] > 4000 or row['prompt_tokens'] != warm['prompt_tokens']:
                    raise RuntimeError('Check backend load and input token count before continuing')


if __name__ == '__main__':
    main()
