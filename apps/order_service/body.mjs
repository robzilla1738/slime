import { Problem } from "./importer.mjs";

const maxBytes = 16 * 1024;

export async function readBody(req) {
  const declared = Number(req.headers["content-length"] ?? maxBytes);
  if (declared > maxBytes) throw new Problem(413, "body_too_large");
  if (req.headers["content-type"]?.split(";")[0].trim().toLowerCase() !== "application/json") {
    throw new Problem(415, "expected_json");
  }

  // Most imports already arrive in one contiguous Node buffer. Fragmented
  // bodies get one bounded allocation regardless of the number of fragments.
  let bytes;
  let size = 0;
  for await (const chunk of req.iterator({ destroyOnReturn: false })) {
    if (chunk.length > declared - size) throw new Problem(413, "body_too_large");
    if (!bytes) {
      bytes = chunk;
    } else {
      if (bytes.length < declared) {
        const joined = Buffer.allocUnsafe(declared);
        bytes.copy(joined);
        bytes = joined;
      }
      chunk.copy(bytes, size);
    }
    size += chunk.length;
  }
  if (!bytes) throw new Problem(400, "invalid_json");
  return bytes.length === size ? bytes : bytes.subarray(0, size);
}
