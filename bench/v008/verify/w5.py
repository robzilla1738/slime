"""Audit native W5 short-load evidence independently of the JS workload."""


from decimal import Decimal, ROUND_HALF_UP
import math


def require(condition, name):
    if not condition:
        raise ValueError(f"W5 evidence mismatch for {name}")


def count(value):
    return type(value) is int and value >= 0


def receipts(row, checked, committed, issued):
    require(all(map(count, row.values())) and all(map(count, (checked, committed, issued))) and 0 < checked <= committed <= issued
            and row == dict(checked=checked, committed=committed,
                            unacknowledged=committed - checked), "reopened receipts")


def protocol(log):
    names = [line.split(":", 1)[0] for line in log.splitlines() if line.startswith("PASS ")]
    require(names == ["PASS model", "PASS protocol_and_limits", "PASS overload_429_503",
                      "PASS lost_reply_and_kill"], "protocol and crash controls")


def tap(log, cases, label):
    lines = log.splitlines()
    size = len(cases)
    counts = [f"# tests {size}", f"# pass {size}", "# fail 0", "# cancelled 0", "# skipped 0", "# todo 0"]
    require([line for line in lines if line.startswith(("ok ", "not ok "))]
            == [f"ok {i} - {name}" for i, name in enumerate(cases, 1)]
            and [line for line in lines if line.startswith("1..")] == [f"1..{size}"]
            and [line for line in lines if line.startswith(("# tests ", "# pass ", "# fail ",
                                                              "# cancelled ", "# skipped ", "# todo "))] == counts,
            label)


def connections(log):
    tap(log, ["W5 releases the entire batch after a storage failure and honors the keep-alive limit",
              "W5 accepts from idle and with live sockets, then serves all 128 owners"],
        "storage failure and socket reuse")


def writes(log):
    cases = [f"W5 rolls back ignored {target} and retries exactly once"
             for target in ("INSERT ON orders WHEN NEW.id = '3'", "UPDATE ON ledger", "INSERT ON requests")]
    cases.append("W5 refuses to start without a ledger row and can recover")
    tap(log, cases, "ignored writes and ledger bootstrap")


def verify_signal(drain):
    signal = drain["signal"]
    before = signal["submitted"]
    connected = signal["connected"]
    elapsed = signal["elapsedMs"]

    def milliseconds(value):
        return type(value) in (int, float) and math.isfinite(value) and value >= 0

    require(signal["delayMs"] == 40 and milliseconds(elapsed), "signal timer")
    require(count(signal["pending"]) and count(signal["acknowledged"])
            and count(before) and count(connected) and before <= drain["submitted"]
            and connected <= before and signal["pending"] == drain["pendingAtSignal"]
            and signal["acknowledged"] == drain["ackedBeforeSignal"]
            and drain["ackedBeforeSignal"] <= connected
            and before - drain["pendingAtSignal"] <= connected, "signal progress")
    rows = signal["initial"]
    require(len(rows) == 16 and before >= 16, "first wave")
    lanes = signal["submissions"]
    require(len(lanes) == 16 and all(count(n) and n for n in lanes)
            and sum(lanes) == before and sum(max(20, n) for n in lanes) == drain["submitted"],
            "per-client submissions")
    early_ok = early_rejected = connected_pending = late_connections = 0
    previous_start = 0
    for i, row in enumerate(rows, 1):
        start, finish = row["startedMs"], row["completedMs"]
        require(row["id"] == str(i) and milliseconds(start) and milliseconds(finish)
                and previous_start <= start <= elapsed and start <= finish, "client timeline")
        previous_start = start
        if "connectedMs" in row:
            at = row["connectedMs"]
            require(milliseconds(at) and start <= at <= finish, "connection timeline")
            late_connections += at > elapsed
            connected_pending += at < elapsed and lanes[i-1] == 1
        else:
            late_connections += 1
        require(finish == elapsed or (finish < elapsed) == (lanes[i-1] > 1),
                "first wave resubmission")
        if "status" in row:
            require("error" not in row and row["status"] in (200, 429, 503)
                    and "connectedMs" in row, "client status")
            if lanes[i-1] > 1:
                early_ok += row["status"] == 200
                early_rejected += row["status"] != 200
        else:
            require(lanes[i-1] == 1 and finish >= elapsed and row.get("error") in ("ECONNRESET", "ECONNREFUSED", "EPIPE"),
                    "client disconnect")

    # Equal timestamps may straddle a timer tick. Only use strict temporal
    # order to contradict the synchronous snapshot taken before SIGTERM.
    completed = before - signal["pending"]
    require(early_ok <= signal["acknowledged"]
            and early_rejected <= completed - signal["acknowledged"]
            and completed + connected_pending <= connected <= before - late_connections,
            "first wave at signal")


