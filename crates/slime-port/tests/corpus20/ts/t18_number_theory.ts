function gcd(a: number, b: number): number {
  let x = a;
  let y = b;
  while (y !== 0) {
    const t = x % y;
    x = y;
    y = t;
  }
  return x;
}

function isPrime(n: number): boolean {
  if (n < 2) {
    return false;
  }
  for (let d = 2; d * d <= n; d++) {
    if (n % d === 0) {
      return false;
    }
  }
  return true;
}

function main(): void {
  let primes = 0;
  for (let i = 2; i <= 50; i++) {
    if (isPrime(i)) {
      primes++;
    }
  }
  console.log(gcd(1071, 462), primes);
}
