export function hasQuorum(votes: number, total: number): boolean { return votes >= Math.trunc(total / 2); }
