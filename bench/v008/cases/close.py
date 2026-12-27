"""Close-after-response services must not execute a pipelined second write."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import shlex
import socket
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "apps/dispatch/server"))
import verify as dispatch
sys.path.insert(0, str(ROOT / "bench/v007/shop"))
from http_client import format_request, send_request
from launcher import ServerSpec, launch_server
from model import LedgerModel, ORDER_A, ORDER_B


def exchange(port, first, second, expected):
    # Read through FIN and compare the whole body. HTTPResponse alone can
    # silently buffer and discard a second reply when the reader is closed.
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        sock.sendall(first + second)
        with sock.makefile("rb") as stream:
            raw = stream.read(65537)
    validate(raw, expected)
    return raw


def validate(raw, expected):
    assert len(raw) <= 65536
    head, body = raw.split(b"\r\n\r\n", 1)
    lines = head.split(b"\r\n")
    status, payload = expected
    assert lines[0].startswith(f"HTTP/1.1 {status} ".encode()), lines[0]
    headers = [line.lower().split(b":", 1) for line in lines[1:]]
    assert [v.strip() for k, v in headers if k == b"content-length"] == [str(len(payload)).encode()]
    assert [v.strip() for k, v in headers if k == b"connection"] == [b"close"], headers
    assert body == payload, body


def shop_wire():
    return [format_request(order, headers={"Connection": "keep-alive"}) for order in (ORDER_A, ORDER_B)]


def dispatch_wire():
    return [format_request(data, path=route, headers={
        "Connection": "keep-alive", "Content-Type": "text/plain", "Origin": dispatch.ORIGIN,
    }) for route, data in (("/reserve", dispatch.A), ("/cancel", {"id": 1}))]


def check(shop, service, folder, verify):
    model = LedgerModel()
    order = model.post(ORDER_A)
    receipt = (201, b'{"id":1,"point":7,"version":1}')
    orders, reservations = folder / "shop.db", folder / "dispatch.db"
    if not verify:
        folder.mkdir()
        spec = ServerSpec.from_command(
            f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {shlex.quote(str(shop))} --db {{db}} --port {{port}}")
        with launch_server(spec, orders) as server:
            raw = exchange(server.port, *shop_wire(), order)
            (folder / "shop.http").write_bytes(raw)
            model.check(orders)
            assert send_request(server.port, ORDER_A) == order
        with dispatch.server(reservations, service) as (_, port):
            raw = exchange(port, *dispatch_wire(), receipt)
            (folder / "dispatch.http").write_bytes(raw)
            assert dispatch.request(port, "reserve", dispatch.A) == receipt
    model.check(orders)
    dispatch.verify_rows(reservations, (0, 1), [(1, 0)], [(1, "reserved")])
    inputs = {key: sha256(path.read_bytes()).hexdigest() for key, path in
              (("shop", shop), ("dispatch", service))}
    for name, expected in (("shop", order), ("dispatch", receipt)):
        validate((folder / f"{name}.http").read_bytes(), expected)
    manifest = folder / "inputs.json"
    if not verify:
        manifest.write_text(json.dumps(inputs) + "\n")
    assert json.loads(manifest.read_bytes()) == inputs
    print("Verified Shop and Dispatch close after one reply, retry and durable state")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("close verification requires assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("shop", "dispatch", "directory"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    check(args.shop.resolve(), args.dispatch.resolve(), args.directory.resolve(), args.verify)
