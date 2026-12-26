// Reviewed minimum obligations for this repository. Keep these independent of
// slime-ci.toml, cargo metadata, the planner and its transitive graph traversal.
export const jobs = ("compiler docs editor importer linux-integration order-service perf shop " +
  "shop-recovery site wasm wasm-determinism wasm-linux wasm-macos windows-msvc workspace").split(" ");

const compiler = jobs.filter(job => job !== "editor");
const editorInputs = /^(check|db|diagnostics|gpu|hir|interop|lower|lsp|mir|pkg|stdlib|syntax)$/;
const shared = /^(\.github|\.cargo|std|tools|runtime)\/|\.lock$|(^|\/)(Cargo\.toml|slime\.toml|build\.rs|package\.json|package-lock\.json|slime-ci\.toml)$/;

function minimum(path) {
  if (shared.test(path)) return jobs;
  if (path.startsWith("editors/")) return ["editor"];
  if (path.startsWith("site/") || path.startsWith("crates/slime-wasm/")) return ["compiler", "wasm", "site"];
  if (path === "README.md") return ["compiler", "docs", "wasm", "site"];
  if (path.startsWith("docs/")) return ["compiler", "docs"];
  if (path.startsWith("skills/")) return ["compiler", "docs", "workspace"];
  const rust = /^crates\/slime-([\w-]+)\//.exec(path);
  if (rust) {
    if (["net", "store"].includes(rust[1])) return ["workspace"];
    return editorInputs.test(rust[1]) ? jobs : compiler;
  }
  if (!/^(apps|packages|examples|demos|bench)\//.test(path)) return jobs;
  const required = ["workspace", "linux-integration", "compiler"];
  if (!path.startsWith("demos/")) required.push("perf");
  if (path.startsWith("examples/")) required.push("site", "wasm");
  if (path.startsWith("examples/cartridge_demo/")) required.push("windows-msvc");
  if (path.startsWith("apps/slime_shop/")) required.push("shop", "shop-recovery");
  if (/^(apps\/(slime_importer|order_service)|packages\/order_policy)\//.test(path)) {
    required.push("importer", "order-service");
  }
  if (path.startsWith("packages/order_policy/")) {
    required.push("wasm-linux", "wasm-macos", "wasm-determinism");
  }
  return required;
}

export function obligations(paths) {
  return [...new Set(paths.flatMap(minimum))].sort();
}
