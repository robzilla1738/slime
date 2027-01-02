interface Vec2 {
  x: number;
  y: number;
}

function dot(a: Vec2, b: Vec2): number {
  return a.x * b.x + a.y * b.y;
}

function cross(a: Vec2, b: Vec2): number {
  return a.x * b.y - a.y * b.x;
}

function main(): void {
  const a: Vec2 = { x: 3, y: 4 };
  const b: Vec2 = { x: 5, y: 2 };
  console.log(dot(a, b), cross(a, b), Math.hypot(a.x, a.y));
}
