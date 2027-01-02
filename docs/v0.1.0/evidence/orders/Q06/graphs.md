# Graph algorithms

At 4ff8246f, ten consumers could not find their libraries. The prior delta-frame consumer passed. Commit 00f5b69f adds ten grant-free packages for routing, connectivity, scheduling and decomposition, totaling 877 lines with manifests and documentation. The algorithms operate on caller-owned dense matrices and scratch buffers without heap allocation.

Darwin 27.3 arm64, Python 3.15.3, Rust 1.100.1 and Slime seed 34fcce2f. Use the seed executable for SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_graph_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../jan-graphs.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --write
python3 -B tools/q05/build_offline_help.py --write
```

All examples and 70 seeded graph comparisons passed in 0.315 seconds. Sizes range from one to nineteen vertices. The original Python scheduler confused a vertex rank with its position in the order. The independent graphlib scheduler found seven and eight rounds for the two largest graphs, versus the incorrect predictions of four and five. Commit 2a22e9c5 checks every vertex against graphlib without changing any graph.

The branch audit checked and verified 141 manifests, including 135 grant-free entries. All 140 import clients and 269 package tests passed. The generated list contains 133 top-level packages. Both inventory checks failed at the old exact 131 count and pass at 141 after e5e6f69a. The offline book is 178,618 bytes. The aggregate branch can add further tests to the count.

Independent client and adversarial review, broader fuzzing, platform qualification, external use and maintainer evidence remain separate. The targets are still 300 useful libraries with at least 200 grant-free. No release decision.
