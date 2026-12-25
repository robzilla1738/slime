export function tribonacciWays(n: number): number {
  if (n <= 1) return 1;
  if (n === 2) return 2;
  let a = 1, b = 1, c = 2;
  for (let i = 3; i <= n; i++) { const next = a + b + c; a = b; b = c; c = next; }
  return c;
}
