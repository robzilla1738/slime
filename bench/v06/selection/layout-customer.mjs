// Keep each compiled C caller across layout changes, including a return to a prior layout.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync, writeFileSync} from "node:fs";
import {join} from "node:path";

const fields = ["pub x: i32, pub y: i32", "pub y: i32, pub x: i32", "pub tag: i32, pub x: i32, pub y: i32"];
const digest = path => createHash("sha256").update(readFileSync(path)).digest("hex");

export function layoutSource(layout) {
  assert(fields[layout], "unknown parcel layout");
  return `
@copy
pub struct WireParcel { ${fields[layout]} }
pub fn layout_probe(mut parcel: WireParcel) -> i32 {
    parcel.x * 100 + parcel.y${layout === 2 ? " + parcel.tag * 10000" : ""}
}
`;
}

export function layoutExpected(layout) {
  return layout === 2 ? 190713 : 713;
}

export const consumer = `#include "shop.h"
#include <stdio.h>

_Static_assert(_Generic(&layout_probe, int32_t (*)(WireParcel *): 1, default: 0), "probe ABI");
_Static_assert(_Alignof(WireParcel) == 4, "alignment");
_Static_assert(sizeof(WireParcel) == (LAYOUT == 2 ? 12 : 8), "size");
_Static_assert(offsetof(WireParcel, x) == (LAYOUT == 0 ? 0 : 4), "x offset");
_Static_assert(offsetof(WireParcel, y) == (LAYOUT == 2 ? 8 : LAYOUT == 1 ? 0 : 4), "y offset");
#if LAYOUT == 2
_Static_assert(offsetof(WireParcel, tag) == 0, "tag offset");
#endif

int main(void) {
    WireParcel parcel = {.x = 7, .y = 13};
#if LAYOUT == 2
    parcel.tag = 19;
#endif
    printf("%d %d %d %d\\n", quoted_price(), schema_width(), layout_probe(&parcel), (int)zone_code());
    return 0;
}
`;

export function createLayoutCustomer(root, execute) {
  const source = join(root, "layout-customer.c");
  writeFileSync(source, consumer);
  const retained = new Map();

  function observe(out, layout, warm, cache) {
    const program = join(out, "layout-customer");
    const flags = ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"+out, "-DLAYOUT="+layout];
    let input = [...flags, source];
    if (warm) {
      const object = join(root, `layout-${layout}.o`);
      const header = digest(join(out, "shop.h"));
      if (!retained.has(layout)) {
        execute("cc", [...flags, "-c", source, "-o", object], cache);
        retained.set(layout, {header, hash: digest(object)});
      }
      const saved = retained.get(layout);
      assert.equal(header, saved.header, "C header changed for the same layout");
      assert.equal(digest(object), saved.hash, "retained C object changed");
      input = [object];
    }
    execute("cc", [...input, join(out, "libshop.a"), "-lm", "-o", program], cache);
    return execute(program, [], cache).trim().split(" ").map(Number);
  }

  const objects = () => Object.fromEntries(Array.from(retained, ([layout, saved]) => [layout, saved.hash]));
  return {sourceHash: digest(source), observe, objects};
}
