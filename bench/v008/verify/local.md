# Reviewing local 0.0.8 evidence

Use a clean checkout, the exact compiler and the qualification job settings
used to produce the evidence. Keep all logs, including failures. The
reviewer reruns the independent verifiers. It accepts any subset for
investigation and cannot certify a release.

```sh
python3 -B bench/v008/verify/local.py \
  --qualification "$receipt_dir" --recording "$matrix_dir" \
  --growth "$growth_dir" --editor "$session_dir" --resources "$dispatch_dir"
```

* Supply the directory printed by `bash bench/v008/qualify.sh full`.
  A valid smoke receipt still leaves full qualification incomplete.
* Supply the [eight-cell matrix](../cases/record_perf.md) directory.
  A verified budget miss remains a failure.
* Supply the [growth and saturation](../../../docs/v0.0.8-recording.md)
  directory with its raw metrics, policies, captures, receipts and databases.
  The reviewer rechecks the five blocks of 2,000 orders per arm against the
  exact default and recorded W5 binaries verified by the matrix. Previous
  four-directory invocations still run and mark growth as missing. A growth
  directory by itself is incomplete without verified W5 binaries.
* Before the [uninterrupted editor runs](../editor/README.md), create a
  fresh session directory and write `git rev-parse HEAD` to its `revision`
  file. Append `git status --porcelain` to that file. Keep the F100 logs as
  `watch.jsonl` and `saves.jsonl`. The compiler digest and both driver
  digests must match the reviewed builds. The editor logs identify OS and
  architecture, but cannot prove machine identity or a quiet host.
* Supply the [Dispatch resource directory](../resources/README.md) with
  the original artifacts, telemetry and report. A top-level pass flag
  cannot override a failed recomputation.

Exit 2 means invalid evidence or a verifier error. Exit 1 means at least
one verified miss. Exit 4 means required local evidence is missing or
incomplete with no demonstrated failure. Exit 0 covers only the five
local checks. The JSON preserves every result even when one exit status
takes precedence. Keep review output outside the input folders.

Physical hosts, device checks, independent review, upgrades, installation,
endurance and the other [release requirements](../../../docs/v0.0.8-roadmap.md)
remain separate. No status in this command authorizes publication.
