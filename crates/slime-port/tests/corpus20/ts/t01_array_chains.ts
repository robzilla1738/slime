function pipeline(nums: number[]): number {
  const scaled = nums.filter((n: number) => n > 0).map((n: number) => n * 2);
  const sum = scaled.reduce((acc: number, n: number) => acc + n, 0);
  const hasBig = scaled.some((n: number) => n >= 10);
  const allPos = scaled.every((n: number) => n > 0);
  return sum + (hasBig ? 1 : 0) + (allPos ? 2 : 0);
}

function main(): void {
  const xs = [-3, 1, 4, 0, 6];
  console.log(pipeline(xs));
  console.log(xs.includes(4), xs.indexOf(6), ["a", "b", "c"].join("-"));
}
