#include "dispatch_score.h"
#include "order_policy.h"
#include <iostream>

int main() {
    const Query query{10, 10, 1};
    const Rank a = score(Point{11, 11, 10, 1, 0}, query);
    const Rank b = score(Point{7, 9, 10, 1, 0}, query);
    const Rank full = score(Point{3, 10, 10, 0, 0}, query);
    const Rank closed = score(Point{5, 10, 10, 1, 1}, query);
    const Rank winner = best(best(a, full), best(b, closed));
    std::cout << order_policy_decide_code(71, 1275, true, 1250) << ' '
              << order_policy_decide_code(72, 900, true, 900) << ' '
              << order_policy_decide_code(73, -50, false, 0) << ' '
              << winner.id << ' ' << winner.distance << '\n';
}
