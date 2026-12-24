# W9 independent Lens selection gate

W9 scores delivered bytes separately for the offline web app and Linux X11
desktop. The [delivery ledger](../../../tools/w9_lens_ledger.mjs) owns the size
accounting. This kit registers an independent hidden corpus and checks that
both actual applications select the same physical rows, display the same
histogram and diagnostic locations, and export exactly the expected bytes.
The public control tests only this registration and comparison protocol. It
does not stand in for a hidden UI run.

## Public method control

Run from the repository root:

```sh
node bench/v03/w9/pin.mjs verify
node bench/v03/w9/test_public.mjs
```

The pin covers the W9 contract and the public registration/control code. The
public test constructs five labelled cases: valid, malformed JSON, non-ASCII,
empty, and a record longer than 64 KiB. It checks all-record, severity,
component, and spike selections, then proves that changing a row ID or one
export byte fails comparison. Its runner is intentionally a **mock of the
protocol**, not a Lens application. Existing Lens web and X11 tests cover the
implementation during development; the hidden review must use the built GUIs.

## Reviewer-held corpus

An independent reviewer creates a directory outside the checkout containing
`w9-hidden.json` and every input, expected export, oracle, and runner named in
its `files` inventory. Every file has a SHA-256 digest. The manifest is
registered before either platform is measured, and a 32-byte independent
nonce prevents accidental reuse. Do not place hidden files or expected
answers in the product repository or participant environment.

The manifest shape is:

```json
{
  "schema": "w9-hidden-1",
  "nonce": "64 lowercase hex characters",
  "public_pin_sha256": "SHA-256 printed by pin.mjs verify",
  "files": [{"path": "inputs/valid.jsonl", "sha256": "64 lowercase hex characters"}],
  "cases": [{
    "id": "valid",
    "categories": ["valid"],
    "input": "inputs/valid.jsonl",
    "selections": [{"id": "all", "level_mask": 15, "component": "", "spike": null}]
  }],
  "oracle": "oracle.mjs",
  "expected": "expected.json",
  "runners": {
    "offline_web": {"entrypoint": "runners/web.mjs", "command": ["node", "runners/web.mjs"]},
    "linux_x86_64_x11": {"entrypoint": "runners/x11.mjs", "command": ["node", "runners/x11.mjs"]}
  }
}
```

The example shows one case; registration requires all five record categories,
plus severity, component, and spike selections. At least one `valid` case
contains parseable JSON lines, `malformed` contains invalid JSON, `non_ascii`
contains UTF-8 beyond ASCII, `empty` is zero bytes, and `very_long` contains
a physical line exceeding 64 KiB. Include boundaries, chunk seams, CRLF,
multiple invalid records, Unicode components/messages, and a selection with
no matches. Keep invalid records per case within the UI's visible diagnostic
limit, or explicitly register only the visible first 100. The reviewer must
check these semantic conditions; structural registration alone cannot prove
that the private oracle is independent or the corpus is representative.

`expected.json` has schema `w9-expected-1` and `cases` in manifest order.
Each case has `id` and `selections` in manifest order. Each selection has:

| Field | Meaning |
| --- | --- |
| `id` | Registered selection ID |
| `row_ids` | One-based physical line numbers in displayed order |
| `bins` | Counts of all rows matching severity and component, before spike restriction |
| `issues` | Visible `{line, byte, reason}` diagnostics; file offsets are zero-based |
| `export` | Registered relative path to the exact expected JSONL bytes |

The reviewer computes expected results with an independent oracle from the
**same** inputs and selections for both platforms. The oracle source and its
inputs and answer files are registered. Confirm the oracle emits the expected
answer before running either GUI. A shared app library or copied app result
is not independent evidence.

## Run both actual GUIs

Before disclosing results, register once and preserve the commitment:

```sh
node bench/v03/w9/registration.mjs register /private/w9 > /private/w9-commitment.json
node bench/v03/w9/registration.mjs verify /private/w9 /private/w9-commitment.json
```

The commitment contains only hashes, category names and counts; it prints no
private input or answer. The private runner for each platform must be a
standalone Node module with its exact command registered. `run` invokes it as
`node ENTRYPOINT APP_PATH OUTPUT_DIR` from the private directory, setting
`W9_PLATFORM`, `W9_PRIVATE_ROOT`, `W9_APP_PATH` and `W9_OUTPUT_ROOT`. It
receives an empty output directory outside the checkout and private corpus.
The web runner opens the built HTML as a local file with network disabled;
the X11 runner launches the built desktop under X11. Both operate the actual
GUI controls and read displayed row IDs, chart counts, visible diagnostics,
and saved export files. The CLI and parser library cannot substitute for a
GUI run. The reviewer checks that each runner genuinely reads the UI rather
than calculating its own answers.

Each runner writes `w9-observations.json` in its output directory with schema
`w9-observations-1`, its `platform`, and ordered `cases`/`selections` matching
`expected.json`. Each selection has `id`, `row_ids`, `bins`, `issues`, and an
`export` path relative to the output directory. The verifier reads every
actual export file and compares its bytes to the registered expected file.
It also compares every row ID, bin and visible diagnostic. Runners must keep
screenshots, UI logs, and failure evidence in the output directory.

```sh
node bench/v03/w9/registration.mjs run /private/w9 /private/w9-commitment.json \
  offline_web /absolute/path/to/lens.html /new/web-output
node bench/v03/w9/registration.mjs run /private/w9 /private/w9-commitment.json \
  linux_x86_64_x11 /absolute/path/to/lens-x11 /new/x11-output
```

`run` records app and observation digests in each output receipt and
rechecks the private registration after comparison. Both platform receipts,
the independent oracle result, and the delivery ledger belong to the same
release candidate revision. Neither a public mock pass nor one platform's
pass closes W9.
