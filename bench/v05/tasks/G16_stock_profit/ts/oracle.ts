export function maxProfit(prices: readonly number[], len: number): number {
  if (len < 2) return 0;
  let minP = prices[0], best = 0;
  for (let i = 1; i < len; i++) {
    minP = Math.min(minP, prices[i]);
    best = Math.max(best, prices[i] - minP);
  }
  return best;
}
