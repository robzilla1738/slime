export function luhnValid(digits: readonly number[], len: number): boolean {
  if (len === 0) return false;
  let sum = 0, dbl = false;
  for (let i = len - 1; i >= 0; i--) {
    const d = digits[i];
    if (d < 0 || d > 9) return false;
    sum += dbl ? (d * 2 > 9 ? d * 2 - 9 : d * 2) : d;
    dbl = !dbl;
  }
  return sum % 10 === 0;
}