def audit(report, binary_hash):
    binary = report["binary"]
    require(binary["sha256"] == binary_hash and binary["forbiddenLeaked"] == [], "executable")
    require(report["split"]["detected"] is True and report["caps"]["capacity_1_429"] is True
            and report["caps"]["max_connections_128_enforced_and_recovered"] is True, "controls")
    drain = report["shutdown"]
    submitted, pending = drain["submitted"], drain["pendingAtSignal"]
    before_signal = drain["ackedBeforeSignal"]
    require(count(submitted) and submitted >= 320 and count(pending) and pending == 16
            and count(before_signal) and 0 < before_signal <= drain["acked"]
            and before_signal + pending <= submitted
            and count(drain["clean_sigterm_exit"]) and drain["clean_sigterm_exit"] == 0, "shutdown")
    verify_signal(drain)
    receipts(drain["receipts"], drain["acked"], drain["committed"], drain["submitted"])

    run = report["soak"]
    require(run["duration_s"] == 30 and run["warmup_s"] == 5 and run["prewarm_rows"] == 50000
            and count(run["unexpected"]) and run["unexpected"] == 0, "load protocol")
    burst = run["bursts"]
    cycles = burst["cycles"]
    require(all(count(burst[k]) for k in ("cycles", "waves", "partialWrites", "connected",
                                          "attempted", "maxConnectMs"))
            and cycles >= 10 and burst["waves"] == cycles // 10
            and burst["partialWrites"] == 8 * (cycles // 5)
            and burst["connected"] == burst["attempted"] == 80 * burst["waves"], "traffic")
    prewarm = run["prewarm_attempts"]
    require(count(prewarm) and prewarm >= 50000 and prewarm % 16 == 0, "prewarm")
    waves = run["burst_waves"]
    require(len(waves) == burst["waves"] and all(
        count(wave["firstId"]) and count(wave["fresh"])
        and wave["firstId"] == prewarm + (index + 1) * 160 + index * 80 + 1
        and wave["fresh"] == 80 and count(wave["lastConnectMs"])
        for index, wave in enumerate(waves))
        and max(wave["lastConnectMs"] for wave in waves) == burst["maxConnectMs"],
        "individual fresh connection waves")
    ready = run["prewarm_ok"]
    require(count(ready) and 50000 <= ready <= min(50015, prewarm)
            and run["overload_or_abort"] >= prewarm - ready, "prewarm outcomes")
    issued = prewarm + cycles * 16 + burst["attempted"]
    require(count(run["overload_or_abort"]) and run["ok"] >= 50000
            and run["ok"] + run["overload_or_abort"] == issued, "request count")
    receipts(run["receipts"], run["ok"], run["db_total"], issued)

    before, after = (run[f"rss_win{i}_median_bytes"] for i in (1, 2))
    require(count(before) and count(after) and before > 0 and 0 < 10 * after < 11 * before,
            "memory growth")
    # The producer samples ps RSS in KiB, then reports bytes. Reproduce
    # Number(growthPct.toFixed(3)) including halfway cases on binary64.
    pct = Decimal.from_float((after - before) / before * 100)
    rounded = float(pct.quantize(Decimal("0.001"), rounding=ROUND_HALF_UP))
    require(type(run.get("rss_growth_pct")) in (int, float) and run["rss_growth_pct"] == rounded
            and all(count(run.get(k)) and run[k] > 0 and run[k] % 1024 == 0
                    for k in ("rss_after_prewarm_bytes", "rss_final_bytes")),
            "RSS summary")
    for i, median in enumerate((before, after), 1):
        samples = sorted(run[f"rss_win{i}_kib"])
        require(samples and samples[0] > 0 and all(map(count, samples))
                and 1024 * samples[len(samples)//2] == median,
                "memory samples")
    fds = run["fd_samples"]
    require(len(fds) == 1 + sum(len(run[k]) for k in ("rss_warm_kib", "rss_win1_kib", "rss_win2_kib"))
            and all(count(s["ms"]) and count(s["fds"]) and s["fds"] > 0 and count(s["ok"]) for s in fds)
            and all(a["ms"] <= b["ms"] and a["ok"] <= b["ok"] for a, b in zip(fds, fds[1:])),
            "sample sequence")
    warm = sum(s["ms"] < 5000 for s in fds[:-1])
    first = sum(5000 <= s["ms"] < 20000 for s in fds[:-1])
    require(0 < warm == len(run["rss_warm_kib"])
            and all(count(kib) and kib > 0 for kib in run["rss_warm_kib"]) and first == len(run["rss_win1_kib"])
            and ready <= fds[0]["ok"] and fds[warm]["ok"] < fds[-1]["ok"] == run["ok"],
            "measured progress")
    # Bursts run serially. Allow half a millisecond per rounded connect
    # duration and another half for the final rounded observation time.
    require(sum(w["lastConnectMs"] for w in waves) <= fds[-1]["ms"] + (len(waves) + 1) / 2,
            "burst durations exceed elapsed load time")
    start = fds[warm]["fds"]
    require(count(run.get("fd_max")) and run["fd_max"] == max(s["fds"] for s in fds)
            and count(run["fd_post_warmup"]) and count(run["fd_final"])
            and type(run["fd_leak_delta"]) is int
            and start == run["fd_post_warmup"] and start > 0 and fds[-1]["ms"] >= 35000
            and 0 < fds[-1]["fds"] == run["fd_final"] <= start
            and run["fd_leak_delta"] == run["fd_final"] - start, "descriptors")
