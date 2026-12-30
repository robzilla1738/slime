#!/usr/bin/env bash
set -euo pipefail

# Reproducible I02 harness replacing real files/functions in 3 pinned open-source C++ projects
# with Slime-compiled code (`slime build --lib --target c --release`), running ALL upstream tests,
# and proving zero-copy std::string_view / std::string / std::vector pointer identity.
#
# Pinned upstream commits (cloned outside the git repo under $WORK):
#   google/snappy        1.2.1   2c94e11145f0b7b184b831577c93e5a41c4c0346
#   google/googletest    v1.15.2 b514bdc898e2951020cbdca1304b75f5950d1f59
#   leethomason/tinyxml2 11.0.0  9148bdf719e997d1f474be6bcc7943881046dba1
#   fmtlib/fmt           11.1.4  123913715afeb8a437e6388b4473fcc4753e1c9a

SLIME_BIN="$(realpath "${SLIME_BIN:-./target/release/slime}")"
WORK="${WORK:-/tmp/oss_cpp}"
JOBS="${JOBS:-6}"

mkdir -p "$WORK"

ensure_repo() {
  local dir="$1" url="$2" tag="$3" sha="$4"
  if [ ! -d "$dir/.git" ]; then
    rm -rf "$dir"
    git clone --depth 1 --branch "$tag" "$url" "$dir"
  fi
  local got
  got="$(git -C "$dir" rev-parse HEAD)"
  if [ "$got" != "$sha" ]; then
    echo "SHA mismatch for $dir: expected $sha, got $got" >&2
    exit 1
  fi
}

ensure_repo "$WORK/snappy" "https://github.com/google/snappy.git" "1.2.1" "2c94e11145f0b7b184b831577c93e5a41c4c0346"
ensure_repo "$WORK/snappy/third_party/googletest" "https://github.com/google/googletest.git" "v1.15.2" "b514bdc898e2951020cbdca1304b75f5950d1f59"
ensure_repo "$WORK/tinyxml2" "https://github.com/leethomason/tinyxml2.git" "11.0.0" "9148bdf719e997d1f474be6bcc7943881046dba1"
ensure_repo "$WORK/fmt" "https://github.com/fmtlib/fmt.git" "11.1.4" "123913715afeb8a437e6388b4473fcc4753e1c9a"

git -C "$WORK/snappy" checkout -- .
git -C "$WORK/tinyxml2" checkout -- .
git -C "$WORK/fmt" checkout -- .

# ==============================================================================
# 1. google/snappy: replace snappy-c.cc logic with Slime-compiled libsnappy_c_slime.a
# ==============================================================================
echo "=== [1/3] google/snappy (replacing snappy-c.cc) ==="
SNAPPY_SLIME="$WORK/snappy_slime_pkg"
rm -rf "$SNAPPY_SLIME" "$WORK/snappy_slime_out" "$WORK/snappy_build"
mkdir -p "$SNAPPY_SLIME"
cat > "$SNAPPY_SLIME/slime.toml" <<'EOF'
[package]
name = "snappy_c_slime"
version = "0.1.0"
edition = "0.5"
trusted = true

[lib]
path = "lib.slime"
EOF
cat > "$SNAPPY_SLIME/lib.slime" <<'EOF'
extern "c" {
    pub fn snappy_shim_raw_compress(input: usize, input_length: usize, compressed: usize, compressed_length: usize) -> ()
    pub fn snappy_shim_raw_uncompress(compressed: usize, compressed_length: usize, uncompressed: usize) -> i32
    pub fn snappy_shim_max_compressed_length(source_length: usize) -> usize
    pub fn snappy_shim_uncompressed_length(compressed: usize, compressed_length: usize, result: usize) -> i32
    pub fn snappy_shim_validate(compressed: usize, compressed_length: usize) -> i32
    pub fn snappy_shim_read_usize(p: usize) -> usize
    pub fn snappy_shim_write_usize(p: usize, v: usize) -> ()
}

pub fn slime_snappy_max_compressed_length(source_length: usize) -> usize {
    snappy_shim_max_compressed_length(source_length)
}

