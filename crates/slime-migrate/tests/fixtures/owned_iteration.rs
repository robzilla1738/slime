struct Bag {
    digits: Vec<i32>,
    tag: i32,
}

impl IntoIterator for Bag {
    type Item = i32;
    type IntoIter = std::vec::IntoIter<i32>;

    fn into_iter(self) -> Self::IntoIter {
        self.digits.into_iter()
    }
}

fn bag() -> Bag {
    let mut digits: Vec<i32> = Vec::new();
    digits.push(4);
    digits.push(2);
    Bag { digits, tag: 9 }
}

pub fn answer() -> i32 {
    let values = bag();
    let mut n = values.tag;
    for digit in values {
        n = n * 10 + digit;
    }
    let mut partial = bag().into_iter();
    n = n * 10 + partial.next().unwrap();
    for digit in partial {
        n = n * 10 + digit;
    }
    for digit in bag().into_iter() {
        n = n * 10 + digit;
    }
    n
}
