//! Source file storage, byte spans, and O(log N) byte-offset to line/column lookup.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Compact identifier for a source file registered in a [`SourceMap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

impl FileId {
    /// Sentinel identifier used for synthetic or dummy spans.
    pub const DUMMY: Self = Self(u32::MAX);

    /// Returns the raw numeric identifier.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Returns `true` if this is the synthetic dummy file ID.
    #[inline]
    pub const fn is_dummy(self) -> bool {
        self.0 == Self::DUMMY.0
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "file#{}", self.0)
    }
}

/// Half-open byte range `[start, end)` inside a specific [`SourceFile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    /// The file containing this span.
    pub file: FileId,
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
}

impl Span {
    /// Synthetic empty span with [`FileId::DUMMY`].
    pub const DUMMY: Self = Self {
        file: FileId::DUMMY,
        start: 0,
        end: 0,
    };

    /// Creates a normalized span where `end >= start`.
    #[inline]
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        let normalized_end = if end < start { start } else { end };
        Self {
            file,
            start,
            end: normalized_end,
        }
    }

    /// Creates a span from `usize` byte offsets, saturating at `u32::MAX`.
    #[inline]
    pub fn from_usize(file: FileId, start: usize, end: usize) -> Self {
        let s = u32::try_from(start).unwrap_or(u32::MAX);
        let e = u32::try_from(end).unwrap_or(u32::MAX);
        Self::new(file, s, e)
    }

    /// Returns `true` if this span has zero byte length.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.end <= self.start
    }

    /// Returns the length of this span in bytes.
    #[inline]
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start) as usize
    }

    /// Merges two spans from the same file into the smallest enclosing span.
    ///
    /// If the spans belong to different files, returns `self` unless `self` is dummy.
    #[inline]
    pub const fn merge(self, other: Self) -> Self {
        if self.file.is_dummy() {
            return other;
        }
        if other.file.is_dummy() || self.file.0 != other.file.0 {
            return self;
        }
        let start = if self.start < other.start {
            self.start
        } else {
            other.start
        };
        let end = if self.end > other.end {
            self.end
        } else {
            other.end
        };
        Self {
            file: self.file,
            start,
            end,
        }
    }

    /// Returns a zero-width span positioned at `self.start`.
    #[inline]
    pub const fn shrink_to_start(self) -> Self {
        Self {
            file: self.file,
            start: self.start,
            end: self.start,
        }
    }

    /// Returns a zero-width span positioned at `self.end`.
    #[inline]
    pub const fn shrink_to_end(self) -> Self {
        Self {
            file: self.file,
            start: self.end,
            end: self.end,
        }
    }
}

/// 1-based line and column position within a source file.
///
/// Columns count Unicode scalar values (`char`s) from the start of the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineCol {
    /// 1-based line number.
    pub line: usize,
    /// 1-based column number in Unicode scalar values.
    pub column: usize,
}

impl fmt::Display for LineCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// A single source file with precomputed line-start offsets for O(log N) lookup.
#[derive(Clone, Debug)]
pub struct SourceFile {
    id: FileId,
    name: String,
    source: String,
    /// Byte offsets where each 0-based line begins. Always non-empty (`line_starts[0] == 0`).
    line_starts: Vec<u32>,
}

impl SourceFile {
    /// Constructs a [`SourceFile`] and indexes its line boundaries.
    pub fn new(id: FileId, name: impl Into<String>, source: impl Into<String>) -> Self {
        let source = source.into();
        let line_starts = compute_line_starts(&source);
        Self {
            id,
            name: name.into(),
            source,
            line_starts,
        }
    }

