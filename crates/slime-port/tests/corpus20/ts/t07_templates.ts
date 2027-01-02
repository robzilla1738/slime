function formatLine(user: string, score: number, ok: boolean): string {
  const tag = ok ? "PASS" : "FAIL";
  return `${tag}: ${user}=${score}`;
}

function main(): void {
  console.log(formatLine("alice", 42, true));
  console.log(formatLine("bob", 7, false));
}
