// Shared WebAssembly binding for packages/ui_kit reusable Slime core.
// Caller-owned linear memory slices are allocated inside a single private Wasm instance.
// Zero GC pressure on read paths; exact ABI parity with Swift (UiKit.xcframework) and C/JNI (libui_kit.a).

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', {fatal: true});
const PAGE = 65536;

export const WIDGET_ROLE = Object.freeze({
  Window: 1, Label: 2, Button: 3, TextBox: 4, Checkbox: 5, Dropdown: 6,
  List: 7, ListItem: 8, Table: 9, Tab: 10, Menu: 11, MenuItem: 12,
  Dialog: 13, ScrollView: 14, TabBar: 15, Slider: 16, Toggle: 17,
  ProgressBar: 18, Chart: 19, Alert: 20, Region: 21,
});

export const WIDGET_FLAG = Object.freeze({
  FOCUSED: 1, DISABLED: 2, CHECKED: 4, SELECTED: 8, EXPANDED: 16,
  MULTILINE: 32, INVALID: 64, MODAL: 128, LIVE_POLITE: 256,
  LIVE_ASSERTIVE: 512, RTL: 1024, HIGH_CONTRAST: 2048, REDUCED_MOTION: 4096,
});

export const THEME = Object.freeze({
  Light: 0, Dark: 1, HighContrastLight: 2, HighContrastDark: 3,
});

export const STYLE = Object.freeze({
  BOLD: 1, ITALIC: 2, UNDERLINE: 4, CODE: 8,
  HEADING1: 16, HEADING2: 32, QUOTE: 64, LINK: 128, STRIKE: 256,
});

export const FORM_ERR = Object.freeze({
  OK: 0, REQUIRED: 1, TOO_SHORT: 2, TOO_LONG: 3, NOT_INT: 4,
  BELOW_MIN: 5, ABOVE_MAX: 6, BAD_EMAIL: 7, BAD_SLUG: 8,
  BAD_HEX_COLOR: 9, MISMATCH: 10, BAD_URL: 11, BAD_DIGITS: 12,
});

export const REPLAY_EVENT = Object.freeze({
  INIT: 1, FILTER: 2, SELECT: 3, EDIT: 4, UNDO: 5, REDO: 6,
  FOCUS: 7, SCROLL: 8, THEME: 9, LOCALE: 10, VIEWPORT: 11,
  WIDGET_KEY: 12, WIDGET_CLICK: 13, RT_INSERT: 14, RT_DELETE: 15,
  RT_STYLE: 16, RT_PREEDIT: 17, RT_COMMIT: 18, RT_CANCEL: 19,
  RT_MOVE: 20, FORM_SET: 21, FORM_SUBMIT: 22, TAB: 23,
  MODAL_OPEN: 24, MODAL_CLOSE: 25, ANIM_TICK: 26,
});

const DIR_CODE = {row: 0, col: 1};
const ALIGN_CODE = {start: 0, center: 1, end: 2, stretch: 3};
const JUSTIFY_CODE = {start: 0, center: 1, end: 2, 'space-between': 3};

function hexPair(hi, lo) {
  return (hi >>> 0).toString(16).padStart(8, '0') + (lo >>> 0).toString(16).padStart(8, '0');
}

class Arena {
  #api;
  #cursor;
  #end;

  constructor(api) {
    this.#api = api;
    this.#cursor = api.memory.buffer.byteLength;
    this.#end = this.#cursor;
  }

