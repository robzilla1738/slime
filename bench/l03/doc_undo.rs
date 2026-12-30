// Matched Rust comparator for bench/l03/doc_undo.slime (zero unsafe).

#[derive(Clone, Copy)]
struct DocNode {
    gen: u32,
    _parent: i32,
    first_child: i32,
    _next_sibling: i32,
    text_hash: u32,
    style: i32,
    alive: bool,
}

#[derive(Clone, Copy)]
struct DocHandle {
    idx: u32,
    gen: u32,
}

#[derive(Clone, Copy)]
struct UndoEntry {
    target: DocHandle,
    old_style: i32,
    new_style: i32,
    old_hash: u32,
    new_hash: u32,
}

struct Document {
    nodes: Vec<DocNode>,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
}

impl Document {
    fn new(cap: usize) -> Self {
        let mut nodes = Vec::with_capacity(cap);
        nodes.push(DocNode {
            gen: 1,
            _parent: -1,
            first_child: -1,
            _next_sibling: -1,
            text_hash: 0,
            style: 0,
            alive: true,
        });
        Self { nodes, undo: Vec::with_capacity(cap), redo: Vec::with_capacity(cap) }
    }
    fn add_child(&mut self, parent: DocHandle, style: i32, text_hash: u32) -> DocHandle {
        let pid = parent.idx as usize;
        assert!(self.nodes[pid].alive && self.nodes[pid].gen == parent.gen);
        let idx = self.nodes.len() as u32;
        let prev = self.nodes[pid].first_child;
        self.nodes.push(DocNode {
            gen: 1,
            _parent: parent.idx as i32,
            first_child: -1,
            _next_sibling: prev,
            text_hash,
            style,
            alive: true,
        });
        self.nodes[pid].first_child = idx as i32;
        DocHandle { idx, gen: 1 }
    }
    fn edit_in_place(&mut self, target: DocHandle, new_style: i32, new_hash: u32) {
        let i = target.idx as usize;
        assert!(self.nodes[i].alive && self.nodes[i].gen == target.gen);
        let old_style = self.nodes[i].style;
        let old_hash = self.nodes[i].text_hash;
        self.nodes[i].style = new_style;
        self.nodes[i].text_hash = new_hash;
        self.undo.push(UndoEntry { target, old_style, new_style, old_hash, new_hash });
        self.redo.clear();
    }
    fn undo_one(&mut self) -> bool {
        if let Some(e) = self.undo.pop() {
            let i = e.target.idx as usize;
            if self.nodes[i].alive && self.nodes[i].gen == e.target.gen {
                self.nodes[i].style = e.old_style;
                self.nodes[i].text_hash = e.old_hash;
                self.redo.push(e);
                return true;
            }
        }
        false
    }
    fn redo_one(&mut self) -> bool {
        if let Some(e) = self.redo.pop() {
            let i = e.target.idx as usize;
            if self.nodes[i].alive && self.nodes[i].gen == e.target.gen {
                self.nodes[i].style = e.new_style;
                self.nodes[i].text_hash = e.new_hash;
                self.undo.push(e);
                return true;
            }
        }
        false
    }
    fn checksum(&self) -> u64 {
        let mut sum: u64 = 0;
        for n in &self.nodes {
            if n.alive {
                sum = sum.wrapping_add(n.style as u64).wrapping_add(n.text_hash as u64);
            }
        }
        sum
    }
}

fn main() {
    let mut doc = Document::new(4096);
    let root = DocHandle { idx: 0, gen: 1 };
    let mut handles = Vec::with_capacity(2048);
    for i in 0..2048i32 {
        let parent = if i < 16 { root } else { handles[(i - 16) as usize % 16] };
        handles.push(doc.add_child(parent, i, (i as u32).wrapping_mul(2654435761)));
    }
    for step in 0..50000i32 {
        let h = handles[(step * 13) as usize % handles.len()];
        doc.edit_in_place(h, step, (step as u32) ^ 0x9e3779b9);
        if step % 5 == 0 {
            let _ = doc.undo_one();
        }
        if step % 11 == 0 {
            let _ = doc.redo_one();
        }
    }
    let mut undone = 0;
    while undone < 500 && doc.undo_one() {
        undone += 1;
    }
    println!("{}", doc.checksum());
    println!("{undone}");
}
