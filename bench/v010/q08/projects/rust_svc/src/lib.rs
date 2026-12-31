//! Matched order-pricing and deployment ledger service (Rust reference).

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LineItem {
    pub unit_cents: i64,
    pub qty: i64,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Order {
    pub id: i64,
    pub items: Vec<LineItem>,
    pub discount_bps: i64,
    pub rush: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct OrderSummary {
    pub id: i64,
    pub subtotal_cents: i64,
    pub fee_cents: i64,
    pub total_cents: i64,
    pub accepted: bool,
}

pub fn deploy_version() -> &'static str {
    "v1"
}

pub fn deploy_port() -> i64 {
    8080
}

pub fn max_total_cents() -> i64 {
    500000
}

fn compute_fee_bps(rush: bool) -> i64 {
    if rush { 300 } else { 100 }
}

fn cap_discount_bps(bps: i64) -> i64 {
    if bps < 0 {
        0
    } else if bps > 5000 {
        5000
    } else {
        bps
    }
}

pub fn order_subtotal(order: &Order) -> i64 {
    let mut sub = 0i64;
    for item in &order.items {
        sub += item.unit_cents * item.qty;
    }
    sub
}

pub fn consume_order(order: Order) -> i64 {
    order.id
}

pub fn evaluate_order(order: Order, limit_cents: i64) -> OrderSummary {
    let sub = order_subtotal(&order);
    let disc_bps = cap_discount_bps(order.discount_bps);
    let disc = (sub * disc_bps) / 10000;
    let net = sub - disc;
    let fee = (net * compute_fee_bps(order.rush)) / 10000;
    let total = net + fee;
    let accepted = total >= 0 && total <= limit_cents;
    let oid = consume_order(order);
    OrderSummary {
        id: oid,
        subtotal_cents: sub,
        fee_cents: fee,
        total_cents: total,
        accepted,
    }
}

pub fn make_order(id: i64, u1: i64, q1: i64, u2: i64, q2: i64, discount_bps: i64, rush: bool) -> Order {
    let mut items = vec![LineItem { unit_cents: u1, qty: q1 }];
    if q2 > 0 {
        items.push(LineItem { unit_cents: u2, qty: q2 });
    }
    Order { id, items, discount_bps, rush }
}

pub fn format_summary(s: OrderSummary) -> String {
    format!(
        "order={} subtotal={} fee={} total={} accepted={}",
        s.id, s.subtotal_cents, s.fee_cents, s.total_cents, s.accepted
    )
}

pub fn format_banner() -> String {
    format!(
        "deploy={} port={} max_total={}",
        deploy_version(),
        deploy_port(),
        max_total_cents()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_pricing_baseline() {
        let o1 = make_order(1, 1500, 2, 2000, 1, 500, false);
        let s1 = evaluate_order(o1, max_total_cents());
        assert_eq!(s1.subtotal_cents, 5000);
        assert_eq!(s1.fee_cents, 47);
        assert_eq!(s1.total_cents, 4797);
        assert!(s1.accepted);
        let o2 = make_order(2, 12000, 1, 0, 0, 1000, true);
        let s2 = evaluate_order(o2, max_total_cents());
        assert_eq!(s2.subtotal_cents, 12000);
        assert_eq!(s2.fee_cents, 324);
        assert_eq!(s2.total_cents, 11124);
        assert!(s2.accepted);
    }

    #[test]
    fn order_limit_and_discount_cap() {
        let o3 = make_order(3, 200000, 3, 0, 0, 0, false);
        let s3 = evaluate_order(o3, max_total_cents());
        assert_eq!(s3.total_cents, 606000);
        assert!(!s3.accepted);
        let o_bad = make_order(99, 10000, 1, 0, 0, 15000, false);
        let s_bad = evaluate_order(o_bad, max_total_cents());
        assert!(s_bad.total_cents >= 0);
        assert_eq!(s_bad.total_cents, 5050);
    }
}