  ensure(bytes, align = 8) {
    const start = (this.#cursor + align - 1) & ~(align - 1);
    const need = start + bytes;
    if (need > this.#end) {
      const growPages = Math.ceil((need - this.#end) / PAGE);
      this.#api.memory.grow(growPages);
      this.#end = this.#api.memory.buffer.byteLength;
    }
    this.#cursor = need;
    return start;
  }

  reset(saved) {
    this.#cursor = saved;
  }

  mark() {
    return this.#cursor;
  }

  get buffer() {
    return this.#api.memory.buffer;
  }

  // Allocates a permanent u32 slice + wasm32 descriptor {ptr, len}.
  allocU32Slice(len) {
    const desc = this.ensure(8, 4);
    const data = this.ensure(len * 4, 4);
    new Uint32Array(this.buffer, desc, 2).set([data, len]);
    return {desc, data, len};
  }

  // Slime wasm32 represents [u8] slice elements as 4-byte u32 slots (matches generated ui_kit.mjs).
  allocU8Slice(len) {
    const desc = this.ensure(8, 4);
    const data = this.ensure(Math.max(1, len) * 4, 4);
    new Uint32Array(this.buffer, desc, 2).set([data, len]);
    return {desc, data, len};
  }

  tempU8(bytes) {
    const ptr = this.ensure(Math.max(1, bytes.length) * 4, 4);
    if (bytes.length > 0) {
      const view = new Uint32Array(this.buffer, ptr, bytes.length);
      for (let i = 0; i < bytes.length; i++) view[i] = bytes[i];
    }
    return {ptr, len: bytes.length};
  }

  tempU32(arr) {
    const ptr = this.ensure(Math.max(1, arr.length) * 4, 4);
    if (arr.length > 0) new Uint32Array(this.buffer, ptr, arr.length).set(arr);
    return {ptr, len: arr.length};
  }

  tempF32(arr) {
    const ptr = this.ensure(Math.max(1, arr.length) * 4, 4);
    if (arr.length > 0) new Float32Array(this.buffer, ptr, arr.length).set(arr);
    return {ptr, len: arr.length};
  }

  tempDesc(ptr, len) {
    const desc = this.ensure(8, 4);
    new Uint32Array(this.buffer, desc, 2).set([ptr, len]);
    return desc;
  }
}

export class UiKitCore {
  #api;
  #arena;

  static async create(wasmBytes) {
    const {instance} = await WebAssembly.instantiate(wasmBytes);
    return new UiKitCore(instance.exports);
  }

  constructor(api) {
    this.#api = api;
    this.#arena = new Arena(api);
  }

  get api() { return this.#api; }
  get memoryBytes() { return this.#api.memory.buffer.byteLength; }

  #withScratch(fn) {
    const m = this.#arena.mark();
    try { return fn(this.#arena); } finally { this.#arena.reset(m); }
  }

  fnvU32Hex(words) {
    return this.#withScratch(a => {
      const s = a.tempU32(words);
      const lo = this.#api.uikit_fnv_u32_lo(s.ptr, s.len) >>> 0;
      const hi = this.#api.uikit_fnv_u32_hi(s.ptr, s.len) >>> 0;
      return hexPair(hi, lo);
    });
  }

  fnvU8Hex(bytes) {
    return this.#withScratch(a => {
      const s = a.tempU8(bytes);
      const lo = this.#api.uikit_fnv_u8_lo(s.ptr, s.len) >>> 0;
      const hi = this.#api.uikit_fnv_u8_hi(s.ptr, s.len) >>> 0;
      return hexPair(hi, lo);
    });
  }

  virtualWindow(total, rowHeight, scrollY, viewportHeight, overscan = 1) {
    return this.#withScratch(a => {
      const out = a.allocU32Slice(2);
      const count = this.#api.uikit_virtual_window(total, rowHeight, scrollY, viewportHeight, overscan, out.desc) >>> 0;
      const view = new Uint32Array(a.buffer, out.data, 2);
      return {first: view[0] >>> 0, count};
    });
  }

