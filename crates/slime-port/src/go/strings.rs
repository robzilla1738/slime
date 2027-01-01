//! Support Go's locale-independent, one-scalar case mapping on valid UTF-8.
//! Slime's ASCII method would leave non-ASCII uppercase letters unchanged.

use std::fmt::Write;

pub(super) fn lowercase_helper() -> &'static str {
    static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SOURCE.get_or_init(build_helper)
}

fn build_helper() -> String {
    // The Unicode scalar iterator differs from the simple lowercase mapping
    // only for U+0130. Its first scalar is the required U+0069.
    let mut pairs = (0..=char::MAX as u32)
        .filter_map(char::from_u32)
        .filter_map(|ch| {
            let lower = ch.to_lowercase().next()?;
            (lower != ch).then_some((ch as u32, lower as u32))
        })
        .peekable();
    let mut runs = String::new();
    while let Some((start, lower)) = pairs.next() {
        let mut end = start;
        let mut step = 1;
        while let Some(&(next, mapped)) = pairs.peek() {
            let stride = next - end;
            if stride > 2 || (end != start && stride != step) || mapped != lower + next - start {
                break;
            }
            step = stride;
            end = next;
            pairs.next();
        }
        let _ = writeln!(runs, "        {start}u32, {end}u32, {step}u32, {lower}u32,");
    }
    let mut source = String::from("use std.utf8.{Utf8SliceIter as _GoScalarIter}\n");
    let (major, minor, _) = char::UNICODE_VERSION;
    let _ = writeln!(
        source,
        "// Unicode {major}.{minor} simple lowercase ranges: start, end, stride, first mapping."
    );
    source.push_str("fn _go_lowercase(s: str) -> String {\n    let ranges = [\n");
    source.push_str(&runs);
    source.push_str(
        r#"    ]
    let bytes = s.as_bytes()
    let mut it = _GoScalarIter.new(0usize, bytes.len(), .Replace)
    let mut out = String.with_capacity(bytes.len())
    while let Some(result) = it.next_scalar(bytes) {
        if let Ok(cp) = result {
            let mut value = cp
            let mut lo = 0usize
            let mut hi = ranges.len() / 4usize
            while lo < hi {
                let mid = lo + (hi - lo) / 2usize
                let i = 4usize * mid
                if cp < ranges[i] {
                    hi = mid
                } else if cp > ranges[i + 1usize] {
                    lo = mid + 1usize
                } else {
                    let offset = cp - ranges[i]
                    if offset % ranges[i + 2usize] == 0u32 {
                        value = ranges[i + 3usize] + offset
                    }
                    break
                }
            }
            let _ = out.push_scalar(value)
        }
    }
    out
}

"#,
    );
    source
}