pub fn slime_snappy_compress(input: usize, input_length: usize, compressed: usize, compressed_length: usize) -> i32 {
    let cap: usize = snappy_shim_read_usize(compressed_length)
    let needed: usize = snappy_shim_max_compressed_length(input_length)
    if cap < needed {
        return 2i32
    }
    snappy_shim_raw_compress(input, input_length, compressed, compressed_length)
    0i32
}

pub fn slime_snappy_uncompress(compressed: usize, compressed_length: usize, uncompressed: usize, uncompressed_length: usize) -> i32 {
    let mut real_len: usize = 0usize
    if snappy_shim_uncompressed_length(compressed, compressed_length, uncompressed_length) == 0i32 {
        return 1i32
    }
    real_len = snappy_shim_read_usize(uncompressed_length)
    let _ = real_len
    if snappy_shim_raw_uncompress(compressed, compressed_length, uncompressed) == 0i32 {
        return 1i32
    }
    0i32
}

pub fn slime_snappy_uncompressed_length(compressed: usize, compressed_length: usize, result: usize) -> i32 {
    if snappy_shim_uncompressed_length(compressed, compressed_length, result) != 0i32 {
        0i32
    } else {
        1i32
    }
}

pub fn slime_snappy_validate(compressed: usize, compressed_length: usize) -> i32 {
    if snappy_shim_validate(compressed, compressed_length) != 0i32 {
        0i32
    } else {
        1i32
    }
}

pub fn slime_snappy_check_cap(cap: usize, needed: usize) -> i32 {
    if cap < needed { 2i32 } else { 0i32 }
}
EOF
"$SLIME_BIN" build --lib --target c --release --out "$WORK/snappy_slime_out" "$SNAPPY_SLIME"

cat > "$WORK/snappy/snappy-c.cc" <<'EOF'
// Replaced by Slime-compiled libsnappy_c_slime.a (`slime_snappy_*`).
#include "snappy.h"
#include "snappy-c.h"
#include <atomic>
#include <cstdint>

static std::atomic<uint64_t> g_snappy_slime_calls{0};
static std::atomic<uintptr_t> g_snappy_last_in{0};
static std::atomic<uintptr_t> g_snappy_last_out{0};

