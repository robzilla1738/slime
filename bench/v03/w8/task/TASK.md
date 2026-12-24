# Embed the Lens parser

Starting with the supplied Lens archive and its contract, implement three
standalone clients in a new directory. Supply `client.c` (C11), `client.cpp`
(C++17) and `client.mts` (TypeScript NodeNext). Use the signatures in
`client.h` and `client-api.mts`. Do not edit the supplied files or use a UI,
compiler source tree, or network package in your solution.

- Parse one raw record with the Lens packed API. Preserve every returned
  field, including 64-bit coordinates. The declared byte count may differ
  from the accessible length. Ignore extra bytes and report a short buffer
  even if the missing bytes would fit in the last padded word. Follow the
  contract's oversize precedence. Inputs are valid for the call only.
- Use the Lens filter on successfully parsed rows. Return the number of
  matches. If capacity suffices, write their original zero-based indices
  in order. Leave all other output untouched. On insufficient capacity write
  nothing. Count and declared length fit u32. Zero capacity and empty
  inputs may use null pointers in native clients.
- Own and release scratch storage. Do not retain caller memory, modify
  inputs, throw across a native boundary or keep stale views after Wasm
  memory growth. The TypeScript caller supplies an already loaded LibModule.
  Parsed records are values and need no opaque handle destruction.
- The supplied public checks illustrate the task. The reviewer uses
  independent input and expected results. Completion requires all three
  clients to pass together within 45 minutes. No execution time from the
  public checks is scored as participant time.

Your working directory contains the extracted Lens archive and public
checks. From that directory use these commands with the supplied offline
toolchain including TypeScript 5.9.3. Keep all three solution files in this
directory as ordinary files without symlinks or hard links. The checker
takes a snapshot of their contents before it starts the first build.

```fish
clang -std=c11 -O1 -Werror -Wall -Wextra -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer check.c client.c liblens_core.a -o check-c
./check-c
clang++ -std=c++17 -O1 -Werror -Wall -Wextra -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer check.cpp client.cpp liblens_core.a -o check-cpp
./check-cpp
tsc --strict --target ES2022 --module NodeNext client-api.mts
node check.mjs
```

For TypeScript, import generated types from `./lib.mjs`. For native clients
include `client.h`. The public harness exits zero on success. Report failures
and any assistance when submitting.
