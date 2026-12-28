# Measurement summaries

These files are snapshots from the named commits on a shared Linux x86-64 host. A review with a missing field checked a subset. Read `checks` in the JSON and keep failed results. This directory excludes raw request data, SQLite files, recordings, private filesystem paths, generated executables and build caches. The receipt lists digests, and independent reproduction requires the original files or a fresh campaign.

| Revision | Evidence |
| --- | --- |
| [f88c76d](f88c76d/) | Most recent editor trace summary and independent editor-only check |
| [d6fae6c](d6fae6c/) | New write handling, recording matrix, growth, editor, resources and review |
| [dd99826](dd99826/) | All five local checks, control verdicts, full receipt and independent confirmation |
| [3f28d51](3f28d51/) | Earlier recording matrix with controls, growth, editor, resources and reviews |
| [f982523](f982523/) | Earlier full compiler and service receipt and independent confirmation |

From this directory, run `sha256sum -c SHA256SUMS` to check these 26 files. Digest checks confirm file integrity. They do not recompute the benchmarks or authorize release.
