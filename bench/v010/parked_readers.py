"""Drive a native parked_readers server on loopback and emit JSON lines."""

import argparse
from contextlib import ExitStack
import ctypes
import errno
import hashlib
import json
import os
from pathlib import Path
import random
import select
import socket
import struct
import subprocess
import sys
from time import perf_counter, sleep


DARWIN_STATES = {
    0: "CLOSED", 1: "LISTEN", 2: "SYN_SENT", 3: "SYN_RCVD",
    4: "ESTABLISHED", 5: "CLOSE_WAIT", 6: "FIN_WAIT_1", 7: "CLOSING",
    8: "LAST_ACK", 9: "FIN_WAIT_2", 10: "TIME_WAIT",
}
LINUX_STATES = {
    0: "CLOSED", 1: "ESTABLISHED", 2: "SYN_SENT", 3: "SYN_RECV",
    4: "FIN_WAIT1", 5: "FIN_WAIT2", 6: "TIME_WAIT", 7: "CLOSE",
    8: "CLOSE_WAIT", 9: "LAST_ACK", 10: "LISTEN", 11: "CLOSING",
    12: "NEW_SYN_RECV",
}
PROC_STATES = {
    1: "ESTABLISHED", 2: "SYN_SENT", 3: "SYN_RECV", 4: "FIN_WAIT1",
    5: "FIN_WAIT2", 6: "TIME_WAIT", 7: "CLOSE", 8: "CLOSE_WAIT",
    9: "LAST_ACK", 10: "LISTEN", 11: "CLOSING",
}

TIMEOUT_SECONDS = 5
TRACE_INTERVAL_SECONDS = 0.25


class RunFailure(RuntimeError):
    def __init__(self, detail):
        super().__init__(detail.get("error", "benchmark run failed"))
        self.detail = detail


def receive_line(server):
    deadline = perf_counter() + TIMEOUT_SECONDS
    line = bytearray()
    while len(line) < 32:
        remaining = deadline - perf_counter()
        if remaining <= 0 or not select.select([server.stdout], [], [], remaining)[0]:
            raise TimeoutError("server did not report progress")
        byte = os.read(server.stdout.fileno(), 1)
        if byte == b"\n":
            return bytes(line)
        if not byte:
            raise RuntimeError(f"server exited early (status {server.wait(timeout=TIMEOUT_SECONDS)})")
        line.extend(byte)
    raise ValueError("invalid server progress line")


def receive_echo(peer, token):
    reply = bytearray()
    while len(reply) <= len(token):
        data = peer.recv(3)
        if not data:
            break
        reply.extend(data)
    if reply != token:
        raise ValueError(f"expected {token!r} and EOF, got {reply!r}")


def tcp_info(peer):
    if sys.platform == "darwin":
        option = getattr(socket, "TCP_CONNECTION_INFO", None)
        states = DARWIN_STATES
    else:
        option = getattr(socket, "TCP_INFO", None)
        states = LINUX_STATES
    if option is None:
        return {"state": "unavailable"}
    try:
        raw = peer.getsockopt(socket.IPPROTO_TCP, option, 128)
    except OSError as error:
        return {"state": str(error)}
    if not raw:
        return {"state": "unavailable"}
    info = {"state": states.get(raw[0], str(raw[0]))}
    if sys.platform == "darwin" and len(raw) >= 112:
        rto, maxseg, ssthresh, cwnd, snd_wnd, snd_sbbytes, rcv_wnd, rttcur, srtt, rttvar = struct.unpack_from("<10I", raw, 12)
        txp, txb, txrb, rxp, rxb, _, txrp = struct.unpack_from("<7Q", raw, 56)
        info.update({
            "rto_ms": rto, "maxseg": maxseg, "snd_ssthresh": ssthresh,
            "snd_cwnd": cwnd, "snd_wnd": snd_wnd, "snd_sbbytes": snd_sbbytes,
            "rcv_wnd": rcv_wnd, "rttcur_ms": rttcur, "srtt_ms": srtt,
            "rttvar": rttvar, "tx_packets": txp, "tx_bytes": txb,
            "tx_retransmit_bytes": txrb, "rx_packets": rxp, "rx_bytes": rxb,
            "tx_retransmit_packets": txrp,
        })
    elif sys.platform != "darwin" and len(raw) >= 104:
        values = struct.unpack_from("<24I", raw, 8)
        info.update({
            "retransmits": raw[2], "rto_us": values[0], "lost": values[6],
            "retrans": values[7], "rtt_us": values[15], "rttvar_us": values[16],
            "snd_ssthresh": values[17], "snd_cwnd": values[18],
            "total_retrans": values[23],
        })
    return info