    /// Replace a UTF-8 byte range and update only affected line offsets.
    /// Invalid ranges and results exceeding the span address space leave the file intact.
    pub fn replace_range(&mut self, range: std::ops::Range<usize>, text: &str) -> Option<()> {
        let removed = self.source.get(range.clone())?.len();
        let new_len = (self.source.len() - removed).checked_add(text.len())?;
        u32::try_from(new_len).ok()?;
        u32::try_from(self.source.len()).ok()?;
        // A newline at byte n owns the entry n + 1. The start of the
        // edited line stays in place even for an insertion at column zero.
        let first = self.line_starts.partition_point(|&p| p as usize <= range.start);
        let tail = self.line_starts.partition_point(|&p| p as usize <= range.end);
        if text.len() != removed {
            for offset in &mut self.line_starts[tail..] {
                *offset = (*offset as usize - removed + text.len()) as u32;
            }
        }
        let inserted = text.match_indices('\n').map(|(i, _)| (range.start + i + 1) as u32);
        self.line_starts.splice(first..tail, inserted);
        self.source.replace_range(range, text);
        Some(())
    }

    /// Returns the file's [`FileId`].
    #[inline]
    pub fn id(&self) -> FileId {
        self.id
    }

    /// Returns the display name or path of the file.
    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the full UTF-8 source text.
    #[inline]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns the total number of lines (at least 1).
    #[inline]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Clamps a byte offset to a valid UTF-8 character boundary within `self.source`.
    #[inline]
    pub fn clamp_offset(&self, offset: u32) -> usize {
        let mut idx = (offset as usize).min(self.source.len());
        while idx > 0 && !self.source.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    /// Looks up the 1-based [`LineCol`] for a byte offset in O(log N) time.
    ///
    /// Out-of-bounds or mid-UTF-8 offsets are clamped safely and never panic.
    pub fn line_col(&self, offset: u32) -> LineCol {
        let clamped = self.clamp_offset(offset);
        let clamped_u32 = u32::try_from(clamped).unwrap_or(u32::MAX);
        let line_idx = match self.line_starts.binary_search(&clamped_u32) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts.get(line_idx).copied().unwrap_or(0) as usize;
        let line_start_safe = line_start.min(clamped);
        let prefix = self.source.get(line_start_safe..clamped).unwrap_or("");
        LineCol {
            line: line_idx + 1,
            column: prefix.chars().count() + 1,
        }
    }

    /// Returns the byte range `[start, end)` of the given 1-based line, excluding `\r`/`\n`.
    ///
    /// Returns `None` if `line` is 0 or exceeds [`Self::line_count`].
    pub fn line_byte_range(&self, line: usize) -> Option<(usize, usize)> {
        if line == 0 || line > self.line_starts.len() {
            return None;
        }
        let idx = line - 1;
        let start = self.line_starts[idx] as usize;
        let raw_end = if idx + 1 < self.line_starts.len() {
            self.line_starts[idx + 1] as usize
        } else {
            self.source.len()
        };
        let mut end = raw_end.min(self.source.len());
        let bytes = self.source.as_bytes();
        if end > start && bytes.get(end - 1) == Some(&b'\n') {
            end -= 1;
        }
        if end > start && bytes.get(end - 1) == Some(&b'\r') {
            end -= 1;
        }
        Some((start.min(end), end))
    }

    /// Returns the text of the given 1-based line without trailing `\r` or `\n`.
    pub fn line_text(&self, line: usize) -> Option<&str> {
        let (start, end) = self.line_byte_range(line)?;
        self.source.get(start..end)
    }

    /// Safely slices a span inside this file, clamping out-of-range offsets.
    pub fn slice(&self, span: Span) -> &str {
        let start = self.clamp_offset(span.start);
        let end = self.clamp_offset(span.end).max(start);
        self.source.get(start..end).unwrap_or("")
    }

    /// Converts a span's start and end offsets into 1-based [`LineCol`] pairs.
    pub fn span_line_cols(&self, span: Span) -> (LineCol, LineCol) {
        (self.line_col(span.start), self.line_col(span.end))
    }

    /// Converts a byte offset into a 0-based `(line, utf16_col)` position (LSP 3.17).
    /// Out-of-bounds and mid-UTF-8 offsets clamp safely to a character boundary.
    pub fn utf16_pos(&self, byte_offset: u32) -> (usize, usize) {
        let clamped = self.clamp_offset(byte_offset);
        let lc = self.line_col(clamped as u32);
        let line_start = self.line_byte_range(lc.line).map_or(0, |(start, _)| start);
        let end = clamped.max(line_start).min(self.source.len());
        let prefix = self.source.get(line_start..end).unwrap_or("");
        let col_utf16: usize = prefix
            .chars()
            .filter(|&c| c != '\r')
            .map(char::len_utf16)
            .sum();
        (lc.line.saturating_sub(1), col_utf16)
    }

    /// Converts a 0-based `(line, utf16_col)` position into a UTF-8 byte offset.
    /// Returns `None` if `target_line` is out of range or `target_utf16` splits a surrogate pair.
    pub fn offset_from_utf16(&self, target_line: usize, target_utf16: usize) -> Option<usize> {
        let (start, _) = self.line_byte_range(target_line.checked_add(1)?)?;
        let mut col = 0usize;
        for (rel, ch) in self.source[start..].char_indices() {
            if col == target_utf16 || matches!(ch, '\r' | '\n') {
                return Some(start + rel);
            }
            col += ch.len_utf16();
            if col > target_utf16 {
                return None;
            }
        }
        Some(self.source.len())
    }
}

fn compute_line_starts(source: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            if let Ok(next) = u32::try_from(i + 1) {
                starts.push(next);
            }
        }
    }
    starts
}

