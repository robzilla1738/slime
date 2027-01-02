fn inspect(text: &str, marker: char) -> usize {
    if !text.starts_with('π') || !text.ends_with('}') || !text.contains(marker) {
        return 0;
    }
    let edited = text.replace('"', "");
    if edited.contains('"') || !edited.contains('{') {
        return 1;
    }
    let first = text.find(marker).expect("marker");
    let second = text.find('\n').expect("newline");
    first * 10 + second
}

pub fn answer() -> usize {
    inspect("π{\"!\n}", '!') + inspect("π{}", 'x')
}