def tcp_state(peer):
    return tcp_info(peer)["state"]


if sys.platform == "darwin":
    _libprocinfo = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
    _libprocinfo.proc_pidinfo.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_uint64, ctypes.c_void_p, ctypes.c_int]
    _libprocinfo.proc_pidinfo.restype = ctypes.c_int
    _libprocinfo.proc_pidfdinfo.argtypes = [ctypes.c_int, ctypes.c_uint32, ctypes.c_int, ctypes.c_void_p, ctypes.c_int]
    _libprocinfo.proc_pidfdinfo.restype = ctypes.c_int


def _darwin_socket_records(pid):
    size = 32768
    while True:
        buffer = ctypes.create_string_buffer(size)
        written = _libprocinfo.proc_pidinfo(pid, 1, 0, buffer, size)
        if written <= 0:
            return
        if written < size:
            data = buffer.raw[:written]
            break
        size *= 2
    for offset in range(0, len(data), 8):
        fd, fd_type = struct.unpack_from("<iI", data, offset)
        if fd_type != 2:
            continue
        info = ctypes.create_string_buffer(792)
        if _libprocinfo.proc_pidfdinfo(pid, fd, 3, info, 792) != 792:
            continue
        raw = info.raw
        if struct.unpack_from("<i", raw, 180)[0] != 6:
            continue
        local_port = socket.ntohs(struct.unpack_from("<i", raw, 268)[0] & 0xFFFF)
        foreign_port = socket.ntohs(struct.unpack_from("<i", raw, 264)[0] & 0xFFFF)
        state_code = struct.unpack_from("<i", raw, 344)[0]
        queue_depth, incomplete, queue_limit = struct.unpack_from("<hhh", raw, 194)
        yield local_port, foreign_port, DARWIN_STATES.get(state_code, str(state_code)), queue_depth, incomplete, queue_limit


def _proc_tcp_records():
    for name in ("/proc/net/tcp", "/proc/net/tcp6"):
        try:
            text = Path(name).read_text(encoding="ascii")
        except FileNotFoundError:
            continue
        for line in text.splitlines()[1:]:
            fields = line.split()
            if len(fields) < 4:
                continue
            local_hex = fields[1].rsplit(":", 1)[1]
            foreign_hex = fields[2].rsplit(":", 1)[1]
            local_port = int(local_hex, 16)
            foreign_port = int(foreign_hex, 16)
            state_code = int(fields[3], 16)
            tx_queue, rx_queue = (int(part, 16) for part in fields[4].split(":"))
            depth = rx_queue if state_code == 10 else 0
            limit = tx_queue if state_code == 10 else 0
            yield local_port, foreign_port, PROC_STATES.get(state_code, str(state_code)), depth, 0, limit


def server_diagnostics(pid, server_port):
    records = _darwin_socket_records(pid) if sys.platform == "darwin" else _proc_tcp_records()
    listener = None
    server_states = {}
    remote_states = {}
    server_sockets = 0
    for local_port, foreign_port, state, depth, incomplete, limit in records:
        if local_port == server_port:
            server_sockets += 1
            server_states[state] = server_states.get(state, 0) + 1
            if state == "LISTEN":
                listener = {
                    "state": state, "queue_depth": depth,
                    "incomplete_queue_depth": incomplete, "queue_limit": limit,
                }
        if foreign_port == server_port:
            remote_states[state] = remote_states.get(state, 0) + 1
    return {
        "listener": listener,
        "server_endpoint_states": server_states,
        "remote_endpoint_states": remote_states,
        "server_tcp_sockets": server_sockets,
    }


def rss_kib(pid):
    return int(subprocess.check_output(["ps", "-p", str(pid), "-o", "rss="], timeout=5))


def thread_count(pid):
    if sys.platform == "darwin":
        table = subprocess.check_output(["ps", "-M", "-p", str(pid)], timeout=5)
        return len(table.splitlines()) - 1
    return int(subprocess.check_output(["ps", "-p", str(pid), "-o", "nlwp="], timeout=5))


