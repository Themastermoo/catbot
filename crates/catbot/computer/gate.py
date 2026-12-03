#!/usr/bin/env python3
"""The gate beside a bot's computer (stage 36.4), for "Listed sites only" and "Offline".

The computer sits on a network of its own with no way out; the gate is on that network and the
ordinary one. It does two things:

- Carries the live screen: port 6080 here goes on to the computer's 6080 (CATBOT_SCREEN), so
  Catbot's view works though the computer itself can't publish a port.
- Is the only way out: an HTTP proxy on 3128 that lets through only the sites in CATBOT_SITES
  (comma-separated; "github.com" also lets through "api.github.com"). With none listed, nothing
  goes out: that's "Offline".

Python's standard library only, so it runs in the computer's own image.
"""
import os
import socket
import sys
import threading

SITES = [s.strip().lower().lstrip(".") for s in os.environ.get("CATBOT_SITES", "").split(",") if s.strip()]
SCREEN = os.environ.get("CATBOT_SCREEN", "computer:6080")
PROXY_PORT = int(os.environ.get("CATBOT_PROXY_PORT", "3128"))
SCREEN_PORT = int(os.environ.get("CATBOT_SCREEN_PORT", "6080"))


def allowed(host):
    host = host.strip().lower().rstrip(".")
    return any(host == site or host.endswith("." + site) for site in SITES)


def pipe(a, b):
    try:
        while True:
            data = a.recv(65536)
            if not data:
                break
            b.sendall(data)
    except OSError:
        pass
    finally:
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


def join(a, b):
    threading.Thread(target=pipe, args=(a, b), daemon=True).start()
    pipe(b, a)
    a.close()
    b.close()


def split_host(text, default_port):
    if text.startswith("["):
        host, _, rest = text[1:].partition("]")
        port = rest.lstrip(":") or default_port
    elif text.count(":") == 1:
        host, port = text.split(":")
    else:
        host, port = text, default_port
    return host, int(port)


def refuse(conn, host):
    body = f"Catbot's gate: {host} isn't on this bot's list of allowed sites.\n".encode()
    conn.sendall(b"HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: " + str(len(body)).encode() + b"\r\nConnection: close\r\n\r\n" + body)
    conn.close()


def proxy(conn):
    head = b""
    while b"\r\n\r\n" not in head:
        got = conn.recv(65536)
        if not got:
            conn.close()
            return
        head += got
        if len(head) > 65536:
            conn.close()
            return
    first, _, rest = head.partition(b"\r\n")
    try:
        method, target, version = first.decode("latin-1").split(" ")
    except ValueError:
        conn.close()
        return
    if method.upper() == "CONNECT":
        host, port = split_host(target, 443)
        if not allowed(host):
            refuse(conn, host)
            return
        try:
            out = socket.create_connection((host, port), timeout=20)
        except OSError:
            conn.sendall(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
            conn.close()
            return
        out.settimeout(None)
        conn.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
        extra = head.partition(b"\r\n\r\n")[2]
        if extra:
            out.sendall(extra)
        join(conn, out)
        return
    # Plain http: an absolute address, passed on as a path.
    if not target.lower().startswith("http://"):
        conn.close()
        return
    hostport, _, path = target[len("http://"):].partition("/")
    host, port = split_host(hostport, 80)
    if not allowed(host):
        refuse(conn, host)
        return
    try:
        out = socket.create_connection((host, port), timeout=20)
    except OSError:
        conn.sendall(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
        conn.close()
        return
    out.settimeout(None)
    out.sendall(f"{method} /{path} {version}\r\n".encode("latin-1") + rest)
    join(conn, out)


def screen(conn):
    host, port = split_host(SCREEN, 6080)
    try:
        out = socket.create_connection((host, port), timeout=20)
    except OSError:
        conn.close()
        return
    out.settimeout(None)
    join(conn, out)


def serve(port, handle):
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("0.0.0.0", port))
    s.listen(64)
    while True:
        conn, _ = s.accept()
        threading.Thread(target=handle, args=(conn,), daemon=True).start()


if __name__ == "__main__":
    threading.Thread(target=serve, args=(SCREEN_PORT, screen), daemon=True).start()
    try:
        serve(PROXY_PORT, proxy)
    except KeyboardInterrupt:
        sys.exit(0)