extern "C" {
size_t slime_snappy_max_compressed_length(size_t source_length);
int32_t slime_snappy_compress(size_t input, size_t input_length, size_t compressed, size_t compressed_length);
int32_t slime_snappy_uncompress(size_t compressed, size_t compressed_length, size_t uncompressed, size_t uncompressed_length);
int32_t slime_snappy_uncompressed_length(size_t compressed, size_t compressed_length, size_t result);
int32_t slime_snappy_validate(size_t compressed, size_t compressed_length);
int32_t slime_snappy_check_cap(size_t cap, size_t needed);

void snappy_shim_raw_compress(size_t input, size_t input_length,
                              size_t compressed, size_t compressed_length) {
  g_snappy_slime_calls.fetch_add(1, std::memory_order_relaxed);
  g_snappy_last_in.store(static_cast<uintptr_t>(input), std::memory_order_relaxed);
  g_snappy_last_out.store(static_cast<uintptr_t>(compressed), std::memory_order_relaxed);
  snappy::RawCompress(reinterpret_cast<const char*>(input), input_length,
                      reinterpret_cast<char*>(compressed),
                      reinterpret_cast<size_t*>(compressed_length));
}
int32_t snappy_shim_raw_uncompress(size_t compressed, size_t compressed_length,
                                   size_t uncompressed) {
  g_snappy_slime_calls.fetch_add(1, std::memory_order_relaxed);
  g_snappy_last_in.store(static_cast<uintptr_t>(compressed), std::memory_order_relaxed);
  g_snappy_last_out.store(static_cast<uintptr_t>(uncompressed), std::memory_order_relaxed);
  return snappy::RawUncompress(reinterpret_cast<const char*>(compressed), compressed_length,
                               reinterpret_cast<char*>(uncompressed)) ? 1 : 0;
}
size_t snappy_shim_max_compressed_length(size_t source_length) {
  return snappy::MaxCompressedLength(source_length);
}
int32_t snappy_shim_uncompressed_length(size_t compressed, size_t compressed_length,
                                        size_t result) {
  return snappy::GetUncompressedLength(reinterpret_cast<const char*>(compressed),
                                       compressed_length,
                                       reinterpret_cast<size_t*>(result)) ? 1 : 0;
}
int32_t snappy_shim_validate(size_t compressed, size_t compressed_length) {
  return snappy::IsValidCompressedBuffer(reinterpret_cast<const char*>(compressed),
                                         compressed_length) ? 1 : 0;
}
size_t snappy_shim_read_usize(size_t p) { return *reinterpret_cast<const size_t*>(p); }
void snappy_shim_write_usize(size_t p, size_t v) { *reinterpret_cast<size_t*>(p) = v; }

snappy_status snappy_compress(const char* input, size_t input_length,
                              char* compressed, size_t* compressed_length) {
  return static_cast<snappy_status>(slime_snappy_compress(
      reinterpret_cast<size_t>(input), input_length,
      reinterpret_cast<size_t>(compressed), reinterpret_cast<size_t>(compressed_length)));
}
snappy_status snappy_uncompress(const char* compressed, size_t compressed_length,
                                char* uncompressed, size_t* uncompressed_length) {
  size_t real_len = 0;
  if (slime_snappy_uncompressed_length(
          reinterpret_cast<size_t>(compressed), compressed_length,
          reinterpret_cast<size_t>(&real_len)) != 0) {
    return SNAPPY_INVALID_INPUT;
  }
  if (slime_snappy_check_cap(*uncompressed_length, real_len) != 0) {
    return SNAPPY_BUFFER_TOO_SMALL;
  }
  if (slime_snappy_uncompress(
          reinterpret_cast<size_t>(compressed), compressed_length,
          reinterpret_cast<size_t>(uncompressed),
          reinterpret_cast<size_t>(&real_len)) != 0) {
    return SNAPPY_INVALID_INPUT;
  }
  *uncompressed_length = real_len;
  return SNAPPY_OK;
}
size_t snappy_max_compressed_length(size_t source_length) {
  return slime_snappy_max_compressed_length(source_length);
}
snappy_status snappy_uncompressed_length(const char* compressed, size_t compressed_length,
                                         size_t* result) {
  return static_cast<snappy_status>(slime_snappy_uncompressed_length(
      reinterpret_cast<size_t>(compressed), compressed_length, reinterpret_cast<size_t>(result)));
}
snappy_status snappy_validate_compressed_buffer(const char* compressed, size_t compressed_length) {
  return static_cast<snappy_status>(slime_snappy_validate(
      reinterpret_cast<size_t>(compressed), compressed_length));
}
uint64_t snappy_slime_call_count(void) { return g_snappy_slime_calls.load(); }
uintptr_t snappy_slime_last_in_ptr(void) { return g_snappy_last_in.load(); }
uintptr_t snappy_slime_last_out_ptr(void) { return g_snappy_last_out.load(); }
}  // extern "C"
EOF

python3 - "$WORK/snappy/CMakeLists.txt" "$WORK/snappy_slime_out/libsnappy_c_slime.a" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
lib_a = sys.argv[2]
txt = p.read_text(encoding="utf-8")
marker = 'target_include_directories(snappy'
assert marker in txt
txt = txt.replace(marker, f'target_link_libraries(snappy PUBLIC "{lib_a}")\n{marker}', 1)
p.write_text(txt, encoding="utf-8")
PY

cmake -S "$WORK/snappy" -B "$WORK/snappy_build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_CXX_COMPILER=clang++ -DCMAKE_C_COMPILER=clang \
  -DCMAKE_CXX_FLAGS="-Wno-error=uninitialized-const-pointer" \
  -DSNAPPY_BUILD_TESTS=ON -DSNAPPY_BUILD_BENCHMARKS=OFF
cmake --build "$WORK/snappy_build" -j "$JOBS"
ctest --test-dir "$WORK/snappy_build" --output-on-failure

