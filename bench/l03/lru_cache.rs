// Matched Rust comparator for bench/l03/lru_cache.slime (zero unsafe).
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct LruEntry {
    key: i32,
    val: i32,
    prev: i32,
    next: i32,
}

struct LruCache {
    cap: usize,
    entries: Vec<LruEntry>,
    index: HashMap<i32, i32>,
    head: i32,
    tail: i32,
}

impl LruCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: Vec::with_capacity(cap),
            index: HashMap::with_capacity(cap * 2),
            head: -1,
            tail: -1,
        }
    }
    fn detach(&mut self, id: i32) {
        let p = self.entries[id as usize].prev;
        let n = self.entries[id as usize].next;
        if p >= 0 { self.entries[p as usize].next = n; } else { self.head = n; }
        if n >= 0 { self.entries[n as usize].prev = p; } else { self.tail = p; }
        self.entries[id as usize].prev = -1;
        self.entries[id as usize].next = -1;
    }
    fn push_front(&mut self, id: i32) {
        self.entries[id as usize].prev = -1;
        self.entries[id as usize].next = self.head;
        if self.head >= 0 { self.entries[self.head as usize].prev = id; } else { self.tail = id; }
        self.head = id;
    }
    fn get(&mut self, key: i32) -> i32 {
        if let Some(&id) = self.index.get(&key) {
            if id != self.head {
                self.detach(id);
                self.push_front(id);
            }
            self.entries[id as usize].val
        } else {
            -1
        }
    }
    fn put(&mut self, key: i32, val: i32) {
        if let Some(&id) = self.index.get(&key) {
            self.entries[id as usize].val = val;
            if id != self.head {
                self.detach(id);
                self.push_front(id);
            }
            return;
        }
        if self.entries.len() < self.cap {
            let id = self.entries.len() as i32;
            self.entries.push(LruEntry { key, val, prev: -1, next: -1 });
            self.push_front(id);
            self.index.insert(key, id);
        } else {
            let victim = self.tail;
            let old_key = self.entries[victim as usize].key;
            self.index.remove(&old_key);
            self.detach(victim);
            self.entries[victim as usize].key = key;
            self.entries[victim as usize].val = val;
            self.push_front(victim);
            self.index.insert(key, victim);
        }
    }
}

fn main() {
    let mut cache = LruCache::new(1024);
    let mut x: u32 = 2463534242;
    let mut sum: i64 = 0;
    for i in 0..200000i32 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let k = (x % 2048) as i32;
        if i % 3 == 0 {
            cache.put(k, i);
        } else {
            sum += cache.get(k) as i64;
        }
    }
    println!("{sum}");
}
