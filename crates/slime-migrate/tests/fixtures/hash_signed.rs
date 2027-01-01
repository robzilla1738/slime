struct Writer {
    value: u64,
}

impl std::hash::Hasher for Writer {
    fn write(&mut self, bytes: &[u8]) {
        self.value += bytes.len() as u64;
    }

    fn write_u8(&mut self, n: u8) {
        self.value += u64::from(n);
    }

    fn finish(&self) -> u64 {
        self.value
    }
}

fn fill<H>(output: &mut H) -> u64
where
    H: std::hash::Hasher,
{
    output.write_i8(-1);
    output.write_u32(0);
    output.finish()
}

pub fn answer() -> u64 {
    let mut writer = Writer { value: 0 };
    fill(&mut writer)
}
