# Relay · Twin Tides

A two-player sea court. Steer your boat with ↑ and ↓, W and S, or drag on the water. Meet the ball near the bow or stern to angle a shot. Steering through a collision adds spin. The rally speeds up every two returns. First to five wins. Both players choose **Rematch** to start again.

## Play locally

From the repository root, use a current Slime release binary, the WebAssembly linker and Node 24.2+.

```fish
target/release/slime test apps/relay/relay.slime
target/release/slime build apps/relay/relay.slime --lib --target web --release --out apps/relay/out
node apps/relay/server.mjs
```

Open [the local court](http://127.0.0.1:8787/) and choose **Open second player**. Arrange the tabs in separate windows. Each client controls its own boat. The server listens only on loopback and hosts one match. No package installation, remote assets, account or audio is required.

## What runs where

[Slime](relay.slime) owns all ten simulation fields, movement limits, serve direction, wall reflections, hit response, acceleration and scoring. The [Node host](server.mjs) runs the release Wasm at 60 fixed steps per second with at most five catch-up steps per timer callback. It handles seats, input order, pause, timeout and rematch consent. Clients send numbered steering targets by HTTP POST. The host rejects stale connection generations and ignores out-of-order sequence numbers. It sends full snapshots over server-sent events every third tick. [Each browser](client.mjs) runs the same Wasm for up to three steps between snapshots and replaces that prediction on every update. Canvas draws the boats and islands procedurally.

A broken stream pauses the match. The tab's session key can reclaim its seat for 15 seconds. Expiry resets the match. This demo has no persistent sessions, authentication, internet matchmaking or server failover.

## Verify

```fish
node apps/relay/verify.mjs
```

The verifier launches local Chrome with a temporary profile. Set `CHROME` for a different executable location. It drives two pages through real loopback connections, delays steering by 180 ms, checks both boats move, breaks the second stream and checks the simulation stays frozen. After automatic reconnect it compares the full client snapshots at a shared tick against the live server's ten integers. It checks a complete game, two rematch votes and the score reset. Lobby, play and phone screenshots are saved to the printed temporary directory.

On local macOS Chrome with Node 26.15.1, the first steering command reached the simulation after about 237 ms including browser dispatch and polling. Both pages and the server matched at tick 333. The rematch passed. This exercises a dropped connection and artificial delay on the same machine. It does not measure wide-area latency.

| Payload | Raw bytes | Gzip bytes |
| --- | ---: | ---: |
| Complete client | 12,885 | 5,476 |
| Server program | 7,011 | 3,012 |

The host prints both totals and enforces a 200,000-byte client limit. Gzip uses level 9 on each file separately. Client transfer includes HTML with CSS, browser JavaScript, the shared Wasm adapter and the 1,287-byte Wasm module. The server program includes its Node source, the shared adapter and Wasm. Serving also requires the client assets. Counts exclude browser and Node installations, transport framing, live match traffic, build tools, unused generated bindings and test code.
