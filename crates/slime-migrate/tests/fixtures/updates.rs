#[derive(Clone, Copy, Default)]
pub struct Config {
    pub window: i32,
    pub stride: i32,
    pub limit: i32,
}
pub struct Holder {
    pub config: Config,
}
pub fn next(i: &mut i32) -> Holder {
    *i += 1;
    Holder {
        config: Config {
            window: 9,
            stride: *i,
            limit: *i,
        },
    }
}

#[test]
fn ordered_defaults() {
    let mut n = 1;
    let cfg = Config {
        window: n,
        ..next(&mut n).config
    };
    assert_eq!(n, 2);
    assert_eq!(cfg.window, 1);
    assert_eq!(cfg.stride, 2);
    assert_eq!(cfg.limit, 2);
    let other = Config {
        limit: 7,
        ..Default::default()
    };
    assert_eq!(other.stride, 0);
    assert_eq!(other.limit, 7);
}

#[test]
fn defaults_and_calls() {
    let mut count = 4;
    let other = Config {
        window: 7,
        ..Config::default()
    };
    assert_eq!(other.window, 7);
    assert_eq!(other.stride, 0);
    let result = Config {
        stride: 10,
        ..next(&mut count).config
    };
    assert_eq!(result.limit, 5);
    assert_eq!(result.stride, 10);
    assert_eq!(count, 5);
}

#[test]
#[expect(
    clippy::needless_update,
    reason = "the update has an observable side effect even with no inherited fields"
)]
fn all_explicit_fields_still_evaluate_the_base() {
    let mut calls = 0;
    let result = Config {
        window: calls,
        stride: 6,
        limit: 7,
        ..next(&mut calls).config
    };
    assert_eq!(calls, 1);
    assert_eq!(result.window, 0);
    assert_eq!(result.limit, 7);
}

pub struct Batch {
    pub size: u32,
    pub retries: u32,
}
impl Default for Batch {
    fn default() -> Self {
        Self {
            size: 4096,
            retries: 3,
        }
    }
}
#[test]
fn handwritten_defaults() {
    let settings = Batch {
        size: 256,
        ..std::default::Default::default()
    };
    assert_eq!(settings.retries, 3);
    assert_eq!(settings.size, 256);
    let defaults = Batch::default();
    assert_eq!(defaults.size, 4096);
}
