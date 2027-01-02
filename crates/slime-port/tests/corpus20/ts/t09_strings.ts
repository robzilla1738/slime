function cleanLabel(s: string): string {
  return s.trim().toUpperCase();
}

function main(): void {
  const s = cleanLabel("  slime-ts  ");
  const parts = "one,two,three".split(",");
  console.log(s, s.startsWith("SLIME"), s.endsWith("TS"), s.includes("ME"), parts.length, parts[1]);
}