/// Registry of all source files loaded during a compilation or tooling session.
#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    files: BTreeMap<FileId, Arc<SourceFile>>,
    next_id: u32,
}

impl SourceMap {
    /// Creates an empty [`SourceMap`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a source file and returns its assigned [`FileId`].
    pub fn add_file(&mut self, name: impl Into<String>, source: impl Into<String>) -> FileId {
        let id = loop {
            let candidate = FileId(self.next_id);
            self.next_id = self.next_id.saturating_add(1);
            if !candidate.is_dummy() && !self.files.contains_key(&candidate) {
                break candidate;
            }
        };
        self.files.insert(id, Arc::new(SourceFile::new(id, name, source)));
        id
    }

    /// Registers a source under a reserved [`FileId`], preserving its identity.
    /// Returns `None` for the synthetic dummy identity.
    pub fn add_file_with_id(
        &mut self,
        id: FileId,
        name: impl Into<String>,
        source: impl Into<String>,
    ) -> Option<()> {
        if id.is_dummy() {
            return None;
        }
        self.files.insert(id, Arc::new(SourceFile::new(id, name, source)));
        Some(())
    }

    /// Register already indexed files under their existing identities.
    /// Incoming files replace matching IDs. Later replacements stay local
    /// to the map that makes them, even when the maps share an index.
    pub fn extend_files(&mut self, indexed: &Self) {
        self.files.extend(indexed.files.iter().map(|(&id, file)| (id, Arc::clone(file))));
    }

    /// Update a registered source without changing its file identity.
    pub fn replace_source(&mut self, id: FileId, source: String) -> Option<()> {
        let file = self.files.get_mut(&id)?;
        *file = Arc::new(SourceFile::new(id, file.name().to_owned(), source));
        Some(())
    }

    /// Retrieves a registered [`SourceFile`] by its [`FileId`].
    #[inline]
    pub fn get(&self, id: FileId) -> Option<&SourceFile> {
        if id.is_dummy() {
            return None;
        }
        self.files.get(&id).map(Arc::as_ref)
    }

    /// Iterates over all registered files in ascending [`FileId`] order.
    pub fn files(&self) -> impl Iterator<Item = &SourceFile> {
        self.files.values().map(Arc::as_ref)
    }

