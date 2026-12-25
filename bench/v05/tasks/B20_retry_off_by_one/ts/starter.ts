export function shouldRetry(attempt: number, maxRetries: number): boolean { return attempt <= maxRetries; }
