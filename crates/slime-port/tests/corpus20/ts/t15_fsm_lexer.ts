function countWords(s: string): number {
  let words = 0;
  let inWord = false;
  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    const isSpace = ch === " " || ch === "\t" || ch === "\n";
    if (!isSpace && !inWord) {
      words++;
      inWord = true;
    } else if (isSpace) {
      inWord = false;
    }
  }
  return words;
}

function main(): void {
  console.log(countWords("hello  world\tfrom slime\nts"));
}