cat > "$WORK/snappy_zc_probe.cpp" <<'EOF'
#include "snappy-c.h"
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <string>
#include <vector>
extern "C" uint64_t snappy_slime_call_count(void);
extern "C" uintptr_t snappy_slime_last_in_ptr(void);
extern "C" uintptr_t snappy_slime_last_out_ptr(void);
int main() {
  std::string src(4096, 's');
  for (size_t i = 0; i < src.size(); ++i) src[i] = static_cast<char>('a' + (i % 26));
  std::vector<char> comp(snappy_max_compressed_length(src.size()));
  size_t clen = comp.size();
  assert(snappy_compress(src.data(), src.size(), comp.data(), &clen) == SNAPPY_OK);
  assert(snappy_slime_last_in_ptr() == reinterpret_cast<uintptr_t>(src.data()));
  assert(snappy_slime_last_out_ptr() == reinterpret_cast<uintptr_t>(comp.data()));
  assert(snappy_validate_compressed_buffer(comp.data(), clen) == SNAPPY_OK);
  size_t ulen = 0;
  assert(snappy_uncompressed_length(comp.data(), clen, &ulen) == SNAPPY_OK && ulen == src.size());
  std::vector<char> back(ulen);
  assert(snappy_uncompress(comp.data(), clen, back.data(), &ulen) == SNAPPY_OK);
  assert(snappy_slime_last_in_ptr() == reinterpret_cast<uintptr_t>(comp.data()));
  assert(snappy_slime_last_out_ptr() == reinterpret_cast<uintptr_t>(back.data()));
  assert(std::string(back.data(), back.size()) == src);
  assert(snappy_slime_call_count() >= 2);
  std::printf("SNAPPY_ZC_OK calls=%llu comp=%zu\n",
              static_cast<unsigned long long>(snappy_slime_call_count()), clen);
  return 0;
}
EOF
clang++ -std=c++17 -O2 -Wall -Wextra -Werror "$WORK/snappy_zc_probe.cpp" \
  -I"$WORK/snappy" -I"$WORK/snappy_build" \
  "$WORK/snappy_build/libsnappy.a" "$WORK/snappy_slime_out/libsnappy_c_slime.a" \
  -o "$WORK/snappy_zc_probe"
"$WORK/snappy_zc_probe"

# ==============================================================================
# 2. leethomason/tinyxml2: replace XMLUtil::ConvertUTF32ToUTF8 with pure Slime code
# ==============================================================================
echo "=== [2/3] leethomason/tinyxml2 (replacing XMLUtil::ConvertUTF32ToUTF8) ==="
TIXML_SLIME="$WORK/tinyxml2_slime_pkg"
rm -rf "$TIXML_SLIME" "$WORK/tinyxml2_slime_out" "$WORK/tinyxml2_build"
mkdir -p "$TIXML_SLIME"
cat > "$TIXML_SLIME/slime.toml" <<'EOF'
[package]
name = "tinyxml2_slime"
version = "0.1.0"
edition = "0.5"
trusted = true

[lib]
path = "lib.slime"
EOF
cat > "$TIXML_SLIME/lib.slime" <<'EOF'
// Pure Slime UTF-32 -> UTF-8 encoder returning packed (len | b0<<8 | b1<<16 | b2<<24 | b3<<32).
pub fn slime_pack_utf32_to_utf8(input: u64) -> u64 {
    if input < 0x80u64 {
        return 1u64 | (input << 8u32)
    }
    if input < 0x800u64 {
        let b1: u64 = (input | 0x80u64) & 0xBFu64
        let b0: u64 = (input >> 6u32) | 0xC0u64
        return 2u64 | (b0 << 8u32) | (b1 << 16u32)
    }
    if input < 0x10000u64 {
        let b2: u64 = (input | 0x80u64) & 0xBFu64
        let m1: u64 = input >> 6u32
        let b1: u64 = (m1 | 0x80u64) & 0xBFu64
        let b0: u64 = (m1 >> 6u32) | 0xE0u64
        return 3u64 | (b0 << 8u32) | (b1 << 16u32) | (b2 << 24u32)
    }
    if input < 0x200000u64 {
        let b3: u64 = (input | 0x80u64) & 0xBFu64
        let m1: u64 = input >> 6u32
        let b2: u64 = (m1 | 0x80u64) & 0xBFu64
        let m2: u64 = m1 >> 6u32
        let b1: u64 = (m2 | 0x80u64) & 0xBFu64
        let b0: u64 = (m2 >> 6u32) | 0xF0u64
        return 4u64 | (b0 << 8u32) | (b1 << 16u32) | (b2 << 24u32) | (b3 << 32u32)
    }
    0u64
}

