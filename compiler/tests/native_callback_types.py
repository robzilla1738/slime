"""A later branch cannot silently replace an inferred payload width."""
import unittest
import reflection_checks


class CallbackTypes(unittest.TestCase):
    check = reflection_checks.Reflection.check

    def optional(self, expression, error=None):
        self.check("""
            fn compute<T>(flag: bool, f: fn(bool) -> Option<T>) -> Option<T> { f(flag) }
            pub fn main() {
                let got = compute(false, |yes| """ + expression + """)
                assert got.is_some()
            }
        """, error)

    def test_unconstrained_arm(self):
        self.optional("if yes { None } else { Some(1u32) }")

    def test_different_payloads(self):
        self.optional('if yes { Some(1u32) } else { Some("invalid") }', "E0301")

    def test_different_match_payloads(self):
        self.optional('match yes { true => Some(7i32), false => Some(7u64) }', "E0301")

    def test_bad_error(self):
        self.check("""
            fn bind<T>(f: fn(bool) -> Result<T,i32>) -> Result<T,i32> { f(false) }
            pub fn main() {
                let got = bind(|yes| if yes { Ok(1i32) } else { Err("wrong") })
                assert got.is_ok()
            }
        """, "E0301")


if __name__ == "__main__":
    unittest.main()
