interface User {
  name: string;
  score: number;
}

function readScore(u: User | null): number {
  return u?.score ?? -1;
}

function greet(name: string | null): string {
  return name ?? "guest";
}

function main(): void {
  const a: User = { name: "Ada", score: 95 };
  const b: User | null = null;
  console.log(readScore(a), readScore(b), greet("Bob"), greet(null));
}
