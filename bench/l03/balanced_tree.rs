// Matched Rust comparator for bench/l03/balanced_tree.slime (zero unsafe).

#[derive(Clone, Copy)]
struct AvlNode {
    key: i32,
    height: i32,
    left: i32,
    right: i32,
    _alive: bool,
}

struct AvlTree {
    nodes: Vec<AvlNode>,
    free: Vec<i32>,
    root: i32,
}

impl AvlTree {
    fn new(cap: usize) -> Self {
        Self { nodes: Vec::with_capacity(cap), free: Vec::new(), root: -1 }
    }
    fn alloc(&mut self, key: i32) -> i32 {
        let node = AvlNode { key, height: 1, left: -1, right: -1, _alive: true };
        if let Some(idx) = self.free.pop() {
            self.nodes[idx as usize] = node;
            idx
        } else {
            let idx = self.nodes.len() as i32;
            self.nodes.push(node);
            idx
        }
    }
    fn height(&self, id: i32) -> i32 {
        if id < 0 { 0 } else { self.nodes[id as usize].height }
    }
    fn update_height(&mut self, id: i32) {
        let l = self.nodes[id as usize].left;
        let r = self.nodes[id as usize].right;
        let hl = self.height(l);
        let hr = self.height(r);
        self.nodes[id as usize].height = 1 + hl.max(hr);
    }
    fn balance_factor(&self, id: i32) -> i32 {
        if id < 0 { 0 } else {
            self.height(self.nodes[id as usize].left) - self.height(self.nodes[id as usize].right)
        }
    }
    fn rot_right(&mut self, y: i32) -> i32 {
        let x = self.nodes[y as usize].left;
        let t2 = self.nodes[x as usize].right;
        self.nodes[x as usize].right = y;
        self.nodes[y as usize].left = t2;
        self.update_height(y);
        self.update_height(x);
        x
    }
    fn rot_left(&mut self, x: i32) -> i32 {
        let y = self.nodes[x as usize].right;
        let t2 = self.nodes[y as usize].left;
        self.nodes[y as usize].left = x;
        self.nodes[x as usize].right = t2;
        self.update_height(x);
        self.update_height(y);
        y
    }
    fn rebalance(&mut self, id: i32) -> i32 {
        self.update_height(id);
        let bf = self.balance_factor(id);
        if bf > 1 {
            let l = self.nodes[id as usize].left;
            if self.balance_factor(l) < 0 {
                let nl = self.rot_left(l);
                self.nodes[id as usize].left = nl;
            }
            return self.rot_right(id);
        }
        if bf < -1 {
            let r = self.nodes[id as usize].right;
            if self.balance_factor(r) > 0 {
                let nr = self.rot_right(r);
                self.nodes[id as usize].right = nr;
            }
            return self.rot_left(id);
        }
        id
    }
    fn insert(&mut self, key: i32) {
        let mut path = Vec::with_capacity(64);
        let mut cur = self.root;
        if cur < 0 {
            self.root = self.alloc(key);
            return;
        }
        while cur >= 0 {
            path.push(cur);
            let ck = self.nodes[cur as usize].key;
            if key < ck {
                let l = self.nodes[cur as usize].left;
                if l < 0 {
                    let n = self.alloc(key);
                    self.nodes[cur as usize].left = n;
                    break;
                }
                cur = l;
            } else if key > ck {
                let r = self.nodes[cur as usize].right;
                if r < 0 {
                    let n = self.alloc(key);
                    self.nodes[cur as usize].right = n;
                    break;
                }
                cur = r;
            } else {
                return;
            }
        }
        let mut child = -1;
        let mut prev = -1;
        while let Some(id) = path.pop() {
            if prev >= 0 {
                if self.nodes[id as usize].left == prev {
                    self.nodes[id as usize].left = child;
                } else {
                    self.nodes[id as usize].right = child;
                }
            }
            prev = id;
            child = self.rebalance(id);
        }
        self.root = child;
    }
    fn contains(&self, key: i32) -> bool {
        let mut cur = self.root;
        while cur >= 0 {
            let ck = self.nodes[cur as usize].key;
            if key == ck {
                return true;
            }
            cur = if key < ck {
                self.nodes[cur as usize].left
            } else {
                self.nodes[cur as usize].right
            };
        }
        false
    }
}

fn main() {
    let mut tree = AvlTree::new(50000);
    let mut x: u32 = 123456789;
    for _ in 0..50000 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        tree.insert((x % 100000) as i32);
    }
    let mut hits = 0;
    for j in 0..50000 {
        if tree.contains(j * 2) {
            hits += 1;
        }
    }
    println!("{}", tree.height(tree.root));
    println!("{hits}");
}
