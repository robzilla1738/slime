function statsSum(xs: number[]): number {
  return xs.reduce((a: number, b: number) => a + b, 0);
}

function countAbove(xs: number[], threshold: number): number {
  return xs.filter((x: number) => x > threshold).length;
}

function main(): void {
  const data = [10, 20, 30, 40, 50];
  const avg = statsSum(data) / data.length;
  console.log(statsSum(data), avg, countAbove(data, avg));
}
