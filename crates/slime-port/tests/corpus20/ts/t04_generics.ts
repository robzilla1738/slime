interface Pair<A, B> {
  first: A;
  second: B;
}

function id<T>(x: T): T {
  return x;
}

function choose<T>(flag: boolean, a: T, b: T): T {
  return flag ? a : b;
}

function main(): void {
  const p: Pair<number, string> = { first: 11, second: "ok" };
  console.log(id(p.first), id(p.second), choose(true, 7, 9), choose(false, "x", "y"));
}
