import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {createHash} from 'node:crypto';
import {fileURLToPath, pathToFileURL} from 'node:url';

const root = path.resolve(fileURLToPath(new URL('../../..', import.meta.url)));
const paths = [
  'bench/v03/contracts/w9_lens.json',
  'bench/v03/w9/registration.mjs',
  'bench/v03/w9/test_public.mjs',
  'bench/v03/w9/pin.mjs',
];
const hash = file => createHash('sha256').update(fs.readFileSync(path.join(root, file))).digest('hex');
export const currentPin = () => ({schema: 'w9-public-pin-1', files: paths.map(file => ({path: file, sha256: hash(file)}))});
export function verifyPin() {
  const pin = JSON.parse(fs.readFileSync(new URL('public-pin.json', import.meta.url)));
  assert.deepEqual(pin, currentPin(), 'W9 public method changed; review and repin before registration');
  return hash('bench/v03/w9/public-pin.json');
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] === 'pin' && process.argv.length === 3)
    console.log(JSON.stringify(currentPin(), null, 2));
  else if (process.argv[2] === 'verify' && process.argv.length === 3)
    console.log(`W9 public pin verified: ${verifyPin()}`);
  else throw Error('use pin | verify');
}
