# Q06 · Grayscale image processing

At bb9a0654 the PackBits control passed and ten independent clients failed because their requested libraries were missing. At ce470008 those clients use separate Slime imports with caller-provided storage. The implementations cover bilinear resize, four-connected component labeling and flood fill, distance transform, morphological gradients, histogram equalization, median filtering, ordered dithering, Sobel edges and integral images. Each README specifies boundaries and shows a runnable example.

Darwin 27.3 arm64, Slime 0.0.10 from 34fcce2f and Python 3.15. Set SLIME to the absolute path to the compiler.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_image_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../jan-img.json
git diff --name-only bb9a0654..ce470008 | grep 'src/lib.slime' | xargs wc -c
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
```

All 70 seeded cases compared every pixel with a separate Python algorithm across 1×1 through 16×11 images, including single rows and columns. Ten README examples and the control passed. The consumer run took 0.299 s wall time. Added source with tests totals 18,365 bytes. On this branch 111 manifests verified, 110 library consumers passed, 105 packages were grant-free, and 108 packages ran 208 tests. Both Q09 independent inventories discovered 111, causing both prior exact checks at 101 to fail. The dedicated e6206a5b change raises both expectations to 111. Both tests passed afterward.

Counts apply to this branch only. They do not establish usefulness or cross-platform qualification. Large workloads, broader fuzzing, independent review across claimed targets, performance and size comparisons, the 300 useful packages including 200 grant-free, external projects and maintainer requirements remain open.
