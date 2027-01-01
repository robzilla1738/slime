use core::iter::IntoIterator as Consume;
struct Bag<T> {
    parts: Vec<T>,
}
impl<T> Consume for Bag<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;
    fn into_iter(self) -> Self::IntoIter {
        self.parts.into_iter()
    }
}
pub fn answer() -> usize {
    let parts: Vec<String> = vec![String::from("a"), String::from("hi")];
    let bag: Bag<String> = Bag { parts };
    let mut n = 0usize;
    for item in bag {
        n = n * 10usize + item.len();
    }
    n
}