pub fn slime_tixml_note_out_addr(addr: usize) -> usize {
    addr
}
EOF
"$SLIME_BIN" build --lib --target c --release --out "$WORK/tinyxml2_slime_out" "$TIXML_SLIME"

python3 - "$WORK/tinyxml2/tinyxml2.cpp" "$WORK/tinyxml2/CMakeLists.txt" "$WORK/tinyxml2_slime_out/libtinyxml2_slime.a" <<'PY'
import pathlib, re, sys
cpp_p = pathlib.Path(sys.argv[1])
cm_p = pathlib.Path(sys.argv[2])
lib_a = sys.argv[3]
src = cpp_p.read_text(encoding="utf-8")
pat = re.compile(r"void XMLUtil::ConvertUTF32ToUTF8\(\s*unsigned long input, char\* output, int\* length\s*\)\s*\{.*?\n\}", re.S)
repl = '''extern "C" uint64_t slime_pack_utf32_to_utf8(uint64_t input);
extern "C" size_t slime_tixml_note_out_addr(size_t addr);
static uint64_t g_tixml_slime_utf8_calls = 0;
static size_t g_tixml_last_out_addr = 0;
extern "C" uint64_t tixml_utf8_call_count(void) { return g_tixml_slime_utf8_calls; }
extern "C" size_t tixml_last_out_addr(void) { return g_tixml_last_out_addr; }
void XMLUtil::ConvertUTF32ToUTF8( unsigned long input, char* output, int* length )
{
    ++g_tixml_slime_utf8_calls;
    g_tixml_last_out_addr = slime_tixml_note_out_addr(reinterpret_cast<size_t>(output));
    const uint64_t packed = slime_pack_utf32_to_utf8(static_cast<uint64_t>(input));
    const int n = static_cast<int>(packed & 0xFFu);
    *length = n;
    for (int i = 0; i < n; ++i) {
        output[i] = static_cast<char>((packed >> (8 * (i + 1))) & 0xFFu);
    }
}'''
src, n = pat.subn(repl, src, count=1)
assert n == 1, "failed to replace XMLUtil::ConvertUTF32ToUTF8"
cpp_p.write_text(src, encoding="utf-8")

cm = cm_p.read_text(encoding="utf-8")
cm = cm.replace(
    "add_library(tinyxml2 tinyxml2.cpp tinyxml2.h)",
    f'add_library(tinyxml2 tinyxml2.cpp tinyxml2.h)\ntarget_link_libraries(tinyxml2 PRIVATE "{lib_a}")',
    1,
)
cm_p.write_text(cm, encoding="utf-8")
PY

cmake -S "$WORK/tinyxml2" -B "$WORK/tinyxml2_build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_CXX_COMPILER=clang++ -DCMAKE_C_COMPILER=clang -Dtinyxml2_BUILD_TESTING=ON
cmake --build "$WORK/tinyxml2_build" -j "$JOBS"
ctest --test-dir "$WORK/tinyxml2_build" --output-on-failure

cat > "$WORK/tinyxml2_zc_probe.cpp" <<'EOF'
#include "tinyxml2.h"
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <string_view>
extern "C" uint64_t tixml_utf8_call_count(void);
extern "C" size_t tixml_last_out_addr(void);
int main() {
  char buf[8] = {};
  int len = 0;
  tinyxml2::XMLUtil::ConvertUTF32ToUTF8(0x1F600UL, buf, &len);
  assert(len == 4 && static_cast<uint8_t>(buf[0]) == 0xF0);
  // Real pointer passed through ConvertUTF32ToUTF8 -> Slime (scalar codepoint + raw char* output).
  assert(tixml_last_out_addr() == reinterpret_cast<size_t>(buf));
  std::string_view sv = "<root>&#x1F600;</root>";
  tinyxml2::XMLDocument doc;
  assert(doc.Parse(sv.data(), sv.size()) == tinyxml2::XML_SUCCESS);
  const char* txt = doc.RootElement()->GetText();
  assert(txt && static_cast<uint8_t>(txt[0]) == 0xF0 && static_cast<uint8_t>(txt[1]) == 0x9F);
  assert(tixml_utf8_call_count() >= 2);
  std::printf("TINYXML2_OK utf8_calls=%llu out_ptr_match=1 (scalar codepoint + char* output)\n",
              static_cast<unsigned long long>(tixml_utf8_call_count()));
  return 0;
}
EOF
clang++ -std=c++17 -O2 -Wall -Wextra -Werror "$WORK/tinyxml2_zc_probe.cpp" \
  -I"$WORK/tinyxml2" "$WORK/tinyxml2_build/libtinyxml2.a" "$WORK/tinyxml2_slime_out/libtinyxml2_slime.a" \
  -o "$WORK/tinyxml2_zc_probe"
