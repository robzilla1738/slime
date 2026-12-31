// Use a private instance and reserve contiguous pages beyond its static data.
// The wasm32 slice descriptor is {byte offset, element count}. No copies on reads.
function word(value) {
  return Number.isSafeInteger(value) && value >= 0 && value <= 0xffffffff;
}

export class Ledger {
  #api;
  #descriptor;
  #state;

  static async create(bytes, size) {
    const {instance} = await WebAssembly.instantiate(bytes);
    return new Ledger(instance.exports, size);
  }

  constructor(api, size) {
    const words = word(size) && api.ui_words(size);
    if (!words) throw new RangeError('Expected 1 to 1,000,000 rows');
    const page = 65536;
    const ptr = api.memory.grow(Math.ceil((8 + words * 4) / page)) * page;
    new Uint32Array(api.memory.buffer, ptr, 2).set([ptr + 8, words]);
    this.#api = api;
    this.#descriptor = ptr;
    this.#state = new Uint32Array(api.memory.buffer, ptr + 8, words);
    if (!api.ui_init(ptr, size)) throw new Error('Could not initialize ledger');
  }

  #get(field, index = 0) {
    return this.#api.ui_get(this.#state.byteOffset, this.#state.length, field, index) >>> 0;
  }

  #send(message, a = 0, b = 0) {
    return word(a) && word(b) && this.#api.ui_send(this.#descriptor, message, a, b) === 1;
  }

  get count() { return this.#get(1); }
  get selected() { return this.#get(2); }
  get canUndo() { return this.#get(5) !== 0; }
  get canRedo() { return this.#get(6) !== 0; }
  get query() { return this.#get(7); }
  get group() { return this.#get(8); }
  get memoryBytes() { return this.#api.memory.buffer.byteLength; }
  value(id) {
    if (!word(id) || id < 1 || id > this.#state[1]) throw new RangeError('Invalid item');
    return this.#get(4, id);
  }

  page(first, capacity) {
    if (!word(first) || !word(capacity)) throw new RangeError('Invalid viewport');
    const length = Math.min(capacity, this.#get(9, first));
    return Array.from({length}, (_, offset) => {
      const index = first + offset;
      const id = this.#get(3, index);
      return {index, id, value: this.value(id)};
    });
  }

  search(id, group) { return this.#send(1, id, group); }
  select(index) { return this.#send(2, index); }
  edit(value) { return this.#send(3, value); }
  undo() { return this.#send(4); }
  redo() { return this.#send(5); }
  save() { return this.#state.slice(); }

  restore(snapshot) {
    if (!(snapshot instanceof Uint32Array) || snapshot.length !== this.#state.length) {
      throw new RangeError('Wrong ledger size');
    }
    const previous = this.save();
    this.#state.set(snapshot);
    if (!this.#api.ui_validate(this.#state.byteOffset, this.#state.length)) {
      this.#state.set(previous);
      throw new Error('Invalid ledger');
    }
  }
}