def binary_identity(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return {"name": path.name, "bytes": path.stat().st_size, "sha256": digest.hexdigest()}


def elapsed_ms(start):
    return round(1000 * (perf_counter() - start), 3)


def socket_snapshot(server, port, peer, elapsed):
    sample = {
        "elapsed_ms": elapsed,
        "server_running": server.poll() is None,
        "client": tcp_info(peer),
        **server_diagnostics(server.pid, port),
    }
    if sample["server_running"]:
        sample["server_rss_kib"] = rss_kib(server.pid)
        sample["server_threads"] = thread_count(server.pid)
    return sample


def connect_peer(server, address, peer, trace, start):
    deadline = start + TIMEOUT_SECONDS
    peer.settimeout(TIMEOUT_SECONDS)
    peer.setblocking(False)
    code = peer.connect_ex(address)
    if code not in (0, errno.EINPROGRESS, errno.EWOULDBLOCK, errno.EALREADY):
        raise OSError(code, os.strerror(code))
    if code != 0:
        poller = select.poll()
        poller.register(peer, select.POLLOUT)
        last_sample = perf_counter()
        while True:
            remaining = deadline - perf_counter()
            if remaining <= 0:
                raise TimeoutError("timed out")
            timeout_ms = max(1, int(min(remaining, TRACE_INTERVAL_SECONDS) * 1000))
            events = poller.poll(timeout_ms)
            if events:
                error = peer.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR)
                if error:
                    raise OSError(error, os.strerror(error))
                break
            now = perf_counter()
            if now - last_sample >= TRACE_INTERVAL_SECONDS:
                trace.append(socket_snapshot(server, address[1], peer, elapsed_ms(start)))
                last_sample = now
    peer.setblocking(True)
    peer.settimeout(TIMEOUT_SECONDS)


def probe(server, address, name, used_ports, sample):
    before = server_diagnostics(server.pid, address[1])
    sample[f"{name}_listen_queue"] = before["listener"]
    sample[f"{name}_server_endpoint_states"] = before["server_endpoint_states"]
    sample[f"{name}_remote_endpoint_states"] = before["remote_endpoint_states"]
    with socket.socket() as peer:
        trace = []
        phase = "connect"
        start = perf_counter()
        try:
            connect_peer(server, address, peer, trace, start)
            sample[f"{name}_connect_ms"] = elapsed_ms(start)
            phase = "greeting"
            peer.sendall(b"\xa5")
            if peer.recv(1) != b"!":
                raise ValueError("missing greeting")
            phase = "echo and EOF"
            peer.sendall(b"OK")
            receive_echo(peer, b"OK")
        except (OSError, TimeoutError, ValueError) as error:
            try:
                port = peer.getsockname()[1] or None
            except OSError:
                port = None
            diagnostics = server_diagnostics(server.pid, address[1])
            detail = {
                **sample, "outcome": "failed", "probe": name, "phase": phase, "error": str(error),
                "elapsed_ms": elapsed_ms(start), "tcp_state": tcp_state(peer),
                "tcp_info": tcp_info(peer),
                "reused_port": port in used_ports if port is not None else None,
                "server_running": server.poll() is None,
                "listen_queue": diagnostics["listener"],
                "server_endpoint_states": diagnostics["server_endpoint_states"],
                "remote_endpoint_states": diagnostics["remote_endpoint_states"],
                "load_average": [round(value, 2) for value in os.getloadavg()],
                "handshake_trace": trace,
            }
            if detail["server_running"]:
                detail["server_rss_kib"] = rss_kib(server.pid)
                detail["server_threads"] = thread_count(server.pid)
            raise RunFailure(detail) from error
        sample[f"{name}_ms"] = elapsed_ms(start)
        sample[f"{name}_state"] = tcp_state(peer)
        port = peer.getsockname()[1]
        sample[f"{name}_reused_port"] = port in used_ports
        used_ports.add(port)


