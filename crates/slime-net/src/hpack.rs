//! RFC 7541 HPACK header compression with exact Appendix A static table, FIFO dynamic
//! table eviction, integer prefix coding, and Appendix B canonical Huffman codec.

use std::collections::VecDeque;
use std::fmt;

use crate::hpack_tables::{HUFFMAN_TABLE, STATIC_TABLE};

/// Per-entry dynamic table overhead defined by RFC 7541 §4.1.
const ENTRY_OVERHEAD: usize = 32;

/// Maximum Huffman trie nodes (257 leaves + <= 256 internal nodes; generous upper bound).
const EOS_SYMBOL: u16 = 256;

/// Errors returned while decoding HPACK header blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HpackError {
    /// Referenced static/dynamic table index is zero or out of range.
    InvalidIndex(usize),
    /// Prefix integer overflowed `usize` or exceeded shift limit.
    IntegerOverflow,
    /// Input ended before completing an integer, string, or header field.
    Truncated,
    /// Huffman bitstream violated RFC 7541 §5.2 rules (EOS symbol or invalid padding).
    Huffman(&'static str),
    /// Dynamic table size update exceeded `SETTINGS_HEADER_TABLE_SIZE`.
    TableSizeExceeded {
        /// Requested dynamic table size.
        requested: usize,
        /// Configured protocol maximum.
        limit: usize,
    },
    /// Dynamic table size update appeared after a header field in a block.
    DynamicTableSizeUpdateOrder,
    /// Decoded header name or value was not valid UTF-8.
    InvalidUtf8,
}

impl fmt::Display for HpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIndex(idx) => write!(f, "invalid HPACK table index {idx}"),
            Self::IntegerOverflow => write!(f, "HPACK integer overflow"),
            Self::Truncated => write!(f, "truncated HPACK block"),
            Self::Huffman(msg) => write!(f, "HPACK Huffman error: {msg}"),
            Self::TableSizeExceeded { requested, limit } => write!(
                f,
                "HPACK dynamic table size {requested} exceeds limit {limit}"
            ),
            Self::DynamicTableSizeUpdateOrder => {
                write!(f, "HPACK dynamic table size update after header field")
            }
            Self::InvalidUtf8 => write!(f, "HPACK header field is not valid UTF-8"),
        }
    }
}

impl std::error::Error for HpackError {}

#[derive(Clone, Debug)]
struct DynamicTable {
    entries: VecDeque<(String, String)>,
    size: usize,
    max_size: usize,
    protocol_max: usize,
}

impl DynamicTable {
    fn new(max_size: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            size: 0,
            max_size,
            protocol_max: max_size,
        }
    }

    fn entry_size(name: &str, value: &str) -> usize {
        ENTRY_OVERHEAD
            .saturating_add(name.len())
            .saturating_add(value.len())
    }

    fn insert(&mut self, name: String, value: String) {
        let sz = Self::entry_size(&name, &value);
        if sz > self.max_size {
            self.entries.clear();
            self.size = 0;
            return;
        }
        while self.size.saturating_add(sz) > self.max_size {
            if let Some((old_n, old_v)) = self.entries.pop_back() {
                self.size -= Self::entry_size(&old_n, &old_v);
            } else {
                break;
            }
        }
        self.entries.push_front((name, value));
        self.size += sz;
    }

    fn set_max_size(&mut self, new_max: usize) {
        self.max_size = new_max;
        while self.size > self.max_size {
            if let Some((old_n, old_v)) = self.entries.pop_back() {
                self.size -= Self::entry_size(&old_n, &old_v);
            } else {
                break;
            }
        }
    }

    fn get(&self, index_1based: usize) -> Result<(&str, &str), HpackError> {
        if index_1based == 0 {
            return Err(HpackError::InvalidIndex(0));
        }
        if index_1based <= STATIC_TABLE.len() {
            return Ok(STATIC_TABLE[index_1based - 1]);
        }
        let dyn_idx = index_1based - STATIC_TABLE.len() - 1;
        self.entries
            .get(dyn_idx)
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .ok_or(HpackError::InvalidIndex(index_1based))
    }

    fn find_exact(&self, name: &str, value: &str) -> Option<usize> {
        if let Some(pos) = STATIC_TABLE
            .iter()
            .position(|&(n, v)| n == name && v == value)
        {
            return Some(pos + 1);
        }
        self.entries
            .iter()
            .position(|(n, v)| n == name && v == value)
            .map(|pos| STATIC_TABLE.len() + 1 + pos)
    }

    fn find_name(&self, name: &str) -> Option<usize> {
        if let Some(pos) = STATIC_TABLE.iter().position(|&(n, _)| n == name) {
            return Some(pos + 1);
        }
        self.entries
            .iter()
            .position(|(n, _)| n == name)
            .map(|pos| STATIC_TABLE.len() + 1 + pos)
    }
}

