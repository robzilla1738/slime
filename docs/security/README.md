# Slime Security Documentation

This directory turns Slime's safety promises into explicit boundaries,
machine-checked invariants, supply-chain metadata, and continuous adversarial
attack harnesses (work order `C06`).

## Contents

| Document | Purpose |
| --- | --- |
| [`promises.md`](promises.md) | Exact coverage and explicit non-coverage of every Slime safety promise. |
| [`threat-model.md`](threat-model.md) | Assets, trust boundaries, attacker models, and mitigations across compiler, packages, recorder, and server. |
| [`sbom-schema.md`](sbom-schema.md) | Candidate component manifest / CycloneDX 1.5 SBOM and Ed25519 release signing format. |
| [`advisories/index.json`](advisories/index.json) | Machine-readable advisory feed (schema v1) consumed by `slime upgrade`. |
| [`../../SECURITY.md`](../../SECURITY.md) | Private vulnerability reporting status, scope rules, and verification commands. |
| [`../../tools/redteam/scoreboard.json`](../../tools/redteam/scoreboard.json) | Red-team finding register and regression-test coverage gate. |
| [`../../tools/redteam/attack_runner.py`](../../tools/redteam/attack_runner.py) | Automated attack runner covering compiler, packages, recorder, and registry server. |
| [`../../tools/redteam/sbom.py`](../../tools/redteam/sbom.py) | Deterministic CycloneDX 1.5 SBOM generator for release candidates. |
| [`../../tools/redteam/sign_release.py`](../../tools/redteam/sign_release.py) | Ed25519 release manifest signer and verifier (OpenSSL Ed25519, cross-verified with RFC 8032 vectors). |

## Rules of Engagement

All automated and manual attack testing runs strictly against Slime's own code
on machines controlled by the project. No external hosts, third-party services,
or live user data are ever targeted.

## Open External Requirements

1. **Private security contact (`C06`, `people`):** Assigning the person who
   receives private security reports and publishing their address remains open
   for the project owner.
2. **Release signing key:** Public CI generates unsigned draft checksums and
   SBOMs until the project owner provisions an offline Ed25519 release key and
   publishes its public key in `SECURITY.md`.
3. **Outside cryptography audit (`D05`, `money`):** `std/crypto` and
   `native/crypto_openssl` await independent third-party cryptographic review
   (tracked in [`../../std/crypto/AUDIT.md`](../../std/crypto/AUDIT.md)).
