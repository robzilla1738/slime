type Shape =
  | { kind: "circle"; radius: number }
  | { kind: "rect"; w: number; h: number }
  | { kind: "square"; side: number };

function areaSwitch(s: Shape): number {
  switch (s.kind) {
    case "circle":
      return Math.round(Math.PI * s.radius * s.radius);
    case "rect":
      return s.w * s.h;
    case "square":
      return s.side * s.side;
  }
}

function areaIf(s: Shape): number {
  if (s.kind === "rect") {
    return s.w * s.h;
  }
  if (s.kind === "square") {
    return s.side * s.side;
  }
  return Math.round(Math.PI * s.radius * s.radius);
}

function main(): void {
  const c: Shape = { kind: "circle", radius: 3 };
  const r: Shape = { kind: "rect", w: 4, h: 7 };
  const q: Shape = { kind: "square", side: 5 };
  console.log(areaSwitch(c), areaSwitch(r), areaSwitch(q), areaIf(r));
}
