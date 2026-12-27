# Dispatch reservation service

A loopback-only native Slime demo. Use synthetic data on a trusted machine. The example has no authentication or external delivery provider.

From the repository root with the Slime CLI built in `target/release`, run these commands in fish.

```fish
bash apps/dispatch/server/build.sh
set db (mktemp -d)/dispatch.sqlite
env SLIME_GRANT_DB="$db" SLIME_GRANT_NET=loopback target/dispatch/dispatch --db "$db"
```

The server prints its listening port. The default is 8791. Use `--port 0` for a free port. Browser requests must originate from `http://127.0.0.1:8790` unless you specify another `--origin-port`. Specify `--large` to add 100,000 deterministic synthetic points. This is persistent. Use a fresh database to return to the three-point example. Stop the service with Ctrl+C.

If startup fails, the server exits without printing a port. Exit codes distinguish invalid arguments (2), opening the database (10), schema initialization (11), binding the listener (12), database permission (13) and reading the bound address (14). A clean shutdown exits with 0.

## Try the three-point case

```fish
curl http://127.0.0.1:8791/points
curl -i --json '{"id":1,"point":7,"version":0,"x":10,"y":10,"radius":1}' http://127.0.0.1:8791/reserve
curl -i --json '{"id":1}' http://127.0.0.1:8791/cancel
```

- `GET /health` returns 200. `GET /points` returns the snapshot ordered by ID.
- `POST /reserve` takes a positive 32-bit integer request ID, selected point, observed version, coordinates in 0…32,767 and radius in 0…65,535. Point 3 is full. The shared `dispatch_score` package selects 7 ahead of 11 on an exact tie. A successful reservation returns 201. A stale version, wrong choice or reused key with a different payload returns 409. Invalid requests return 400.
- `POST /cancel` restores capacity once. Repeating a cancellation returns 200. An unknown ID returns 404. The original reservation remains a historical receipt. Repeating the original purchase returns the same 201 bytes without rebooking.
- The server serializes accepted requests per process. Separate processes can share the same SQLite database. A transaction contains the capacity change, exact response and outbox record. The outbox is a durable local event log. Process recovery does not establish physical power-loss durability.

## Independent checks

```fish
python3 -B apps/dispatch/server/verify.py
```

Set `SLIME_BIN` during both build and verification to select another compiler. The verifier starts isolated servers, races two processes, retries and cancels the winner, and inspects the reopened database with Python SQLite. It builds an instrumented copy in a private directory to stop at five transaction boundaries. Every restart uses the original binary. It also compares the large dataset with an independent integer ranking implementation. No application host or test barrier runs in the shipped service.

## Streaming and memory

`GET /points` sends the ordered JSON object as HTTP/1.1 chunks. A deferred SQLite read transaction keeps one snapshot while other WAL writers commit. Each page advances by point ID and has at most 512 rows. The server releases the row handle and writes that page before fetching another. The response inherits the request deadline. A failure before headers yields 503. After headers, a failure closes the stream without a final chunk. Discard that partial response and retry the GET.

Reservation searches use the same bounded page size inside the existing write transaction. The best rank carries across page boundaries, including ties. The full snapshot implementation in `full_snapshot.slime` is injected only into the deliberately expensive replay candidate. The [resource ledger](../../../bench/v008/resources/README.md) measures the stripped release server with 100,003 points.