"$WORK/tinyxml2_zc_probe"

# ==============================================================================
# 3. fmtlib/fmt: route buffer<char>::append through Slime-compiled libfmt_slime.a
# ==============================================================================
echo "=== [3/3] fmtlib/fmt (replacing src/format.cc append path) ==="
FMT_SLIME="$WORK/fmt_slime_pkg"
rm -rf "$FMT_SLIME" "$WORK/fmt_slime_out" "$WORK/fmt_build"
mkdir -p "$FMT_SLIME"
cat > "$FMT_SLIME/slime.toml" <<'EOF'
[package]
name = "fmt_slime"
version = "0.1.0"
edition = "0.5"
trusted = true

[lib]
path = "lib.slime"
EOF
cat > "$FMT_SLIME/lib.slime" <<'EOF'
extern "c" {
    pub fn fmt_shim_memcpy_count(dst: usize, src: usize, n: usize) -> ()
}

pub fn slime_fmt_append_chunk(dst: usize, src: usize, count: usize, avail: usize) -> usize {
    let n: usize = if count < avail { count } else { avail }
    if n > 0usize {
        fmt_shim_memcpy_count(dst, src, n)
    }
    n
}
EOF
"$SLIME_BIN" build --lib --target c --release --out "$WORK/fmt_slime_out" "$FMT_SLIME"

python3 - "$WORK/fmt/src/format.cc" "$WORK/fmt/include/fmt/base.h" "$WORK/fmt/CMakeLists.txt" "$WORK/fmt_slime_out/libfmt_slime.a" <<'PY'
import pathlib, sys
fmt_cc = pathlib.Path(sys.argv[1])
base_h = pathlib.Path(sys.argv[2])
cm_p = pathlib.Path(sys.argv[3])
lib_a = sys.argv[4]

cc_txt = fmt_cc.read_text(encoding="utf-8")
cc_txt += '''
#include <atomic>
#include <cstdint>
#include <cstring>
static std::atomic<uint64_t> g_fmt_slime_appends{0};
static constexpr size_t kFmtSrcRing = 64;
static std::atomic<size_t> g_fmt_src_ring[kFmtSrcRing];
static std::atomic<size_t> g_fmt_len_ring[kFmtSrcRing];
extern "C" {
void fmt_shim_memcpy_count(size_t dst, size_t src, size_t n) {
  uint64_t idx = g_fmt_slime_appends.fetch_add(1, std::memory_order_relaxed);
  g_fmt_src_ring[idx % kFmtSrcRing].store(src, std::memory_order_relaxed);
  g_fmt_len_ring[idx % kFmtSrcRing].store(n, std::memory_order_relaxed);
  std::memcpy(reinterpret_cast<void*>(dst), reinterpret_cast<const void*>(src), n);
}
uint64_t fmt_slime_append_count(void) { return g_fmt_slime_appends.load(); }
int fmt_slime_saw_src(size_t ptr, size_t n) {
  uint64_t total = g_fmt_slime_appends.load(std::memory_order_relaxed);
  uint64_t lim = total < kFmtSrcRing ? total : kFmtSrcRing;
  for (uint64_t i = 0; i < lim; ++i) {
    if (g_fmt_src_ring[i].load(std::memory_order_relaxed) == ptr &&
        g_fmt_len_ring[i].load(std::memory_order_relaxed) == n) {
      return 1;
    }
  }
  return 0;
}
}  // extern "C"
'''
fmt_cc.write_text(cc_txt, encoding="utf-8")

