use q08_rust_svc::{
    evaluate_order, format_banner, format_summary, make_order, max_total_cents,
};

fn main() {
    println!("{}", format_banner());
    let lim = max_total_cents();
    let o1 = make_order(1, 1500, 2, 2000, 1, 500, false);
    let o2 = make_order(2, 12000, 1, 0, 0, 1000, true);
    let o3 = make_order(3, 200000, 3, 0, 0, 0, false);
    println!("{}", format_summary(evaluate_order(o1, lim)));
    println!("{}", format_summary(evaluate_order(o2, lim)));
    println!("{}", format_summary(evaluate_order(o3, lim)));
}
