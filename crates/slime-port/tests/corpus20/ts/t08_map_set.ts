function main(): void {
  const m = new Map<string, number>();
  m.set("a", 10);
  m.set("b", 25);
  m.set("a", 15);
  const s = new Set<string>();
  s.add("go");
  s.add("ts");
  s.add("go");
  console.log(m.get("a") ?? 0, m.has("b"), m.size, s.has("ts"), s.has("rust"), s.size);
  m.delete("b");
  console.log(m.has("b"), m.size);
}
