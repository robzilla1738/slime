export interface BrowserDraft {
  id: string;
  sku: string;
  qty: string;
}

export interface OrderQuote {
  sku: number;
  qty: number;
  cents: bigint;
  inStock: boolean;
}

export function readDraft(key: string): BrowserDraft;
export function saveDraft(key: string, draft: BrowserDraft): void;
export function fetchQuote(sku: number, qty: number): Promise<OrderQuote>;
export function hashBytes(data: Uint8Array): string;
