"""Separate host observations from public, unmodified build measurements."""
import argparse
from contextlib import closing, ExitStack
from http.client import HTTPConnection
import json
from pathlib import Path
import socket
from statistics import median
import subprocess
from time import monotonic, sleep

from progress import (DEADLINE_MS, LOCAL, connect, fast, p99, partial_uploads,
                      process, reply, require)

ROOT = Path(__file__).resolve().parents[5]
ORDER = ROOT / "apps/order_service/slime_native"


def timing_copy(compiler, out):
    # This extra executable reports dispatch lag in the server's clock domain.
    # Never use its size, latency or throughput as release measurements.
    out.mkdir(parents=True)
    (out / "src").mkdir()
    (out / "slime.toml").write_bytes((ORDER / "slime.toml").read_bytes())
    source = (ORDER / "src/main.slime").read_text()
    dispatch = ('                            queue_http_reply(slot, 504u32, err_body("deadline")'
                '.as_str(), false, out_stride, mut out_buf, mut out_len, mut out_pos, mut close_after)\n'
                '                            phases[slot] = 3u32\n'
                '                            close_now = step_conn')
    require(source.count(dispatch) == 1, "unrecognized timeout dispatch")
    clock = """                            let mut skew = String.new()
                            skew.push_u64_dec(Clock.now_ns() - req_deadline[slot])
                            println(skew.as_str())
"""
    main = out / "src/main.slime"
    main.write_text(source.replace(dispatch, clock + dispatch))
    subprocess.run([compiler, "build", main, "--target", "native", "--release",
                    "-o", out], check=True)
    return out / "main"


def deadlines(compiler, out):
    binary = timing_copy(compiler, out)
    for i in range(3):
        db = (out / f"probe{i}.sqlite").absolute()
        args = ["--db", db, "--port", "0", "--timeout-ms", str(DEADLINE_MS)]
        with process(binary, args, 4, db) as child:
            port = json.loads(child.stdout.readline())["port"]
            partial_uploads(port, orders=True)
            child.terminate()
            data, _ = child.communicate(timeout=5)
            skew = [int(n) / 1e6 for n in data.splitlines()]
            require(len(skew) == 281, f"expected 281 clock readings, got {len(skew)}")
            print(f"dispatch lag after deadline ms, min/median/p99/max "
                  f"{min(skew)}/{median(skew)}/{p99(skew)}/{max(skew)}", flush=True)


def snapshot(app, sockets, expected):
    # Attribute established sockets by peer port. Report other connections
    # separately so unrelated local traffic cannot hide a retained test peer.
    lines = subprocess.check_output(
        ["lsof", "-nP", "-a", "-p", str(app.pid), "-iTCP", "-F", "n"], text=True
    ).splitlines()
    remote = {int(line.split(":")[-1]) for line in lines
              if line.startswith("n") and "->" in line}
    listeners = sum(line.startswith("n") and "->" not in line for line in lines)
    rss = int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(app.pid)], text=True))
    owned = len(remote & sockets)
    print(f"listeners={listeners} test peers={owned} other peers={len(remote - sockets)} "
          f"RSS KiB={rss}", flush=True)
    require(listeners == 1 and owned == expected, "wrong server socket set")


def peers(stack, port):
    clients = [stack.enter_context(connect(port)) for _ in range(1000)]
    ports = {client.getsockname()[1] for client in clients}
    return clients, ports


def recovery(binary):
    with socket.socket() as sock:
        sock.bind((LOCAL, 0))
        port = sock.getsockname()[1]
    with process(binary, [f"{LOCAL}:{port}"], 1) as app:
        sleep(0.3)
        snapshot(app, set(), 0)
        for _ in range(3):
            with ExitStack() as stack:
                clients, ports = peers(stack, port)
                for client in clients:
                    client.sendall(b"P")
                sleep(0.2)
                snapshot(app, ports, 1000)
                for client in clients:
                    reply(client, 504)
                    require(client.recv(1) == b"", "extra bytes")
            sleep(0.2)
            snapshot(app, ports, 0)
            with closing(HTTPConnection(LOCAL, port, timeout=2)) as client:
                start = monotonic()
                client.connect()
                dial = (monotonic() - start) * 1000
                elapsed = fast(client, "/recovered")
                print(f"post-burst ms connect={dial:.3f} request={elapsed:.3f} "
                      f"total={dial+elapsed:.3f}", flush=True)
        with ExitStack() as stack:
            clients, ports = peers(stack, port)
            sleep(0.2)
            snapshot(app, ports, 1000)
            start = monotonic()
            app.terminate()
            app.wait(3)
            print("shutdown seconds", monotonic() - start, "status", app.returncode)
            require(all(client.recv(1) == b"" for client in clients), "idle peers received data")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path)
    parser.add_argument("server", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    deadlines(args.compiler, args.out)
    recovery(args.server)
