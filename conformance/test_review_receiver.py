"""An unrelated method with the same spelling cannot certify another type."""

import unittest

import verify


class ReceiverCoverage(unittest.TestCase):
    def test_length_uses_the_declared_receiver(self):
        rows = {row["name"].split("(")[0]: row for row in verify.load_table()["rows"]}
        text = 'pub fn main() { assert "abc".len() == 3usize }'
        self.assertFalse(verify.source_issues(rows["str.len"], text))
        for name in ["Vec<T>.len", "Map<K, V>.len", "String.len", "vec2.len", "Slice.len"]:
            with self.subTest(name=name):
                self.assertTrue(verify.source_issues(rows[name], text))

    def test_other_shared_names(self):
        cases = {
            "String.from_utf8.static": "str.from_utf8.static",
            "Slice.fill.method": "Array.fill.method",
            "ByteSpan.new.static": "StrSpan.new.static",
            "vec4.distance.method": "vec2.distance.method",
            "u32.to_string.method": "i32.to_string.method",
        }
        rows = {row.get("contract_key"): row for row in verify.load_table()["rows"]}
        for wrong, actual in cases.items():
            with self.subTest(row=wrong):
                row = rows["builtin." + actual]
                source = (verify.ROOT / row["cells"]["vm"]["program"]).read_text()
                self.assertFalse(verify.source_issues(row, source))
                self.assertTrue(verify.source_issues(rows["builtin." + wrong], source))

    def test_wrong_type_cannot_supply_the_unguarded_call(self):
        row = next(row for row in verify.load_table()["rows"]
                   if row.get("contract_key") == "builtin.String.len.method")
        source = """
fn measure(value: String) { assert value.len() == 2usize }
pub fn main() {
    let name = "λ"
    assert name.len() == 2usize
    if name.len() > 0usize { measure(String.from(name)) }
}
"""
        self.assertTrue(verify.source_issues(row, source))
        direct = source.replace("if name.len() > 0usize { measure(String.from(name)) }",
                                "measure(String.from(name))")
        self.assertFalse(verify.source_issues(row, direct))
