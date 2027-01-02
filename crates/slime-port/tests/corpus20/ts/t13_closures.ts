function twice(fn: (x: number) => number, v: number): number {
  return fn(fn(v));
}

function main(): void {
  const addThree = (n: number): number => n + 3;
  const square = (n: number): number => n * n;
  console.log(twice(addThree, 4), twice(square, 2));
}
