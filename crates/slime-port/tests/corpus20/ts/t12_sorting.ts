function bubbleSort(arr: number[]): number[] {
  const a = arr.map((x: number) => x);
  for (let i = 0; i < a.length; i++) {
    for (let j = 0; j + 1 < a.length - i; j++) {
      if (a[j] > a[j + 1]) {
        const tmp = a[j];
        a[j] = a[j + 1];
        a[j + 1] = tmp;
      }
    }
  }
  return a;
}

function main(): void {
  const s = bubbleSort([9, 1, 7, 3, 5]);
  console.log(s[0], s[2], s[4]);
}
