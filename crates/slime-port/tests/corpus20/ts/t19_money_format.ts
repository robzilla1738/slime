interface InvoiceItem {
  qty: number;
  cents: number;
}

function subtotal(items: InvoiceItem[]): number {
  let total = 0;
  for (const item of items) {
    total += item.qty * item.cents;
  }
  return total;
}

function main(): void {
  const items: InvoiceItem[] = [
    { qty: 2, cents: 499 },
    { qty: 3, cents: 1200 },
  ];
  const sub = subtotal(items);
  const tax = Math.round(sub * 0.08);
  console.log(sub, tax, sub + tax);
}
