# H03 after the H04 borrow diagnostic repair

H03 merged the then-current next branch as `d757e190`. On H04 author
revision `82997b3c`, the unchanged borrowed-parent program is refused
as E0404 at its parent assignment. H03's Core category C0202 remains
correct, but its finite Slime witness still expected E0409. The new
test at `17495d16` failed with `E0409 != E0404`; its red log SHA-256 was
`b670ffb97667b1fca30025d9236b3314ae71fa82e4034dbf3825acd7318ea7f2`.
The source-bound H04 feature checker also failed on the VM cell with
`expected refused:E0409, got refused:E0404`; log SHA-256
`e8521369031ba9e1786d77af97a06cd9cbd37db5ed583fcddb3617052e656ee6`.

At `6f2ca982`, the H03 witness expects E0404 only for that parent
assignment. The separate borrowed-string task refusal still expects
E0409. Run from the H03 checkout with `H04_ROOT` set to the matching H04
checkout and `SLIME` set to its built debug compiler:

```sh
python3 -B -m unittest discover -s formal/semantics/tests -p 'test_*.py'
python3 -B formal/semantics/h04_features.py --root "$H04_ROOT" \
  --out target/h03/merged-h04-smoke --slime "$SLIME"
```

All 25 unit tests passed. The feature run passed 70 source-bound
translations and 375 executable checks with zero failures. Its result
JSON SHA-256 was
`fa1c4f097b074a222d9d32cffef2e9cb07aa05242c8c570b83f527b88856af55`.
The tested H04 debug compiler SHA-256 was
`dc9d4628e1b63a0818a6e3a2470aaa73ded999d17a0f50af2e85da5adb4ccd7a`.
The earlier million-program campaign remains bound to its recorded
compiler revision. A fresh campaign is required after H04 lands on next.
