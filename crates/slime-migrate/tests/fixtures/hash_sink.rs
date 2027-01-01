use core::hash::Hasher as Sink;

struct Meter {
    sum: u64,
}

impl Meter {
    fn finish(self) -> u64 {
        self.sum + 2
    }

    fn write_u64(&mut self, value: u64) {
        self.sum += value * 2;
    }
}

impl Sink for Meter {
    fn finish(&self) -> u64 {
        self.sum
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.sum += u64::from(*byte);
        }
    }

    fn write_u64(&mut self, value: u64) {
        Meter::write_u64(self, value);
    }
}

fn measure<H: Sink>(sink: &mut H) -> u64 {
    sink.write_u16(0x0102);
    sink.write_u64(7);
    sink.write(&[3]);
    sink.finish()
}

pub fn answer() -> u64 {
    let mut sink = Meter { sum: 0 };
    let measured = measure(&mut sink);
    measured + sink.finish()
}
