#!/usr/bin/env python3
"""Fake parked_readers server that fills its listen queue before the post-close probe."""

import socket
import sys
import time


def accept_preface(listener):
    peer, _ = listener.accept()
    if peer.recv(1) != b"\xa5":
        raise ValueError("missing preface")
    return peer


def main():
    readers = int(sys.argv[1])
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1024)
    print(listener.getsockname()[1], flush=True)
    parked = []
    for _ in range(readers):
        peer = accept_preface(listener)
        peer.sendall(b"!")
        parked.append(peer)
    probe = accept_preface(listener)
    probe.sendall(b"!")
    if probe.recv(2) != b"OK":
        raise ValueError("missing probe token")
    probe.sendall(b"OK")
    probe.close()
    for peer in parked:
        token = peer.recv(2)
        peer.sendall(token)
        peer.close()
    print("drained", flush=True)
    before_close = accept_preface(listener)
    before_close.sendall(b"!")
    if before_close.recv(2) != b"OK":
        raise ValueError("missing before_close token")
    before_close.sendall(b"OK")
    before_close.close()
    blockers = []
    for _ in range(128):
        blocker = socket.socket()
        blocker.connect(listener.getsockname())
        blockers.append(blocker)
    time.sleep(30)


if __name__ == "__main__":
    main()
