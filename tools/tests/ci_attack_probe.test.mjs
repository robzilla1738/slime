import { test } from 'node:test';
import assert from 'node:assert/strict';

test('deliberately broken system probe', () => {
  assert.equal('broken-for-R01-attack', 'green');
});