    /// Returns the number of registered files.
    #[inline]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Returns `true` if no files are registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Resolves a [`Span`] to its `(SourceFile, start LineCol, end LineCol)` if present.
    pub fn locate(&self, span: Span) -> Option<(&SourceFile, LineCol, LineCol)> {
        let file = self.get(span.file)?;
        let (start, end) = file.span_line_cols(span);
        Some((file, start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_line_starts_match_a_full_index_for_every_range() {
        let old = "a\r\nβ\n\n😀z\n";
        let original = SourceFile::new(FileId(0), "", old);
        for start in 0..=old.len() + 1 {
            for end in 0..=old.len() + 1 {
                for replacement in ["", "Δ", "\n", "\nabc\r\n", "🌿\n"] {
                    let mut file = original.clone();
                    let mut expected = old.to_owned();
                    let range = start..end;
                    let valid = old.get(range.clone()).is_some();
                    if valid {
                        expected.replace_range(range.clone(), replacement);
                    }
                    assert_eq!(file.replace_range(range, replacement).is_some(), valid);
                    assert_eq!(file.source(), expected);
                    assert_eq!(file.line_starts, compute_line_starts(&expected));
                }
            }
        }
    }

    #[test]
    fn reserved_file_ids_preserve_identity_and_do_not_shift_sequential_ids() {
        let mut map = SourceMap::new();
        let root = map.add_file("root.slime", "a\nb");
        let reserved = FileId(0x4000_0007);
        assert!(map.add_file_with_id(reserved, "std/http.slime", "one\ntwo").is_some());
        assert_eq!(map.get(reserved).expect("reserved std source").name(), "std/http.slime");
        assert_eq!(map.get(root).expect("root source").name(), "root.slime");
        assert_eq!(map.files().count(), 2);
        assert_eq!(map.add_file("next.slime", "c"), FileId(1));
        assert!(map.add_file_with_id(FileId::DUMMY, "", "").is_none());
        assert_eq!(map.locate(Span::new(reserved, 4, 7)).expect("reserved span").0.name(), "std/http.slime");
    }

    #[test]
    fn line_col_lookup_handles_lf_crlf_utf8_and_eof() {
        let src = "fn α() {\r\n    let x = 1\n}\n";
        let file = SourceFile::new(FileId(0), "test.slime", src);
        assert_eq!(file.line_count(), 4);

        // Start of file
        assert_eq!(file.line_col(0), LineCol { line: 1, column: 1 });
        // 'α' is 2 bytes at offset 3..5, '(' is at offset 5 -> column 5 (1-based)
        assert_eq!(file.line_col(3), LineCol { line: 1, column: 4 });
        assert_eq!(file.line_col(4), LineCol { line: 1, column: 4 }); // mid-char clamped
        assert_eq!(file.line_col(5), LineCol { line: 1, column: 5 });

        // Line 2 starts right after "\r\n" (offset 11)
        assert_eq!(file.line_text(1), Some("fn α() {"));
        assert_eq!(file.line_text(2), Some("    let x = 1"));
        assert_eq!(file.line_col(11), LineCol { line: 2, column: 1 });
        assert_eq!(file.line_col(15), LineCol { line: 2, column: 5 });

        // EOF and beyond clamp cleanly without panicking
        let eof = src.len() as u32;
        assert_eq!(file.line_col(eof), LineCol { line: 4, column: 1 });
        assert_eq!(file.line_col(eof + 999), LineCol { line: 4, column: 1 });
        assert_eq!(file.line_text(0), None);
        assert_eq!(file.line_text(5), None);
    }

    #[test]
    fn span_operations_and_sourcemap() {
        let mut map = SourceMap::new();
        let f0 = map.add_file("a.slime", "hello\nworld");
        let f1 = map.add_file("b.slime", "x");
        assert_eq!(map.len(), 2);

        let s1 = Span::new(f0, 0, 5);
        let s2 = Span::new(f0, 6, 11);
        let merged = s1.merge(s2);
        assert_eq!(merged, Span::new(f0, 0, 11));
        assert_eq!(Span::DUMMY.merge(s1), s1);
        assert_eq!(s1.merge(Span::new(f1, 0, 1)), s1);
        assert_eq!(Span::new(f0, 8, 3), Span::new(f0, 8, 8));

        let (file, start, end) = map.locate(s2).expect("span should resolve");
        assert_eq!(file.name(), "a.slime");
        assert_eq!(start, LineCol { line: 2, column: 1 });
        assert_eq!(end, LineCol { line: 2, column: 6 });
        assert_eq!(file.slice(s2), "world");
    }

    #[test]
    fn empty_source_file_works() {
        let file = SourceFile::new(FileId(0), "empty.slime", "");
        assert_eq!(file.line_count(), 1);
        assert_eq!(file.line_col(0), LineCol { line: 1, column: 1 });
        assert_eq!(file.line_text(1), Some(""));
        assert_eq!(file.slice(Span::new(FileId(0), 0, 10)), "");
    }
}
