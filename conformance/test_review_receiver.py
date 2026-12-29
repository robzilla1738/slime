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