/// Binary Huffman decoding trie node built from RFC 7541 Appendix B.
#[derive(Clone, Copy, Debug)]
struct TrieNode {
    children: [u16; 2],
    symbol: Option<u16>,
}

impl TrieNode {
    const EMPTY: Self = Self {
        children: [0, 0],
        symbol: None,
    };
}

fn build_huffman_trie() -> Vec<TrieNode> {
    let mut nodes = vec![TrieNode::EMPTY];
    for (sym, &(code, bit_len)) in HUFFMAN_TABLE.iter().enumerate() {
        let mut cur = 0usize;
        for shift in (0..bit_len).rev() {
            let bit = ((code >> shift) & 1) as usize;
            let next = nodes[cur].children[bit] as usize;
            if next == 0 {
                let idx = nodes.len();
                nodes.push(TrieNode::EMPTY);
                nodes[cur].children[bit] = idx as u16;
                cur = idx;
            } else {
                cur = next;
            }
        }
        nodes[cur].symbol = Some(sym as u16);
    }
    nodes
}

/// Encode an integer using RFC 7541 §5.1 `N`-bit prefix format.
pub fn encode_int(out: &mut Vec<u8>, prefix_bits: u8, prefix_mask: u8, mut value: usize) {
    let max_prefix = (1usize << prefix_bits) - 1;
    if value < max_prefix {
        out.push(prefix_mask | (value as u8));
        return;
    }
    out.push(prefix_mask | (max_prefix as u8));
    value -= max_prefix;
    while value >= 128 {
        out.push(((value & 0x7f) as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Decode an integer using RFC 7541 §5.1 `N`-bit prefix format.
pub fn decode_int(buf: &[u8], pos: &mut usize, prefix_bits: u8) -> Result<usize, HpackError> {
    let Some(&first) = buf.get(*pos) else {
        return Err(HpackError::Truncated);
    };
    *pos += 1;
    let max_prefix = (1usize << prefix_bits) - 1;
    let mut value = usize::from(first) & max_prefix;
    if value < max_prefix {
        return Ok(value);
    }
    let mut shift = 0u32;
    loop {
        let Some(&b) = buf.get(*pos) else {
            return Err(HpackError::Truncated);
        };
        *pos += 1;
        if shift >= usize::BITS {
            return Err(HpackError::IntegerOverflow);
        }
        let add = usize::from(b & 0x7f)
            .checked_shl(shift)
            .ok_or(HpackError::IntegerOverflow)?;
        if usize::from(b & 0x7f) != (add >> shift) {
            return Err(HpackError::IntegerOverflow);
        }
        value = value.checked_add(add).ok_or(HpackError::IntegerOverflow)?;
        if (b & 0x80) == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

/// Encode bytes with RFC 7541 Appendix B canonical Huffman coding (EOS 1-bit padding).
pub fn huffman_encode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut acc: u64 = 0;
    let mut bits: u8 = 0;
    for &byte in input {
        let (code, bit_len) = HUFFMAN_TABLE[usize::from(byte)];
        acc = (acc << bit_len) | u64::from(code);
        bits += bit_len;
        while bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
        acc &= (1u64 << bits) - 1;
    }
    if bits > 0 {
        let pad = 8 - bits;
        let last = ((acc << pad) | ((1u64 << pad) - 1)) as u8;
        out.push(last);
    }
    out
}

fn huffman_decode_with_trie(input: &[u8], trie: &[TrieNode]) -> Result<Vec<u8>, HpackError> {
    let mut out = Vec::with_capacity(input.len() * 2);
    let mut cur = 0usize;
    let mut bits_since_sym = 0u8;
    let mut all_ones = true;

    for &byte in input {
        for shift in (0..8).rev() {
            let bit = (byte >> shift) & 1;
            if bit == 0 {
                all_ones = false;
            }
            bits_since_sym = bits_since_sym.saturating_add(1);
            let next = trie[cur].children[usize::from(bit)] as usize;
            if next == 0 {
                return Err(HpackError::Huffman("invalid code sequence"));
            }
            cur = next;
            if let Some(sym) = trie[cur].symbol {
                if sym == EOS_SYMBOL {
                    return Err(HpackError::Huffman("EOS symbol in Huffman string"));
                }
                out.push(sym as u8);
                cur = 0;
                bits_since_sym = 0;
                all_ones = true;
            }
        }
    }

    if bits_since_sym > 7 {
        return Err(HpackError::Huffman("padding exceeds 7 bits"));
    }
    if bits_since_sym > 0 && !all_ones {
        return Err(HpackError::Huffman("invalid non-EOS padding bits"));
    }
    Ok(out)
}

/// Decode RFC 7541 Appendix B canonical Huffman bytes.
pub fn huffman_decode(input: &[u8]) -> Result<Vec<u8>, HpackError> {
    let trie = build_huffman_trie();
    huffman_decode_with_trie(input, &trie)
}

fn encode_string(out: &mut Vec<u8>, s: &str, huffman: bool) {
    if huffman {
        let encoded = huffman_encode(s.as_bytes());
        encode_int(out, 7, 0x80, encoded.len());
        out.extend_from_slice(&encoded);
    } else {
        encode_int(out, 7, 0x00, s.len());
        out.extend_from_slice(s.as_bytes());
    }
}

fn decode_string(
    buf: &[u8],
    pos: &mut usize,
    trie: &[TrieNode],
) -> Result<String, HpackError> {
    let Some(&first) = buf.get(*pos) else {
        return Err(HpackError::Truncated);
    };
    let is_huffman = (first & 0x80) != 0;
    let len = decode_int(buf, pos, 7)?;
    let end = pos.checked_add(len).ok_or(HpackError::IntegerOverflow)?;
    let Some(slice) = buf.get(*pos..end) else {
        return Err(HpackError::Truncated);
    };
    *pos = end;
    let bytes = if is_huffman {
        huffman_decode_with_trie(slice, trie)?
    } else {
        slice.to_vec()
    };
    String::from_utf8(bytes).map_err(|_| HpackError::InvalidUtf8)
}

/// Stateful RFC 7541 HPACK header encoder.
pub struct HpackEncoder {
    table: DynamicTable,
    pending_min_size: Option<usize>,
    pending_final_size: Option<usize>,
}

impl HpackEncoder {
    /// Construct an encoder with initial maximum dynamic table size `max_table_size`.
    pub fn new(max_table_size: usize) -> Self {
        Self {
            table: DynamicTable::new(max_table_size),
            pending_min_size: None,
            pending_final_size: None,
        }
    }

    /// Update maximum dynamic table size (emits RFC 7541 §6.3 updates before next block).
    pub fn set_max_table_size(&mut self, max_table_size: usize) {
        self.table.protocol_max = max_table_size;
        self.table.set_max_size(max_table_size);
        let min_so_far = self
            .pending_min_size
            .map_or(max_table_size, |prev| prev.min(max_table_size));
        self.pending_min_size = Some(min_so_far);
        self.pending_final_size = Some(max_table_size);
    }

    /// Current dynamic table byte usage (including 32-byte per-entry overhead).
    pub fn dynamic_table_size(&self) -> usize {
        self.table.size
    }

    /// Current number of dynamic table entries.
    pub fn dynamic_table_len(&self) -> usize {
        self.table.entries.len()
    }

    /// Encode a header list into an HPACK block, optionally using canonical Huffman coding.
    pub fn encode(&mut self, headers: &[(&str, &str)], huffman: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(headers.len() * 16);
        if let (Some(min_sz), Some(final_sz)) =
            (self.pending_min_size.take(), self.pending_final_size.take())
        {
            if min_sz < final_sz {
                encode_int(&mut out, 5, 0x20, min_sz);
            }
            encode_int(&mut out, 5, 0x20, final_sz);
        }

        for &(name, value) in headers {
            if let Some(idx) = self.table.find_exact(name, value) {
                encode_int(&mut out, 7, 0x80, idx);
            } else if let Some(name_idx) = self.table.find_name(name) {
                encode_int(&mut out, 6, 0x40, name_idx);
                encode_string(&mut out, value, huffman);
                self.table.insert(name.to_string(), value.to_string());
            } else {
                out.push(0x40);
                encode_string(&mut out, name, huffman);
                encode_string(&mut out, value, huffman);
                self.table.insert(name.to_string(), value.to_string());
            }
        }
        out
    }
}

/// Stateful RFC 7541 HPACK header decoder.
pub struct HpackDecoder {
    table: DynamicTable,
    trie: Vec<TrieNode>,
}

impl HpackDecoder {
    /// Construct a decoder enforcing `max_table_size` (`SETTINGS_HEADER_TABLE_SIZE`).
    pub fn new(max_table_size: usize) -> Self {
        Self {
            table: DynamicTable::new(max_table_size),
            trie: build_huffman_trie(),
        }
    }

    /// Update protocol maximum dynamic table size (`SETTINGS_HEADER_TABLE_SIZE`).
    pub fn set_max_table_size(&mut self, max_table_size: usize) {
        self.table.protocol_max = max_table_size;
        self.table.set_max_size(max_table_size);
    }

    /// Current dynamic table byte usage (including 32-byte per-entry overhead).
    pub fn dynamic_table_size(&self) -> usize {
        self.table.size
    }

    /// Current number of dynamic table entries.
    pub fn dynamic_table_len(&self) -> usize {
        self.table.entries.len()
    }

    /// Decode an HPACK header block into `(name, value)` pairs.
    pub fn decode(&mut self, block: &[u8]) -> Result<Vec<(String, String)>, HpackError> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        let mut saw_header = false;

        while pos < block.len() {
            let b = block[pos];
            if (b & 0x80) != 0 {
                // Indexed Header Field (RFC 7541 §6.1).
                saw_header = true;
                let idx = decode_int(block, &mut pos, 7)?;
                let (name, value) = self.table.get(idx)?;
                out.push((name.to_string(), value.to_string()));
            } else if (b & 0x40) != 0 {
                // Literal Header Field with Incremental Indexing (RFC 7541 §6.2.1).
                saw_header = true;
                let idx = decode_int(block, &mut pos, 6)?;
                let name = if idx == 0 {
                    decode_string(block, &mut pos, &self.trie)?
                } else {
                    self.table.get(idx)?.0.to_string()
                };
                let value = decode_string(block, &mut pos, &self.trie)?;
                self.table.insert(name.clone(), value.clone());
                out.push((name, value));
            } else if (b & 0x20) != 0 {
                // Dynamic Table Size Update (RFC 7541 §6.3).
                if saw_header {
                    return Err(HpackError::DynamicTableSizeUpdateOrder);
                }
                let requested = decode_int(block, &mut pos, 5)?;
                if requested > self.table.protocol_max {
                    return Err(HpackError::TableSizeExceeded {
                        requested,
                        limit: self.table.protocol_max,
                    });
                }
                self.table.set_max_size(requested);
            } else {
                // Literal Header Field Without Indexing / Never Indexed (RFC 7541 §6.2.2/§6.2.3).
                saw_header = true;
                let idx = decode_int(block, &mut pos, 4)?;
                let name = if idx == 0 {
                    decode_string(block, &mut pos, &self.trie)?
                } else {
                    self.table.get(idx)?.0.to_string()
                };
                let value = decode_string(block, &mut pos, &self.trie)?;
                out.push((name, value));
            }
        }
        Ok(out)
    }
}
