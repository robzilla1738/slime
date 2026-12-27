"""Audit native W5 short-load evidence independently of the JS workload."""


def require(condition, name):
    if not condition:
        raise ValueError(f"W5 evidence mismatch for {name}")


def count(value):
    return type(value) is int and value >= 0


def receipts(row, checked, committed, issued):
    require(all(map(count, (checked, committed, issued))) and 0 < checked <= committed <= issued
            and row == dict(checked=checked, committed=committed,
                            unacknowledged=committed - checked), "reopened receipts")


def audit(report, binary_hash):
    binary = report["binary"]
    require(binary["sha256"] == binary_hash and binary["forbiddenLeaked"] == [], "executable")
    require(report["split"]["detected"] is True and report["caps"]["capacity_1_429"] is True
            and report["caps"]["max_connections_128_enforced_and_recovered"] is True, "controls")
    drain = report["shutdown"]
    require(drain["submitted"] == 320 and drain["pendingAtSignal"] > 0
            and 0 < drain["ackedBeforeSignal"] <= drain["acked"]
            and drain["clean_sigterm_exit"] == 0, "shutdown")
    receipts(drain["receipts"], drain["acked"], drain["committed"], drain["submitted"])

    run = report["soak"]
    require(run["duration_s"] == 30 and run["warmup_s"] == 5 and run["prewarm_rows"] == 50000
            and run["unexpected"] == 0, "load protocol")
    burst = run["bursts"]
    cycles = burst["cycles"]
    require(count(cycles) and cycles >= 10 and burst["waves"] == cycles // 10
            and burst["partialWrites"] == 8 * (cycles // 5)
            and burst["connected"] == burst["attempted"] == 80 * burst["waves"], "traffic")
    prewarm = run["prewarm_attempts"]
    require(count(prewarm) and prewarm >= 50000 and prewarm % 16 == 0, "prewarm")
    issued = prewarm + cycles * 16 + burst["attempted"]
    require(count(run["overload_or_abort"]) and run["ok"] >= 50000
            and run["ok"] + run["overload_or_abort"] == issued, "request count")
    receipts(run["receipts"], run["ok"], run["db_total"], issued)

    before, after = (run[f"rss_win{i}_median_bytes"] for i in (1, 2))
    require(before > 0 and 0 < 10 * after < 11 * before, "memory growth")
    for i, median in enumerate((before, after), 1):
        samples = sorted(run[f"rss_win{i}_kib"])
        require(samples and samples[0] > 0 and abs(1024 * samples[len(samples)//2] - median) <= 512,
                "memory samples")
    fds = run["fd_samples"]
    start = next((s["fds"] for s in fds if s["ms"] >= 5000), None)
    require(start == run["fd_post_warmup"] and start > 0 and fds[-1]["ms"] >= 35000
            and 0 < fds[-1]["fds"] == run["fd_final"] <= start
            and run["fd_leak_delta"] == run["fd_final"] - start, "descriptors")
