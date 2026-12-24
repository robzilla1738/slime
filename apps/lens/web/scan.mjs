// Numeric columns stay in a worker. Messages remain in the user's file.
const MAX = (1n << 63n) - 1n;
const BLOCK = 16384;
const decoder = new TextDecoder();
const errors = ["", "Empty line", "Record exceeds 64 KiB", "Invalid UTF-8", "Expected object",
  "Malformed JSON", "Nesting exceeds 16 levels", "Duplicate key", "Missing field",
  "Invalid timestamp", "Invalid level", "Invalid component", "Invalid message",
  "Unexpected trailing data", "Incomplete input"];

function block() {
  return {
    ts: new BigUint64Array(BLOCK), component: new Uint32Array(BLOCK), level: new Uint8Array(BLOCK),
    offset: new Float64Array(BLOCK), length: new Uint32Array(BLOCK), line: new Float64Array(BLOCK),
    selected: new Uint16Array(BLOCK), count: 0, matches: 0, base: 0,
  };
}

export class Index {
  constructor(core, file) {
    this.core = core;
    this.file = file;
    this.blocks = [];
    this.names = new Map();
    this.first = MAX;
    this.last = 0n;
    this.count = this.rejected = this.lines = 0;
    this.issues = [];
  }

  async scan(progress, chunkSize = 1024 * 1024) {
    const limit = this.core.max_record_bytes() + 2;
    const words = new Uint32Array(Math.ceil(limit / 4));
    const bytes = new Uint8Array(words.buffer);
    let offset = 0, length = 0;
    const finish = () => {
      const n = Math.min(length, limit);
      const record = this.core.parse_record_packed(words.subarray(0, Math.ceil(n / 4)), n, BigInt(++this.lines), BigInt(offset));
      if (record.status) {
        this.rejected++;
        if (this.issues.length < 100) this.issues.push({
          line: this.lines, byte: Number(record.error_byte_offset), reason: errors[record.status],
        });
      } else {
        let b = this.blocks.at(-1);
        if (!b || b.count === BLOCK) this.blocks.push(b = block());
        const i = b.count++;
        b.ts[i] = record.ts_ms;
        b.component[i] = record.component_id;
        b.level[i] = record.level;
        b.offset[i] = offset;
        b.length[i] = record.byte_len;
        b.line[i] = this.lines;
        this.count++;
        if (record.ts_ms < this.first) this.first = record.ts_ms;
        if (record.ts_ms > this.last) this.last = record.ts_ms;
        if (!this.names.has(record.component_id) && this.names.size < 1024) {
          const raw = decoder.decode(bytes.subarray(record.comp_offset, record.comp_offset + record.comp_len));
          this.names.set(record.component_id, JSON.parse('"' + raw + '"'));
        }
      }
      offset += length + 1;
      length = 0;
    };
    for (let pos = 0; pos < this.file.size; pos += chunkSize) {
      const data = new Uint8Array(await this.file.slice(pos, pos + chunkSize).arrayBuffer());
      let start = 0;
      while (start < data.length) {
        const lf = data.indexOf(10, start);
        const end = lf < 0 ? data.length : lf;
        if (length < limit) bytes.set(data.subarray(start, Math.min(start + limit - length, end)), length);
        length += end - start;
        if (lf >= 0) finish();
        start = end + 1;
      }
      progress?.(Math.min(this.file.size, pos + chunkSize));
    }
    if (length) finish();
    if (!this.count) this.first = 0n;
    this.width = (this.last - this.first) / 48n + 1n;
    if (this.width < 1000n) this.width = 1000n;
    this.binCount = Number((this.last - this.first) / this.width + 1n);
    return { count: this.count, rejected: this.rejected, issues: this.issues, names: [...this.names], lines: this.lines };
  }

  query({mask = 15, component = 0, spike = -1} = {}) {
    const bins = Array(this.binCount).fill(0);
    const starts = bins.map((_, i) => this.core.bin_window_start(this.first, this.width, i));
    const ends = bins.map((_, i) => this.core.bin_window_end(this.first, this.width, i));
    let matches = 0;
    for (const b of this.blocks) {
      b.matches = 0;
      b.base = matches;
      for (let i = 0; i < b.count; i++) {
        if (!this.core.matches_filter(b.ts[i], b.level[i], b.component[i], mask, component, 0n, MAX)) continue;
        const bin = this.core.histogram_bin_index(b.ts[i], this.first, this.width, bins.length);
        bins[bin]++;
        if (spike >= 0 && !this.core.matches_filter(b.ts[i], b.level[i], b.component[i], mask, component, starts[spike], ends[spike])) continue;
        b.selected[b.matches++] = i;
      }
      matches += b.matches;
    }
    return { bins, starts, ends, matches };
  }

  *ranges(start = 0, count = Infinity) {
    for (const b of this.blocks) {
      if (start >= b.base + b.matches) continue;
      for (let j = Math.max(0, start - b.base); j < b.matches; j++) {
        if (count-- <= 0) return;
        const i = b.selected[j];
        yield { line: b.line[i], offset: b.offset[i], length: b.length[i], ts: b.ts[i], level: b.level[i] };
      }
    }
  }

  async page(start, count) {
    return Promise.all(Array.from(this.ranges(start, count), async row => {
      const raw = await this.file.slice(row.offset, row.offset + row.length).text();
      const {msg, component} = JSON.parse(raw);
      return { ...row, raw, msg, component };
    }));
  }

  async export() {
    const parts = [];
    let chunk = new Uint8Array(1024 * 1024), used = 0, source, base = -1;
    for (const {offset, length} of this.ranges()) {
      if (!source || offset + length > base + source.length) {
        base = offset;
        source = new Uint8Array(await this.file.slice(base, base + chunk.length).arrayBuffer());
      }
      if (used + length + 1 > chunk.length) {
        parts.push(new Blob([chunk.subarray(0, used)]));
        used = 0;
      }
      chunk.set(source.subarray(offset - base, offset - base + length), used);
      used += length;
      chunk[used++] = 10;
    }
    parts.push(chunk.subarray(0, used));
    return new Blob(parts, {type:"application/x-ndjson"});
  }
}
