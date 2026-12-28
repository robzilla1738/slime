# Replay a missed reservation error

From the installation directory, run the following command. It needs Python 3.11 or later, the native Slime toolchain and the SQLite command-line tool.

```sh
python3 share/slime/apps/dispatch/replay/reproduce.py
```

In a source checkout, run `python3 apps/dispatch/replay/reproduce.py --slime target/release/slime`. All three builds run from temporary copies. The test starts each server on loopback with a fresh SQLite file. No production database, cloud service or package download is involved.

The first build increments point 7's version twice on reservation. The client gets a correct 201 receipt. Cancellation restores capacity without incrementing the version, hiding the first mistake from a final-state check. Expect a failure on `reserve` at `points.7.version` with 2 instead of 1, followed by a correct but expensive build, then the unmodified server. The expensive build materializes a full map before choosing a winner. It opens 32 handles against a limit of 30 across the complete fixture. This measures recorded handle opens, not allocated bytes. The final build must pass the assertions with balanced handles and stay within that limit.

## Open the comparison offline

Run from a checkout or generated example. Choose a new report filename each time. Reports include local paths. The HTML includes the synthetic incident, selected evidence and a link to save the case. It shows previously measured results and never executes a candidate in the browser.

```fish
python3 -B apps/dispatch/replay/reproduce.py --slime (command -v slime) --report target/dispatch/proof.json
env SLIME_BIN=(command -v slime) bash apps/dispatch/compute/build.sh
node apps/dispatch/bundle.mjs target/dispatch/proof.json
```

Open `target/dispatch/index.html` with the network disabled. Select **Receipt only** and compare the response body with the stored version. Use **Next** through the rival request and retry. At cancellation the versions agree again, even though the earlier write was wrong. **Back** returns to the mismatch. The request selector jumps directly to any of the five operations. Switching to **Copy map** or **Fix write** keeps the same step selected. The handle limit applies to the entire replay.

With `--report`, the script checks the binary digest against the CLI proof, then starts a separate run of that candidate on a fresh loopback database. It reads the five operations from the retained recording in order, compares each response to the reviewed contract and opens a read-only SQLite connection after every response to observe point 7. The browser displays those observations alongside the original proof verdict. Stepping through a recording does not rerun the service. Regenerate older reports that lack the per-request evidence.

## Inspect or rerun

`incident.slimecase` contains a real native recording of five synthetic local requests and the exact text of `dispatch.contract`. The requests reserve the last slot, conflict on that slot, retry the winning request, cancel and repeat cancellation. The retained contract also asks the candidate to reject an invalid cancellation. It checks receipts, intermediate database values, final row counts, transaction boundaries and recorded handle closure.

To try another trusted executable built with `--record-runtime`, pass it explicitly.

```sh
bin/slime test share/slime/apps/dispatch/replay/incident.slimecase --offline --candidate /path/to/dispatch --json
```

The capture has only synthetic IDs and coordinates, local loopback traffic, SQLite rows and runtime metadata. It has no embedded server executable. Its SHA-256 is `8a90b465547c2bc68a04a2672e2f60e2739f34b6ed2cf9e23bcd66a3e90d58ad`. A fresh capture made by `bench/v008/cases/dispatch.py` will have a different port and timestamps.

## Check correctness and cost in one command

The installed CLI runs the companion test without the Python comparison script or a browser. Supply a trusted, recorded build of Dispatch.

```sh
bin/slime test share/slime/apps/dispatch/replay/incident.slime --offline --candidate /path/to/dispatch --json
```

The first assertion checks the embedded contract. The second limits the complete replay to 30 recorded handle opens. A correct full-map copy passes the inner proof but fails the outer test at 32. The repaired implementation passes both. Keep `incident.slime` and `incident.slimecase` together when copying this regression. The tool checks the case digest before running the candidate on loopback.
