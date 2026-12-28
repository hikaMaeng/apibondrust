"""Measure connection setup, upload, headers and SSE end for a pinned backend."""

import argparse
from contextlib import ExitStack
import csv
from datetime import datetime
import http.client
import json
from pathlib import Path
import socket
import time
import uuid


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
    # Keep the genuine Host, SNI and CA verification on an isolated test port.
    conn = http.client.HTTPSConnection('apibond.neurondev.net', 443, timeout=90)
    conn._create_connection = lambda addr, *a, **kw: socket.create_connection(
        ('192.168.0.6', https_port), *a, **kw)
    return conn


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
        row.update(first_ms=first, visible_ms=visible, total_ms=ms(), done=done, finish=reason,
                   prompt_tokens=usage.get('prompt_tokens'), completion_tokens=usage.get('completion_tokens'))
        if not done or reason != 'stop' or not visible:
            raise RuntimeError(row)
        if shared is not None and conn.sock is not sock:
            raise RuntimeError('Connection closed during reuse test')
        return row
    finally:
        if shared is None:
            conn.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('csv', type=Path)
    parser.add_argument('--route', choices=['lan', 'https', 'both'], default='both')
    parser.add_argument('--https-port', type=int, default=443)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--compare-pipeline', action='store_true', help='Compare explicit false and true pipeline headers')
    modes.add_argument('--compare-auto', action='store_true', help='Compare explicit false against header omission')
    modes.add_argument('--pipeline', choices=['false', 'true', 'auto'], help='Omit the pipeline header in auto mode')
    parser.add_argument('--standard', action='store_true', help='Omit backend, model and session headers')
    parser.add_argument('--reuse', action='store_true', help='Keep one connection per route after warm-up')
    parser.add_argument('--rounds', type=int, default=5)
    args = parser.parse_args()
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