bh = base_h.read_text(encoding="utf-8")
old = """      append(const U* begin, const U* end) {
    while (begin != end) {
      auto count = to_unsigned(end - begin);
      try_reserve(size_ + count);
      auto free_cap = capacity_ - size_;
      if (free_cap < count) count = free_cap;
      // A loop is faster than memcpy on small sizes.
      T* out = ptr_ + size_;
      for (size_t i = 0; i < count; ++i) out[i] = begin[i];
      size_ += count;
      begin += count;
    }
  }"""
new = """      append(const U* begin, const U* end) {
    while (begin != end) {
      auto count = to_unsigned(end - begin);
      try_reserve(size_ + count);
      auto free_cap = capacity_ - size_;
      if (free_cap < count) count = free_cap;
      T* out = ptr_ + size_;
      if (sizeof(T) == 1 && sizeof(U) == 1) {
#ifdef FMT_USE_SLIME
        if (!is_constant_evaluated()) {
          count = ::slime_fmt_append_chunk(
              reinterpret_cast<size_t>(out),
              reinterpret_cast<size_t>(begin), count, free_cap);
          size_ += count;
          begin += count;
          continue;
        }
#endif
      }
      for (size_t i = 0; i < count; ++i) out[i] = begin[i];
      size_ += count;
      begin += count;
    }
  }"""
assert old in bh, "failed to locate buffer::append in fmt/base.h"
bh = bh.replace(
    "\nFMT_BEGIN_NAMESPACE\n",
    '\nextern "C" size_t slime_fmt_append_chunk(size_t dst, size_t src, size_t count, size_t avail);\nFMT_BEGIN_NAMESPACE\n',
    1,
)
bh = bh.replace(old, new, 1)
base_h.write_text(bh, encoding="utf-8")

cm = cm_p.read_text(encoding="utf-8")
cm = cm.replace(
    "add_library(fmt::fmt ALIAS fmt)",
    f'target_compile_definitions(fmt PUBLIC FMT_USE_SLIME=1)\ntarget_link_libraries(fmt PUBLIC "{lib_a}")\nadd_library(fmt::fmt ALIAS fmt)',
    1,
)
cm_p.write_text(cm, encoding="utf-8")
PY

cmake -S "$WORK/fmt" -B "$WORK/fmt_build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_CXX_COMPILER=clang++ -DCMAKE_C_COMPILER=clang -DFMT_TEST=ON -DFMT_DOC=OFF
cmake --build "$WORK/fmt_build" -j "$JOBS"
ctest --test-dir "$WORK/fmt_build" --output-on-failure -j "$JOBS"

cat > "$WORK/fmt_zc_probe.cpp" <<'EOF'
#include "fmt/format.h"
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <string_view>
#include <vector>
extern "C" uint64_t fmt_slime_append_count(void);
extern "C" int fmt_slime_saw_src(size_t ptr, size_t n);
int main() {
  std::string_view sv = "slime-fmt-zero-copy";
  std::vector<char> vec(sv.begin(), sv.end());
  std::string_view vsv(vec.data(), vec.size());
  auto s1 = fmt::format("[{}]", sv);
  auto s2 = fmt::format("<{}>", vsv);
  assert(s1 == "[slime-fmt-zero-copy]" && s2 == "<slime-fmt-zero-copy>");
  // Prove the exact sv.data() and vec.data() pointers crossed through Slime's append_chunk.
  assert(fmt_slime_saw_src(reinterpret_cast<size_t>(sv.data()), sv.size()) == 1);
  assert(fmt_slime_saw_src(reinterpret_cast<size_t>(vec.data()), vec.size()) == 1);
  assert(fmt_slime_append_count() >= 2);
  std::printf("FMT_ZC_OK slime_appends=%llu sv_ptr_match=1 vec_ptr_match=1\n",
              static_cast<unsigned long long>(fmt_slime_append_count()));
  return 0;
}
EOF
clang++ -std=c++17 -O2 -Wall -Wextra -Werror -DFMT_USE_SLIME=1 "$WORK/fmt_zc_probe.cpp" \
  -I"$WORK/fmt/include" "$WORK/fmt_build/libfmt.a" "$WORK/fmt_slime_out/libfmt_slime.a" \
  -o "$WORK/fmt_zc_probe"
"$WORK/fmt_zc_probe"

echo "OSS_CPP_ALL_3_PASS"
