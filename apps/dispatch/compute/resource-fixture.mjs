export function resourceFixture() {
  const points = Array.from({ length: 100003 }, (_, id) => ({
    id, x: id % 13, y: id % 5, capacity: id % 3, closed: id % 7 === 0,
  }));
  const changed = points.map((point) => ({ ...point, closed: point.closed || point.id < 120 }));
  const query = { x: 3, y: 2, radius: 3 };
  return {
    query,
    points,
    changed,
    oversized: [...changed, { id: points.length, x: 3, y: 2, capacity: 1 }],
    smaller: changed.slice(0, 4097),
  };
}

export const resourceBudget = 2_806_432;
