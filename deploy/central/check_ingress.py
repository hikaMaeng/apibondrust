"""Read-only checks against the native task. Never print a body or signed header."""

import hashlib
import http.client
import json
import runpy
import socket
import ssl
from pathlib import Path

ingress = runpy.run_path(str(Path(__file__).resolve().parents[1] / "https-ingress.py"))
DOMAIN = ingress["DOMAIN"]


def connect(protocol):
    context = ssl.create_default_context()
    context.set_alpn_protocols([protocol])
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as route:
        route.connect(("192.168.0.128", 18181))
        local = route.getsockname()
    if local[0] != "192.168.0.6":
        raise RuntimeError("unexpected central LAN address")
    key = hashlib.sha256(ingress["KEY"].read_bytes().strip()).digest()
    with socket.create_connection(("127.0.0.1", 18445), timeout=10) as conn:
        conn.sendall(ingress["proxy_header"](key, local, (local[0], 443)))
        tls = context.wrap_socket(conn, server_hostname=DOMAIN)
    if tls.selected_alpn_protocol() != protocol:
        tls.close()
        raise RuntimeError("ALPN mismatch")
    return tls


def probe(path, status, headers=""):
    with connect("http/1.1") as tls:
        tls.sendall(f"GET {path} HTTP/1.1\r\nHost: {DOMAIN}\r\n{headers}Connection: close\r\n\r\n".encode("ascii"))
        with http.client.HTTPResponse(tls) as response:
            response.begin()
            if response.status != status:
                raise RuntimeError(f"{path} returned {response.status}, expected {status}")
            if path == "/admin/" and status == 200 and response.getheader("X-Frame-Options") != "DENY":
                raise RuntimeError("admin security header missing")
            if path == "/v1/models" and not json.load(response).get("data"):
                raise RuntimeError("signed LAN API returned no models")


if __name__ == "__main__":
    with connect("h2"):
        pass
    probe("/v1/models", 200)
    probe("/", 200)
    probe("/admin/", 200)
    probe("/admin/", 403, "Origin: https://example.org\r\n")
    print("Native h2, signed models and NPM root, admin headers and Origin checks passed")
