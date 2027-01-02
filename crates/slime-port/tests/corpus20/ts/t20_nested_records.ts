interface Address {
  zip: number;
}

interface Account {
  id: number;
  addr: Address;
  active: boolean;
}

function scoreAccount(a: Account): number {
  return a.active ? a.id * 10 + a.addr.zip : 0;
}

function main(): void {
  const acc: Account = { id: 7, addr: { zip: 303 }, active: true };
  const big = 1000n + 234n;
  console.log(`${scoreAccount(acc)} ${big}`);
}
