# Private replay and installed-kit verification

## Failure reproduced on c0081b4d

The independent kit run completed the broken and snapshot controls with
30 and 32 handles respectively. The fixed control then failed with
`No measured handle count`. I ran the unmodified fixed regression against
a fresh Dispatch template and a release candidate built with
`--record-runtime`. I held an open read descriptor to the candidate's
private recording until it was flushed, preserving the original sequence
without changing the server or client.

The second attempt returned exit code 4 with
`E_INCONCLUSIVE_MISSING_INPUT`, `missing_input:handle_lifecycle` and null
open and close counts. The trace SHA-256 was
`20f4676f79304cac397ee66bf575a918ab77092fa0246e813603cf575f789c2f`.
It showed 31 opens and these events in order.

| Request | Observation |
| --- | --- |
| reserve, rival, retry, cancel, repeat | Recorded incident requests |
| req_1 | An unrelated local client sent GET / and received HTTP 404 |
| probe_invalid | Validation request |

The extra request made the lifecycle evidence inconsistent with the
expected request sequence. The verifier correctly refused to certify it.

## Correction and controls

The deterministic control in `72bfeb09` performed the same unrelated
request. Ordinary traffic, an ordinary recording and a different listener
all returned the expected 404 body. The private listener wrongly answered
the unrelated client as well.

In `7ac1f6dd`, a native proof that requires recording binds its loopback
client before connecting. It publishes that client's port in a two-byte
file next to the private recording. Only one request is in flight. The
candidate checks the selected loopback listener and peer before allocating
a Slime handle. This isolates incidental traffic on a development host.
It provides no authentication against a hostile local process.

The filter is compiled only in recorded builds and requires both an active
recording and the private listener selection. The existing HTTP bytes,
database grants, shutdown protocol, retry bounds, lifecycle validation and
30-handle budget are unchanged. Invalid measurements include the original
diagnostic and the candidate name. The CLI uses the existing locked rustix
version. No new package was installed.

The four server controls passed after the change. During development,
45 consecutive unmodified fixed proofs each captured all six requests,
30 opens and one database connection. No failed run was retried. A check
using the development CLI directly also demonstrated that the installed
Cargo guard rejects its attempt to compile the HTTP support library.
The extracted kits provide the prebuilt library.

To reproduce from a clean checkout, run the full offline check. It includes
the new controls in both extracted kits. Use an extracted CLI for the
separate Unicode path and symlink test.

```sh
CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 bash tools/dist/check-kits.sh
bash docs/v0.1.0/evidence/orders/R15/relocated.sh "$SLIME"
```

## macOS ARM64

I ran the offline check on a clean detached checkout of
`7ac1f6dde665e33fb9c9a68c370dc2286be5bd51`. The check took 1,337.07 s
and produced log SHA-256
`b917fa07e521d34a5e3ada2f8b798d69a9d37f58bea91b56657995a6eae12e1b`.
All 12 packaging tests passed. Every archived lock and specialization
check passed on all three runs. The SDK retained 91 third-party notices.

| Archive | Compressed bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 8,656,410 | `4f80d522374e88a272e1a2df002f657655951bbc08cae529b27e7eb5018de417` |
| SDK symbols | 16,153,467 | `3b29693c0256f8b98b422604de4655175385ea11f2d7ffb1c65adf5a0874ab77` |
| Development | 12,302,467 | `ddd973114ced81129550ecc5c7addc487a676ecda4f0cc93c79296baca1af48e` |
| Development symbols | 34,048,508 | `5a90a108a6bc1221a33076c16a52dbd94e2d6c3627cdb27ccf8e3e26fed3b937` |

Both extracted kits passed all examples, all four peer controls, checksums,
upgrade, downgrade and rollback. The SDK passed the Dispatch proof during
packaging, again during extracted examples and once more independently
with `bash tools/dist/verify-dispatch.sh "$SLIME"`. All three runs, plus the
development kit run, measured 30, 32 and 30 opens. They rejected the
broken version on the durable version mismatch and the snapshot on
the handle budget. Each accepted the fixed version.

With the extracted SDK, `relocated.sh` checked all 20 locks without
changing any bytes in 3.54 s. The Dispatch template built through the
aliased Unicode path. `SLIME="$SLIME" node packages/stream_parser/check.mjs`
passed debug, release and the unused dependency control in 1.60 s.

The extracted SDK also passed
`python3 -B bench/v008/cases/interrupted.py --slime "$SLIME"` in
13.20 s. Missing replies for either `rival` or `probe_invalid` preserved
the broken candidate's earlier `E_DURABLE_MISMATCH`. The equivalent
healthy candidates correctly remained inconclusive. The peer filter
therefore did not hide interrupted requests or create false successes.

## Linux x86-64

The [hosted offline run](https://github.com/robzilla1738/slime/actions/runs/52529941955/job/162520499643)
passed in 13 min 35 s. It used head
`7ac1f6dde665e33fb9c9a68c370dc2286be5bd51` merged as
`6c59b04d08181422dc1e157a6a3e7b9bba8ea087`. All three lock and
specialization runs passed. Both extracted kits passed all four peer
controls, examples, Dispatch and rollback. All three Dispatch runs
measured 30, 32 and 30 handles. The SDK retained 97 notices.

| Archive | Compressed bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 9,914,730 | `9f925e6ab60c196b6e476850f27d8c5d7180121f83cbb05a99a0efddb9a82ab2` |
| SDK symbols | 14,753,205 | `cbf005a510271731d0d7c4e85d383691e87c890d8d0e63ca0cb0b753b4c77055` |
| Development | 14,761,004 | `19cff7942c344cbd97b2ae8b3bdf2a4ee835b34eed14db24b95d7ae9b5eb3f1e` |
| Development symbols | 31,727,707 | `a5ff6549c39dbe6be26b5882205add6f7734e29e363b072d7a71f3e13adee5c5` |

The SDK has 85,270 bytes of headroom. Later integration changes need a
fresh size check. In a separate local rehearsal with the R06 standard
library, only the stream parser lock went stale. The combined compiler
regenerated it at `3946bc4e`, then passed the locked offline check and
the consumer controls. That hash belongs to the combined tree and cannot
be used on the earlier R15 branch. No release or publication occurred.
