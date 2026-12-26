// All faults are type-correct changes in dependencies. The consumer code is fixed.
const catalog = "apps/slime_shop/catalog";
const payments = "apps/slime_shop/payments";
const policy = "packages/order_policy";
export const packages = ["apps/slime_shop", "apps/slime_importer", catalog, payments, policy];

// Final column is the specific check the independent C customer must fail.
export const controls = [
  ["sku", catalog, "catalog_sku", "101u32", "102u32", 2],
  ["stock", catalog, "opening_stock", "10u32", "11u32", 1],
  ["price", catalog, "price_cents", "1500u64", "1501u64", 2],
  ["receipt", payments, "has_receipt", "prior_qty != 0u32", "prior_qty == 0u32", 2],
  ["limit", payments, "charge_units", "> room / price", "< room / price", 2],
  ["created", payments, "checkout_status", "return 201u32", "return 202u32", 2],
  ["duplicate", payments, "checkout_status", "200u32", "201u32", 4],
  ["conflict", payments, "checkout_status", "409u32", "400u32", 5],
  ["skip-sku", payments, "checkout_status", "prior_sku != sku || prior_qty != qty", "prior_qty != qty", 6],
  ["skip-qty", payments, "checkout_status", "prior_sku != sku || prior_qty != qty", "prior_sku != sku", 5],
  ["insert", policy, "decision_code", ".Insert(_) => 1u32", ".Insert(_) => 2u32", 1],
  ["unchanged", policy, "decision_code", ".Unchanged => 2u32", ".Unchanged => 1u32", 3],
  ["negative", policy, "decision_code", ".RejectNegative => 3u32", ".RejectNegative => 2u32", 4],
  ["review", policy, "decision_code", ".ReviewConflict => 4u32", ".ReviewConflict => 5u32", 2],
  ["applied", policy, "current_applied_delta", ".Insert(ord) => ord.cents", ".Insert(ord) => 0i64", 5],
  ["legacy", policy, "legacy_applied_delta", "ord.cents - old.cents", "old.cents - ord.cents", 5],
  ["sign", policy, "decide", "row.cents < 0i64", "row.cents > 0i64", 1],
  ["equal", policy, "decide", "old.cents == row.cents", "old.cents <= row.cents", 2],
  ["total", policy, "checked_add_total", "Some(total + delta)", "Some(total + delta + 1i64)", 5],
  ["diff", policy, "diff_policy", "changed: old_c != new_c", "changed: old_c == new_c", 5],
].map(([name, pkg, fn, before, after, exit]) => ({
  name, path: pkg + "/src/lib.slime", fn, before, after, exit,
  customer: pkg === policy ? "importer" : "shop",
}));
