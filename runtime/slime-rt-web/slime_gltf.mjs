/** Optional static glTF 2.0 scenes for slime_mesh.mjs. */
const utf8 = new TextDecoder("utf-8", { fatal: true });
const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];

function check(condition, message) {
  if (!condition) throw new Error("glTF: " + message);
}

function at(list, index, name) {
  check(Array.isArray(list) && Number.isSafeInteger(index) && index >= 0 && list[index],
    `invalid ${name} index ${index}`);
  return list[index];
}

function range(bytes, start, size, name) {
  check(Number.isSafeInteger(start) && start >= 0 && Number.isSafeInteger(size) &&
    size > 0 && size <= bytes.byteLength - start, `invalid ${name} byte range`);
  return bytes.subarray(start, start + size);
}

function unpack(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const word = offset => view.getUint32(offset, true);
  if (bytes.length < 4 || word(0) !== 0x46546c67) return { json: bytes };
  check(bytes.length >= 20 && word(4) === 2 && word(8) === bytes.length, "invalid GLB header");
  let json, binary;
  for (let offset = 12; offset < bytes.length;) {
    check(offset + 8 <= bytes.length, "incomplete GLB chunk header");
    const size = word(offset), kind = word(offset + 4);
    check(size % 4 === 0, "unaligned GLB chunk");
    const data = range(bytes, offset + 8, size, "GLB chunk");
    if (!json) {
      check(kind === 0x4e4f534a, "first GLB chunk must be JSON");
      json = data;
    } else if (kind === 0x004e4942) {
      check(offset === 20 + json.length, "BIN must be the second GLB chunk");
      binary = data;
    } else check(kind !== 0x4e4f534a, "duplicate GLB JSON chunk");
    offset += size + 8;
  }
  return { json, binary };
}

async function fetchBytes(url, signal) {
  const response = await fetch(url, { signal, credentials: "omit", redirect: "error" });
  check(response.ok, `HTTP ${response.status} loading ${url.pathname}`);
  return new Uint8Array(await response.arrayBuffer());
}

function resource(uri, base, signal) {
  check(typeof uri === "string" && uri.length, "missing resource URI");
  if (uri.startsWith("data:")) return fetchBytes(new URL(uri), signal);
  check(base, "external resources require a baseURL");
  const url = new URL(uri, base);
  check(["https:", "http:"].includes(url.protocol) && url.origin === base.origin,
    "external resources must share the asset origin");
  return fetchBytes(url, signal);
}

// Decode only the vertex formats understood by the fixed mesh pipeline.
// Keep the original byte stride so interleaved vertex streams work too.
function readAccessor(doc, bufferView, index, kind) {
  const accessor = at(doc.accessors, index, "accessor");
  const { componentType, count, byteOffset = 0, normalized = false } = accessor;
  const floating = componentType === 5126;
  const unsigned = componentType === 5121 || componentType === 5123;
  const indices = kind === "SCALAR";
  const valid = indices ? (unsigned || componentType === 5125) && !normalized
    : (floating && !normalized) || (kind === "VEC2" && unsigned && normalized === true);
  check(valid && accessor.type === kind && !accessor.sparse, `unsupported ${kind} accessor ${index}`);
  check(Number.isSafeInteger(count) && count > 0, `invalid accessor count ${index}`);
  const source = at(doc.bufferViews, accessor.bufferView, "bufferView");
  const bytes = bufferView(accessor.bufferView);
  const width = componentType === 5121 ? 1 : componentType === 5123 ? 2 : 4;
  const packed = width * (indices ? 1 : kind === "VEC2" ? 2 : 3);
  const stride = source.byteStride ?? packed;
  check(source.byteStride === undefined || (!indices && Number.isInteger(stride) &&
    stride >= packed && stride <= 252 && stride % 4 === 0), `invalid accessor stride ${index}`);
  check(byteOffset % width === 0 && ((source.byteOffset ?? 0) + byteOffset) % width === 0,
    `misaligned accessor ${index}`);
  const span = range(bytes, byteOffset, (count - 1) * stride + packed, "accessor");
  const view = new DataView(span.buffer, span.byteOffset, span.byteLength);
  const method = floating ? "getFloat32" : "getUint" + width * 8;
  const divisor = normalized ? 2 ** (width * 8) - 1 : 1;
  return { count, get: (row, lane = 0) => view[method](row * stride + lane * width, true) / divisor };
}

