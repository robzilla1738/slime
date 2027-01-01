export function width(value: string): number;
export function width(value: number): number;
export function width(value: string | number): number {
  if (typeof value === 'string') return value.length;
  return Math.round(value);
}
export function label(value: string): string;
export function label(value: number): string;
export function label(value: string | number): string {
  const out = 'kept';
  {
    const out = 'hidden';
  }
  return out;
}
