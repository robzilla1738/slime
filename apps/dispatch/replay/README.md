# Replay a missed reservation error

From the installation directory, run the following command. It needs Python 3, the native Slime toolchain and the SQLite command-line tool.

```sh
python3 share/slime/apps/dispatch/replay/reproduce.py
```

In a source checkout, run `python3 apps/dispatch/replay/reproduce.py --slime target/release/slime`. Both builds run from temporary copies. The test starts each server on loopback with a fresh SQLite file. No production database, cloud service or package download is involved.

The first build increments point 7's version twice on reservation. The client gets a correct 201 receipt. Cancellation restores capacity without incrementing the version, hiding the first mistake from a final-state check. Expect a failure on `reserve` at `points.7.version` with 2 instead of 1, followed by a pass for the unmodified server. The script succeeds only if it observes both outcomes and the repaired candidate records balanced handles.

## Inspect or rerun

`incident.slimecase` contains a real native recording of five synthetic local requests and the exact text of `dispatch.contract`. The requests reserve the last slot, conflict on that slot, retry the winning request, cancel and repeat cancellation. The retained contract also asks the candidate to reject an invalid cancellation. It checks receipts, intermediate database values, final row counts, transaction boundaries and recorded handle closure.

To try another trusted executable built with `--record-runtime`, pass it explicitly.

```sh
bin/slime test share/slime/apps/dispatch/replay/incident.slimecase --offline --candidate /path/to/dispatch --json
```

The capture has only synthetic IDs and coordinates, local loopback traffic, SQLite rows and runtime metadata. It has no embedded server executable. Its SHA-256 is `8a90b465547c2bc68a04a2672e2f60e2739f34b6ed2cf9e23bcd66a3e90d58ad`. A fresh capture made by `bench/v008/cases/dispatch.py` will have a different port and timestamps.