function geometry(renderer, primitive, accessor, uvSet) {
  check((primitive.mode ?? 4) === 4 && !primitive.targets, "expected static triangle geometry");
  const attributes = primitive.attributes;
  check(attributes && attributes.COLOR_0 === undefined, "missing attributes or unsupported vertex color");
  const positions = accessor(attributes.POSITION, "VEC3");
  const uv = uvSet === undefined ? null : accessor(attributes["TEXCOORD_" + uvSet], "VEC2");
  check(!uv || uv.count === positions.count, "UV and position counts differ");
  const order = primitive.indices === undefined ? null : accessor(primitive.indices, "SCALAR");
  const count = order?.count ?? positions.count;
  check(count % 3 === 0, "triangle index count must be a multiple of three");
  const indices = new Uint32Array(count);
  for (let i = 0; i < count; i++) indices[i] = order ? order.get(i) : i;
  const vertices = new Float32Array(positions.count * 5);
  for (let i = 0; i < positions.count; i++) {
    for (let j = 0; j < 3; j++) vertices[5 * i + j] = positions.get(i, j);
    if (uv) {
      vertices[5 * i + 3] = uv.get(i, 0);
      vertices[5 * i + 4] = uv.get(i, 1);
    }
  }
  return renderer.createMesh(vertices, indices);
}

function vector(value, size, name) {
  check(value?.length === size && Array.from(value).every(Number.isFinite), `invalid ${name}`);
  return value;
}

function multiply(a, b) {
  const out = new Float32Array(16);
  for (let col = 0; col < 16; col += 4) {
    for (let row = 0; row < 4; row++) {
      out[col + row] = a[row] * b[col] + a[row + 4] * b[col + 1] +
        a[row + 8] * b[col + 2] + a[row + 12] * b[col + 3];
    }
  }
  return out;
}

function localMatrix(node) {
  if (node.matrix) {
    check(!node.translation && !node.rotation && !node.scale, "node mixes matrix and TRS");
    return vector(node.matrix, 16, "node matrix");
  }
  const [a, b, c] = vector(node.scale ?? [1, 1, 1], 3, "scale");
  const [x, y, z, w] = vector(node.rotation ?? [0, 0, 0, 1], 4, "rotation");
  check(Math.abs(Math.hypot(x, y, z, w) - 1) < 1e-4, "invalid rotation quaternion");
  const translation = vector(node.translation ?? [0, 0, 0], 3, "translation");
  return [
    a * (1 - 2*y*y - 2*z*z), a * (2*x*y + 2*w*z), a * (2*x*z - 2*w*y), 0,
    b * (2*x*y - 2*w*z), b * (1 - 2*x*x - 2*z*z), b * (2*y*z + 2*w*x), 0,
    c * (2*x*z + 2*w*y), c * (2*y*z - 2*w*x), c * (1 - 2*x*x - 2*y*y), 0,
    ...translation, 1,
  ];
}

function winding(m) {
  const determinant = m[0] * (m[5]*m[10] - m[6]*m[9]) - m[4] * (m[1]*m[10] - m[2]*m[9]) +
    m[8] * (m[1]*m[6] - m[2]*m[5]);
  return determinant < 0 ? "cw" : "ccw";
}

function samplerOptions(sampler) {
  function wrap(code = 10497) {
    if (code === 10497) return "repeat";
    if (code === 33071) return "clamp-to-edge";
    if (code === 33648) return "mirror-repeat";
    throw new Error("glTF: invalid texture wrap");
  }
  const { magFilter = 9729, minFilter = 9729 } = sampler;
  check([9728, 9729].includes(magFilter) && [9728, 9729, 9984, 9985, 9986, 9987].includes(minFilter),
    "invalid texture filter");
  return {
    addressModeU: wrap(sampler.wrapS), addressModeV: wrap(sampler.wrapT),
    magFilter: magFilter === 9728 ? "nearest" : "linear",
    minFilter: [9728, 9984, 9986].includes(minFilter) ? "nearest" : "linear",
  };
}