def measure(server, readers, label, identity, load_average_before, state):
    state["phase"] = "wait_port"
    address = ("127.0.0.1", int(receive_line(server)))
    state["port"] = address[1]
    with ExitStack() as clients:
        peers = []
        state["phase"] = "park"
        start = perf_counter()
        # Keep the listen backlog out of the measurement. Greeted peers
        # remain connected while subsequent batches enter their reads.
        for start_index in range(0, readers, 64):
            for i in range(start_index, min(start_index + 64, readers)):
                peer = clients.enter_context(socket.socket())
                peer.settimeout(TIMEOUT_SECONDS)
                peer.connect(address)
                peer.sendall(b"\xa5")
                peers.append((peer, i.to_bytes(2, "big")))
            for i, (peer, _) in enumerate(peers[start_index:], start_index):
                try:
                    greeting = peer.recv(1)
                except (OSError, TimeoutError) as error:
                    raise TimeoutError(f"reader {i} greeting failed after {elapsed_ms(start)} ms: {error}") from error
                if greeting != b"!":
                    raise ValueError(f"reader {i} missing greeting")
        sample = {
            "readers": readers,
            "build": label,
            "binary": identity,
            "park_ms": elapsed_ms(start),
            "parked_rss_kib": rss_kib(server.pid),
            "parked_threads": thread_count(server.pid),
            "load_average_before_run": load_average_before,
        }
        used_ports = {peer.getsockname()[1] for peer, _ in peers}
        state["phase"] = "probe"
        probe(server, address, "probe", used_ports, sample)

        state["phase"] = "drain"
        random.Random(0).shuffle(peers)
        start = perf_counter()
        for peer, token in peers:
            peer.sendall(token)
        for peer, token in peers:
            receive_echo(peer, token)
        state["phase"] = "join"
        if receive_line(server) != b"drained":
            raise ValueError("first scope did not finish")
        sample["drain_ms"] = elapsed_ms(start)
        sample["reader_state_at_join"] = tcp_state(peers[0][0])
        state["phase"] = "before_close"
        probe(server, address, "before_close", used_ports, sample)
        state["phase"] = "client_close"
        start = perf_counter()
    sample["client_close_ms"] = elapsed_ms(start)
    sample["drained_rss_kib"] = rss_kib(server.pid)
    state["phase"] = "after_close"
    probe(server, address, "after_close", used_ports, sample)
    state["phase"] = "wait_server"
    status = server.wait(timeout=TIMEOUT_SECONDS)
    if status:
        raise RuntimeError(f"server failed (status {status})")
    sample["verified_echoes"] = readers + 3
    sample["verified_eofs"] = readers + 3
    sample["fresh_connections"] = readers + 3
    sample["scope_joins"] = 1
    sample["server_exit_status"] = status
    sample["outcome"] = "ok"
    sample["load_average_after_run"] = [round(value, 2) for value in os.getloadavg()]
    return sample


def run(binary, readers, label):
    identity = binary_identity(binary)
    load_average_before = [round(value, 2) for value in os.getloadavg()]
    env = {**os.environ, "SLIME_GRANT_NET": "loopback"}
    state = {"phase": "start", "port": None}
    with subprocess.Popen(
        [binary.resolve(), str(readers)], env=env, stdout=subprocess.PIPE
    ) as server:
        try:
            return measure(server, readers, label, identity, load_average_before, state)
        except RunFailure:
            raise
        except Exception as error:
            diagnostics = server_diagnostics(server.pid, state["port"]) if state["port"] else {
                "listener": None, "server_endpoint_states": {},
                "remote_endpoint_states": {}, "server_tcp_sockets": 0,
            }
            detail = {
                "readers": readers, "build": label, "binary": identity,
                "outcome": "failed", "probe": "measure", "phase": state["phase"],
                "error": f"{type(error).__name__}: {error}",
                "server_running": server.poll() is None,
                "listen_queue": diagnostics["listener"],
                "server_endpoint_states": diagnostics["server_endpoint_states"],
                "remote_endpoint_states": diagnostics["remote_endpoint_states"],
                "load_average": [round(value, 2) for value in os.getloadavg()],
            }
            if detail["server_running"]:
                detail["server_rss_kib"] = rss_kib(server.pid)
                detail["server_threads"] = thread_count(server.pid)
            raise RunFailure(detail) from error
        finally:
            if server.poll() is None:
                server.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("server", type=Path)
    parser.add_argument("--readers", type=int, default=256)
    parser.add_argument("--baseline", type=Path, help="run four alternating pairs against this server")
    parser.add_argument("--pause", type=int, default=0, help="seconds between paired runs")
    parser.add_argument("--label", default="server", help="label for a single-run result")
    args = parser.parse_args()
    if not 1 <= args.readers <= 4095:
        parser.error("--readers must be between 1 and 4095")
    if args.pause < 0 or (args.pause and not args.baseline):
        parser.error("--pause requires --baseline and a nonnegative interval")
    if not args.baseline:
        try:
            sample = run(args.server, args.readers, args.label)
        except RunFailure as failure:
            print(json.dumps(failure.detail), flush=True)
            raise SystemExit(1)
        print(json.dumps(sample), flush=True)
        return

    builds = [("baseline", args.baseline), ("candidate", args.server)]
    trial = 0
    for pair in range(1, 5):
        if pair > 1:
            sleep(args.pause)
        for label, binary in builds:
            trial += 1
            outer = {"pair": pair, "trial": trial, "pause_s": args.pause}
            try:
                sample = run(binary, args.readers, label)
            except RunFailure as failure:
                print(json.dumps({**outer, **failure.detail}), flush=True)
                raise SystemExit(1)
            print(json.dumps({**outer, **sample}), flush=True)
        builds.reverse()


if __name__ == "__main__":
    main()