  layoutBox(x, y, w, h, padT, padR, padB, padL, safeT, safeR, safeB, safeL, dpiScale = 1, rtl = false) {
    return this.#withScratch(a => {
      const out = a.tempF32(new Float32Array(8));
      const desc = a.tempDesc(out.ptr, 8);
      this.#api.uikit_layout_box(desc, x, y, w, h, padT, padR, padB, padL, safeT, safeR, safeB, safeL, dpiScale, rtl ? 1 : 0);
      const v = new Float32Array(a.buffer, out.ptr, 8);
      return {x: v[0], y: v[1], w: v[2], h: v[3], snappedX: v[4], snappedY: v[5], snappedW: v[6], snappedH: v[7]};
    });
  }

  layoutFlex(sizes, grows, mins, maxs, cx, cy, cw, ch, gap, dir = 'row', align = 'stretch', justify = 'start', rtl = false, dpiScale = 1) {
    const n = sizes.length;
    return this.#withScratch(a => {
      const sz = a.tempF32(sizes), gr = a.tempF32(grows), mn = a.tempF32(mins), mx = a.tempF32(maxs);
      const outPtr = a.ensure(Math.max(1, n * 4) * 4, 4);
      const outDesc = a.tempDesc(outPtr, n * 4);
      this.#api.uikit_layout_flex(
        sz.ptr, sz.len, gr.ptr, gr.len, mn.ptr, mn.len, mx.ptr, mx.len,
        outDesc, cx, cy, cw, ch, gap,
        DIR_CODE[dir] ?? 0, ALIGN_CODE[align] ?? 3, JUSTIFY_CODE[justify] ?? 0,
        rtl ? 1 : 0, dpiScale
      );
      const v = new Float32Array(a.buffer, outPtr, n * 4);
      return Array.from({length: n}, (_, i) => ({x: v[i * 4], y: v[i * 4 + 1], w: v[i * 4 + 2], h: v[i * 4 + 3]}));
    });
  }

  layoutGrid(count, cols, cx, cy, cw, rowH, colGap, rowGap, rtl = false, dpiScale = 1) {
    return this.#withScratch(a => {
      const outPtr = a.ensure(Math.max(1, count * 4) * 4, 4);
      const outDesc = a.tempDesc(outPtr, count * 4);
      this.#api.uikit_layout_grid(outDesc, count, cols, cx, cy, cw, rowH, colGap, rowGap, rtl ? 1 : 0, dpiScale);
      const v = new Float32Array(a.buffer, outPtr, count * 4);
      return Array.from({length: count}, (_, i) => ({x: v[i * 4], y: v[i * 4 + 1], w: v[i * 4 + 2], h: v[i * 4 + 3]}));
    });
  }

  hitTest(rects, px, py) {
    return this.#withScratch(a => {
      const flat = new Float32Array(rects.length * 4);
      rects.forEach((r, i) => { flat[i * 4] = r.x; flat[i * 4 + 1] = r.y; flat[i * 4 + 2] = r.w; flat[i * 4 + 3] = r.h; });
      const s = a.tempF32(flat);
      return this.#api.uikit_hit_test(s.ptr, s.len, rects.length, px, py) >>> 0;
    });
  }

  themeColor(themeId, tokenId) {
    return this.#api.uikit_theme_rgba(themeId, tokenId) >>> 0;
  }

  themeHex(themeId, tokenId) {
    const rgba = this.themeColor(themeId, tokenId);
    return '#' + ((rgba >>> 8) & 0xffffff).toString(16).padStart(6, '0');
  }

  validateInt(text, minVal, maxVal, required = true) {
    return this.#withScratch(a => {
      const s = a.tempU8(encoder.encode(String(text)));
      return this.#api.uikit_validate_int(s.ptr, s.len, minVal, maxVal, required ? 1 : 0) >>> 0;
    });
  }

  validateLength(text, minChars, maxChars) {
    return this.#withScratch(a => {
      const s = a.tempU8(encoder.encode(String(text)));
      return this.#api.uikit_validate_length(s.ptr, s.len, minChars, maxChars) >>> 0;
    });
  }

  validateEmail(text, required = true) {
    return this.#withScratch(a => {
      const s = a.tempU8(encoder.encode(String(text)));
      return this.#api.uikit_validate_email(s.ptr, s.len, required ? 1 : 0) >>> 0;
    });
  }

  validateSlug(text, required = true) {
    return this.#withScratch(a => {
      const s = a.tempU8(encoder.encode(String(text)));
      return this.#api.uikit_validate_slug(s.ptr, s.len, required ? 1 : 0) >>> 0;
    });
  }

  validateHexColor(text, required = true) {
    return this.#withScratch(a => {
      const s = a.tempU8(encoder.encode(String(text)));
      return this.#api.uikit_validate_hex_color(s.ptr, s.len, required ? 1 : 0) >>> 0;
    });
  }

  validateUrl(text, required = true) {
    return this.#withScratch(a => {
      const s = a.tempU8(encoder.encode(String(text)));
      return this.#api.uikit_validate_url(s.ptr, s.len, required ? 1 : 0) >>> 0;
    });
  }

  validateMatch(left, right) {
    return this.#withScratch(a => {
      const sa = a.tempU8(encoder.encode(String(left)));
      const sb = a.tempU8(encoder.encode(String(right)));
      return this.#api.uikit_validate_match(sa.ptr, sa.len, sb.ptr, sb.len) >>> 0;
    });
  }

  chartBars(values, width, height, pad = 8, rtl = false, activeIdx = 0xffffffff) {
    const n = values.length;
    return this.#withScratch(a => {
      const vs = a.tempF32(values);
      const outPtr = a.ensure(Math.max(1, n * 6) * 4, 4);
      const outDesc = a.tempDesc(outPtr, n * 6);
      const statsPtr = a.ensure(16, 4);
      const statsDesc = a.tempDesc(statsPtr, 4);
      this.#api.uikit_chart_bars(vs.ptr, vs.len, width, height, pad, rtl ? 1 : 0, activeIdx >>> 0, outDesc, statsDesc);
      const v = new Float32Array(a.buffer, outPtr, n * 6);
      const s = new Float32Array(a.buffer, statsPtr, 4);
      return {
        rects: Array.from({length: n}, (_, i) => ({
          x: v[i * 6], y: v[i * 6 + 1], w: v[i * 6 + 2], h: v[i * 6 + 3], value: v[i * 6 + 4], flags: v[i * 6 + 5],
        })),
        stats: {min: s[0], max: s[1], sum: s[2], mean: s[3]},
      };
    });
  }

  chartLine(values, width, height, pad = 8) {
    const n = values.length;
    return this.#withScratch(a => {
      const vs = a.tempF32(values);
      const outPtr = a.ensure(Math.max(1, n * 2) * 4, 4);
      const outDesc = a.tempDesc(outPtr, n * 2);
      this.#api.uikit_chart_line(vs.ptr, vs.len, width, height, pad, outDesc);
      const v = new Float32Array(a.buffer, outPtr, n * 2);
      return Array.from({length: n}, (_, i) => ({x: v[i * 2], y: v[i * 2 + 1]}));
    });
  }

  chartHistogram(values, bins, minVal, maxVal) {
    return this.#withScratch(a => {
      const vs = a.tempF32(values);
      const out = a.allocU32Slice(bins);
      this.#api.uikit_chart_histogram(vs.ptr, vs.len, bins, minVal, maxVal, out.desc);
      return Array.from(new Uint32Array(a.buffer, out.data, bins));
    });
  }

  chartArcs(values) {
    const n = values.length;
    return this.#withScratch(a => {
      const vs = a.tempF32(values);
      const outPtr = a.ensure(Math.max(1, n * 2) * 4, 4);
      const outDesc = a.tempDesc(outPtr, n * 2);
      this.#api.uikit_chart_arcs(vs.ptr, vs.len, outDesc);
      const v = new Float32Array(a.buffer, outPtr, n * 2);
      return Array.from({length: n}, (_, i) => ({start: v[i * 2], sweep: v[i * 2 + 1]}));
    });
  }

  springStep(pos, vel, target, stiffness, damping, dtUs, reducedMotion = false) {
    return this.#withScratch(a => {
      const outPtr = a.ensure(12, 4);
      const outDesc = a.tempDesc(outPtr, 3);
      this.#api.uikit_spring_step(pos, vel, target, stiffness, damping, dtUs, reducedMotion ? 1 : 0, outDesc);
      const v = new Float32Array(a.buffer, outPtr, 3);
      return {pos: v[0], vel: v[1], settled: v[2] >= 0.5};
    });
  }

  easeOutCubic(t) { return this.#api.uikit_ease_out_cubic(t); }
  easeInOutCubic(t) { return this.#api.uikit_ease_in_out_cubic(t); }

  searchRecords(records, needle, fuzzy = false, maxResults = records.length) {
    return this.#withScratch(a => {
      const encoded = records.map(r => encoder.encode(r));
      const offsets = new Uint32Array(records.length + 1);
      let totalBytes = 0;
      for (let i = 0; i < encoded.length; i++) {
        offsets[i] = totalBytes;
        totalBytes += encoded[i].length;
      }
      offsets[encoded.length] = totalBytes;
      const packed = new Uint8Array(totalBytes);
      for (let i = 0; i < encoded.length; i++) packed.set(encoded[i], offsets[i]);
      const h = a.tempU8(packed), o = a.tempU32(offsets), nd = a.tempU8(encoder.encode(needle));
      const out = a.allocU32Slice(Math.max(1, maxResults));
      const count = this.#api.uikit_search_packed(h.ptr, h.len, o.ptr, o.len, records.length, nd.ptr, nd.len, fuzzy ? 1 : 0, out.desc) >>> 0;
      return Array.from(new Uint32Array(a.buffer, out.data, count));
    });
  }

  createWidgets(capacity) {
    const words = this.#api.uikit_widgets_words(capacity) >>> 0;
    const slice = this.#arena.allocU32Slice(words);
    if (!this.#api.uikit_widgets_init(slice.desc, capacity)) throw new Error('Failed to init widget tree');
    const api = this.#api;
    const arena = this.#arena;
    const view = () => new Uint32Array(arena.buffer, slice.data, slice.len);
    return {
      setNode(index, {id, parent = 0, role, flags = 0, value = 0, min = 0, max = 0, tab = 0}) {
        if (!api.uikit_widgets_set(slice.desc, index, id, parent, role, flags, value, min, max, tab)) {
          throw new RangeError('Invalid widget index');
        }
      },
      setPos(index, posinset, setsize, errorCode = 0) {
        return api.uikit_widgets_set_pos(slice.desc, index, posinset, setsize, errorCode) === 1;
      },
      setFocus(id) { return api.uikit_widgets_set_focus(slice.desc, id) === 1; },
      tabNext(reverse = false) { return api.uikit_widgets_tab(slice.desc, reverse ? 1 : 0) >>> 0; },
      escapeModal() { return api.uikit_widgets_escape_modal(slice.desc) >>> 0; },
      validate() { return api.uikit_widgets_validate(slice.data, slice.len) === 1; },
      get focusedId() { return api.uikit_widgets_get(slice.data, slice.len, 0xffffffff, 3) >>> 0; },
      get activeModalId() { return api.uikit_widgets_get(slice.data, slice.len, 0xffffffff, 5) >>> 0; },
      get count() { return api.uikit_widgets_get(slice.data, slice.len, 0xffffffff, 2) >>> 0; },
      nodeField(index, field) { return api.uikit_widgets_get(slice.data, slice.len, index, field) >>> 0; },
      save() { return view().slice(); },
      restore(snapshot) {
        if (!(snapshot instanceof Uint32Array) || snapshot.length !== slice.len) {
          throw new Error('Invalid widget snapshot length');
        }
        const prev = view().slice();
        view().set(snapshot);
        if (!api.uikit_widgets_validate(slice.data, slice.len)) {
          view().set(prev);
          throw new Error('Invalid widget snapshot');
        }
      },
    };
  }

  createRichText(textCap = 8192, maxSpans = 64, maxUndo = 32) {
    const metaWords = this.#api.uikit_rt_meta_words(textCap, maxSpans, maxUndo) >>> 0;
    const textSlice = this.#arena.allocU8Slice(textCap);
    const metaSlice = this.#arena.allocU32Slice(metaWords);
    if (!this.#api.uikit_rt_init(textSlice.desc, metaSlice.desc, maxSpans, maxUndo)) {
      throw new Error('Failed to init rich text buffer');
    }
    const api = this.#api;
    const arena = this.#arena;
    const core = this;
    let preeditString = '';
    const get = field => api.uikit_rt_get(metaSlice.data, metaSlice.len, field) >>> 0;
    const textBytes = () => {
      const n = get(0);
      const slots = new Uint32Array(arena.buffer, textSlice.data, n);
      const out = new Uint8Array(n);
      for (let i = 0; i < n; i++) out[i] = slots[i] & 0xff;
      return out;
    };
    const committed = () => decoder.decode(textBytes());
    return {
      get committedText() { return committed(); },
      get text() { return committed(); },
      get displayText() {
        const base = committed();
        if (!preeditString) return base;
        const a = get(2), b = get(1), lo = Math.min(a, b), hi = Math.max(a, b);
        const raw = textBytes();
        return decoder.decode(raw.subarray(0, lo)) + preeditString + decoder.decode(raw.subarray(hi));
      },
      get cursor() { return get(1); },
      get anchor() { return get(2); },
      get preeditLen() { return get(3); },
      get preeditCursor() { return get(4); },
      get spanCount() { return get(5); },
      get undoDepth() { return get(6); },
      get redoDepth() { return get(7); },
      get direction() { return api.uikit_rt_dir(textSlice.data, textSlice.len, metaSlice.data, metaSlice.len) === 1 ? 'rtl' : 'ltr'; },
      get wordCount() { return api.uikit_rt_word_count(textSlice.data, textSlice.len, metaSlice.data, metaSlice.len) >>> 0; },
      get spans() {
        const n = get(5);
        return Array.from({length: n}, (_, i) => ({
          start: api.uikit_rt_span_get(metaSlice.data, metaSlice.len, i, 0) >>> 0,
          end: api.uikit_rt_span_get(metaSlice.data, metaSlice.len, i, 1) >>> 0,
          flags: api.uikit_rt_span_get(metaSlice.data, metaSlice.len, i, 2) >>> 0,
          linkId: api.uikit_rt_span_get(metaSlice.data, metaSlice.len, i, 3) >>> 0,
        }));
      },
      insert(str) {
        return core.#withScratch(a => {
          const b = a.tempU8(encoder.encode(str));
          const ok = api.uikit_rt_insert(textSlice.desc, metaSlice.desc, b.ptr, b.len) === 1;
          if (ok) preeditString = '';
          return ok;
        });
      },
      deleteSelection() {
        const ok = api.uikit_rt_delete_selection(textSlice.desc, metaSlice.desc) === 1;
        if (ok) preeditString = '';
        return ok;
      },
      backspace() {
        const ok = api.uikit_rt_backspace(textSlice.desc, metaSlice.desc) === 1;
        if (ok) preeditString = '';
        return ok;
      },
      deleteForward() {
        const ok = api.uikit_rt_delete_forward(textSlice.desc, metaSlice.desc) === 1;
        if (ok) preeditString = '';
        return ok;
      },
      move(op, extend = false) { return api.uikit_rt_move(textSlice.data, textSlice.len, metaSlice.desc, op, extend ? 1 : 0) === 1; },
      moveCursorTo(pos, extend = false) { return api.uikit_rt_set_cursor(textSlice.data, textSlice.len, metaSlice.desc, pos, extend ? 1 : 0) === 1; },
      setPreedit(str, cursorBytes = encoder.encode(str).length) {
        const ok = api.uikit_rt_set_preedit(metaSlice.desc, encoder.encode(str).length, cursorBytes) === 1;
        if (ok) preeditString = str;
        return ok;
      },
      cancelPreedit() {
        const ok = api.uikit_rt_cancel_preedit(metaSlice.desc) === 1;
        if (ok || get(3) === 0) preeditString = '';
        return ok;
      },
      commitPreedit(str) {
        return core.#withScratch(a => {
          const b = a.tempU8(encoder.encode(str));
          const ok = api.uikit_rt_commit_preedit(textSlice.desc, metaSlice.desc, b.ptr, b.len) === 1;
          if (ok) preeditString = '';
          return ok;
        });
      },
      toggleStyle(start, end, flag, linkId = 0) {
        return api.uikit_rt_toggle_style(metaSlice.desc, start, end, flag, linkId) === 1;
      },
      undo() {
        const ok = api.uikit_rt_undo(textSlice.desc, metaSlice.desc) === 1;
        if (ok) preeditString = '';
        return ok;
      },
      redo() {
        const ok = api.uikit_rt_redo(textSlice.desc, metaSlice.desc) === 1;
        if (ok) preeditString = '';
        return ok;
      },
      find(needle, fromPos = 0) {
        return core.#withScratch(a => {
          const b = a.tempU8(encoder.encode(needle));
          const hit = api.uikit_rt_find(textSlice.data, textSlice.len, metaSlice.data, metaSlice.len, b.ptr, b.len, fromPos) >>> 0;
          return hit === 0 ? -1 : hit - 1;
        });
      },
      validate() { return api.uikit_rt_validate(textSlice.data, textSlice.len, metaSlice.data, metaSlice.len) === 1; },
      save() {
        return {
          text: new Uint32Array(arena.buffer, textSlice.data, textSlice.len).slice(),
          meta: new Uint32Array(arena.buffer, metaSlice.data, metaSlice.len).slice(),
        };
      },
      restore(snap) {
        const prev = this.save();
        new Uint32Array(arena.buffer, textSlice.data, textSlice.len).set(snap.text);
        new Uint32Array(arena.buffer, metaSlice.data, metaSlice.len).set(snap.meta);
        if (!this.validate()) {
          new Uint32Array(arena.buffer, textSlice.data, textSlice.len).set(prev.text);
          new Uint32Array(arena.buffer, metaSlice.data, metaSlice.len).set(prev.meta);
          throw new Error('Invalid rich text snapshot');
        }
        preeditString = '';
      },
    };
  }

  createReplay(appId, maxEvents = 512, initLo = 0, initHi = 0) {
    const words = this.#api.uikit_replay_words(maxEvents) >>> 0;
    const slice = this.#arena.allocU32Slice(words);
    if (!this.#api.uikit_replay_init(slice.desc, appId >>> 0, maxEvents >>> 0, initLo >>> 0, initHi >>> 0)) {
      throw new Error('Failed to init replay journal');
    }
    const api = this.#api;
    const arena = this.#arena;
    const core = this;
    const view = () => new Uint32Array(arena.buffer, slice.data, slice.len);
    const get = f => api.uikit_replay_get(slice.data, slice.len, f) >>> 0;
    return {
      push(tickMs, kind, targetId = 0, a = 0, b = 0, c = 0, auxFlags = 0) {
        if (!api.uikit_replay_push(slice.desc, tickMs >>> 0, kind >>> 0, targetId >>> 0, a >>> 0, b >>> 0, c >>> 0, auxFlags >>> 0)) {
          throw new Error('Replay journal full or invalid');
        }
      },
      validate() { return api.uikit_replay_validate(slice.data, slice.len) === 1; },
      get appId() { return get(0); },
      get eventCount() { return get(2); },
      get hashLo() { return get(5); },
      get hashHi() { return get(6); },
      get checksumHex() { return hexPair(get(6), get(5)); },
      event(index) {
        return {
          tickMs: api.uikit_replay_event(slice.data, slice.len, index, 0) >>> 0,
          kind: api.uikit_replay_event(slice.data, slice.len, index, 1) >>> 0,
          targetId: api.uikit_replay_event(slice.data, slice.len, index, 2) >>> 0,
          a: api.uikit_replay_event(slice.data, slice.len, index, 3) >>> 0,
          b: api.uikit_replay_event(slice.data, slice.len, index, 4) >>> 0,
          c: api.uikit_replay_event(slice.data, slice.len, index, 5) >>> 0,
          auxFlags: api.uikit_replay_event(slice.data, slice.len, index, 6) >>> 0,
        };
      },
      events() {
        return Array.from({length: get(2)}, (_, i) => this.event(i));
      },
      save() { return view().slice(); },
      load(snapshot) {
        if (!(snapshot instanceof Uint32Array) || snapshot.length !== slice.len) {
          throw new RangeError('Wrong replay journal size');
        }
        const prev = view().slice();
        view().set(snapshot);
        if (!this.validate()) {
          view().set(prev);
          throw new Error('Invalid or tampered replay journal');
        }
      },
      compare(other) {
        const otherBuf = other.save();
        return core.#withScratch(a => {
          const s = a.tempU32(otherBuf);
          return api.uikit_replay_compare(slice.data, slice.len, s.ptr, s.len) >>> 0;
        });
      },
    };
  }
}
