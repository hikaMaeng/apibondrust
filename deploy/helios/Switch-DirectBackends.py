"""Apply the central PC's LAN endpoint addresses using the native dashboard bridge."""

import json
from pathlib import Path
import sys
import time
from urllib.parse import urlsplit, urlunsplit
from urllib.request import ProxyHandler, Request, build_opener


ROOT = Path(r'C:\Users\USER\Desktop\APIBond\app')
BRIDGE = 'http://127.0.0.1:18183'
CENTRAL = '192.168.0.6'
PORTS = {
    'voice-tts': (28765, 8765),
    'voice-asr': (28765, 8765),
    'unsloth-studio-images': (8889, 8889),
    'unsloth-studio-videos': (8889, 8889),
    'ace-music-local': (23765, 23765),
    'comicai-klein-local': (18890, 18890),
    'modu-adot': (18765, 18765),
    'modu-kakao': (18765, 18765),
    'modu-goover': (18765, 18765),
    'meshes': (18781, 18781),
}


def request(endpoint, body=None):
    env = ROOT / 'dashboard/apps/dashboard/docker/.env'
    token = next(line.split('=', 1)[1] for line in env.read_text(encoding='utf-8').splitlines()
                 if line.startswith('APIBOND_BRIDGE_TOKEN='))
    headers = {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'}
    data = json.dumps(body, ensure_ascii=False).encode('utf-8') if body is not None else None
    with build_opener(ProxyHandler({})).open(Request(BRIDGE + endpoint, data=data, headers=headers), timeout=10) as reply:
        return json.load(reply)


def switch(include_modu=False):
    settings = request('/settings-read', {})
    ports = {name: value for name, value in PORTS.items() if include_modu or not name.startswith('modu-')}
    changes = 0
    for name, (old_port, port) in ports.items():
        backend = settings['backends'][name]
        url = urlsplit(backend['base_url'])
        if url.scheme != 'http' or url.username or url.password:
            raise RuntimeError(f'Unexpected backend URL for {name}')
        if url.hostname == CENTRAL and url.port == port:
            continue
        if url.hostname != '127.0.0.1' or url.port != old_port:
            raise RuntimeError(f'Backend {name} has changed since migration')
        backend['base_url'] = urlunsplit(url._replace(netloc=f'{CENTRAL}:{port}'))
        changes += 1
    if not changes:
        print('Direct backend addresses already configured')
        return
    body = {key: settings[key] for key in ('revision', 'models', 'backends', 'auto', 'decisions')}
    job = request('/settings-save', body)
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        state = request('/settings-job')
        if state.get('id') != job['id']:
            raise RuntimeError('Settings job was replaced unexpectedly')
        if state['state'] == 'failed':
            raise RuntimeError('Backend update failed: ' + state.get('error', 'unknown'))
        if state['state'] == 'succeeded':
            updated = request('/settings-read', {})
            for name, (_, port) in ports.items():
                url = urlsplit(updated['backends'][name]['base_url'])
                if url.hostname != CENTRAL or url.port != port:
                    raise RuntimeError(f'Backend route not applied: {name}')
                print(name, updated['backends'][name]['base_url'])
            print(f'{changes} backends updated; native mode={state.get("mode")}')
            return
        time.sleep(1)
    raise RuntimeError('Settings update has not completed')


if __name__ == '__main__':
    switch(include_modu='--include-modu' in sys.argv[1:])