/** Load an HTTP(S) URL, ArrayBuffer or Uint8Array. Caller owns the returned asset. */
export async function loadGltf(renderer, source, { baseURL, scene, signal } = {}) {
  signal?.throwIfAborted();
  let base = baseURL ? new URL(baseURL, globalThis.location?.href) : undefined;
  if (typeof source === "string" || source instanceof URL) {
    base = new URL(source, base ?? globalThis.location?.href);
    check(["https:", "http:"].includes(base.protocol), "expected an HTTP(S) asset URL");
    source = await fetchBytes(base, signal);
  }
  if (source instanceof ArrayBuffer) source = new Uint8Array(source);
  check(source instanceof Uint8Array, "expected URL or bytes");
  const { json, binary } = unpack(source);
  const doc = JSON.parse(utf8.decode(json));
  check(doc?.asset?.version === "2.0" && (doc.asset.minVersion ?? "2.0") === "2.0", "expected glTF 2.0");
  for (const ext of doc.extensionsRequired ?? [])
    check(ext === "KHR_materials_unlit", `unsupported required extension ${ext}`);
  const selected = at(doc.scenes, scene ?? doc.scene ?? 0, "scene");
  check(Array.isArray(selected.nodes) && selected.nodes.length, "empty scene");
  const buffers = [];
  for (const buffer of doc.buffers ?? []) {
    const embedded = buffer.uri === undefined;
    const bytes = embedded ? binary : await resource(buffer.uri, base, signal);
    check(!embedded || (buffers.length === 0 && bytes && bytes.length - buffer.byteLength <= 3),
      "missing or invalid GLB binary buffer");
    buffers.push(range(bytes, 0, buffer.byteLength, "buffer"));
  }

  function view(index) {
    const item = at(doc.bufferViews, index, "bufferView");
    return range(at(buffers, item.buffer, "buffer"), item.byteOffset ?? 0, item.byteLength, "bufferView");
  }
  const accessor = (index, kind) => readAccessor(doc, view, index, kind);
  const textures = new Map(), primitives = new Map(), instances = [];
  let disposed = false;

  async function texture(index) {
    if (textures.has(index)) return textures.get(index);
    const spec = at(doc.textures, index, "texture");
    const sampling = samplerOptions(spec.sampler === undefined ? {} : at(doc.samplers, spec.sampler, "sampler"));
    const image = at(doc.images, spec.source, "image");
    check((image.uri === undefined) !== (image.bufferView === undefined), "expected one image source");
    const data = image.uri === undefined ? view(image.bufferView) : await resource(image.uri, base, signal);
    const png = data[0] === 137 && data[1] === 80 && data[2] === 78 && data[3] === 71;
    const type = png ? "image/png" : data[0] === 255 && data[1] === 216 ? "image/jpeg" : null;
    check(type && (image.mimeType ?? (image.uri ? type : null)) === type, "expected PNG or JPEG image");
    const bitmap = await createImageBitmap(new Blob([data], { type }), {
      premultiplyAlpha: "none", colorSpaceConversion: "none", imageOrientation: "none",
    });
    try {
      signal?.throwIfAborted();
      const handle = renderer.createTexture(bitmap.width, bitmap.height, bitmap, { srgb: true, sampling });
      textures.set(index, handle);
      return handle;
    } finally {
      bitmap.close();
    }
  }

  async function prepare(primitive) {
    const mat = primitive.material === undefined ? {} : at(doc.materials, primitive.material, "material");
    const { baseColorTexture: map, baseColorFactor = [1, 1, 1, 1] } = mat.pbrMetallicRoughness ?? {};
    const color = vector(baseColorFactor, 4, "base color");
    check(color.every(c => c >= 0 && c <= 1), "invalid base color factor");
    const mode = mat.alphaMode ?? "OPAQUE";
    check(["OPAQUE", "MASK", "BLEND"].includes(mode), "invalid material alpha mode");
    const alphaCutoff = mode === "MASK" ? mat.alphaCutoff ?? 0.5 : mode === "OPAQUE" ? 0 : undefined;
    check(mode !== "MASK" || (Number.isFinite(alphaCutoff) && alphaCutoff >= 0), "invalid alpha cutoff");
    const uvSet = map ? map.texCoord ?? 0 : undefined;
    check(!map || (Number.isSafeInteger(uvSet) && uvSet >= 0), "invalid texture coordinate set");
    const image = map ? await texture(map.index) : undefined;
    const mesh = geometry(renderer, primitive, accessor, uvSet);
    return { mesh, texture: image, color, alpha: mode === "BLEND", alphaCutoff,
      linearColor: true, doubleSided: mat.doubleSided ?? false };
  }

  function destroy() {
    disposed = true;
    for (const item of primitives.values()) item.mesh.destroy();
    for (const image of textures.values()) image.destroy();
    primitives.clear();
    textures.clear();
    instances.length = 0;
  }

  try {
    const seen = new Set();
    const stack = selected.nodes.map(index => ({ index, parent: identity })).reverse();
    while (stack.length) {
      signal?.throwIfAborted();
      const { index, parent } = stack.pop();
      const node = at(doc.nodes, index, "node");
      check(!seen.has(index), "cyclic or shared scene node");
      seen.add(index);
      check(node.skin === undefined, "skinned meshes are unsupported");
      const model = multiply(parent, localMatrix(node));
      if (node.mesh !== undefined) {
        const mesh = at(doc.meshes, node.mesh, "mesh");
        check(Array.isArray(mesh.primitives) && mesh.primitives.length, "empty mesh");
        for (const primitive of mesh.primitives) {
          if (!primitives.has(primitive)) primitives.set(primitive, await prepare(primitive));
          const item = primitives.get(primitive);
          instances.push({ ...item, frontFace: item.doubleSided ? undefined : winding(model), transform: model });
        }
      }
      const children = node.children ?? [];
      check(Array.isArray(children), "invalid node children");
      for (let i = children.length - 1; i >= 0; i--) stack.push({ index: children[i], parent: model });
    }
    check(instances.length, "scene contains no mesh");
    signal?.throwIfAborted();
  } catch (error) {
    destroy();
    throw error;
  }

  function draws(viewProjection = identity) {
    check(!disposed, "asset has been destroyed");
    vector(viewProjection, 16, "view-projection matrix");
    return instances.map(item => ({ ...item, transform: multiply(viewProjection, item.transform) }));
  }

  return { draws, destroy };
}
