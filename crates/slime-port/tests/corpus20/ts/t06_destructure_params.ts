interface Point {
  x: number;
  y: number;
}

function distManhattan(p: Point): number {
  const { x, y } = p;
  return Math.abs(x) + Math.abs(y);
}

function addWithDefault(a: number, b: number = 10): number {
  return a + b;
}

function sumRest(base: number, ...xs: number[]): number {
  return xs.reduce((acc: number, v: number) => acc + v, base);
}

function main(): void {
  const [first, second] = [12, 30];
  console.log(distManhattan({ x: -3, y: 8 }), addWithDefault(5), addWithDefault(5, 2), sumRest(10, 1, 2, 3), first + second);
}
