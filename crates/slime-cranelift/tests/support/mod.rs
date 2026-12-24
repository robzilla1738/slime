//! Opt-in Linux scheduling diagnostics. Samples bracket the timed section.
//! They include probe overhead and never adjust the measured time or deadline.

use slime_cranelift::SwapReport;
use std::fs::File;
use std::io::Read;
use std::time::Duration;

pub struct Probe(Option<File>);

impl Probe {
    pub fn new() -> Self {
        let enabled = std::env::var_os("SLIME_SCHED_TRACE").as_deref() == Some("1".as_ref());
        let file = if enabled && cfg!(target_os = "linux") {
            File::open("/proc/thread-self/schedstat").ok()
        } else {
            None
        };
        Self(file)
    }

    pub fn read(&mut self) -> Option<(u64, u64)> {
        use std::io::Seek;
        let file = self.0.as_mut()?;
        let mut storage = [0; 128];
        file.rewind().ok()?;
        let n = file.read(&mut storage).ok()?;
        let mut fields = std::str::from_utf8(&storage[..n]).ok()?.split_whitespace();
        // The running-time field is only periodically updated. Report the
        // cumulative runnable wait and time-slice count instead.
        let wait = fields.nth(1)?.parse().ok()?;
        let slices = fields.next()?.parse().ok()?;
        Some((wait, slices))
    }

    pub fn between(&mut self, start: Option<(u64, u64)>) -> Option<(Duration, u64)> {
        let (wait, slices) = start?;
        let (end, count) = self.read()?;
        Some((
            Duration::from_nanos(end.checked_sub(wait)?),
            count.checked_sub(slices)?,
        ))
    }
}

pub fn report_swap(report: &SwapReport, scheduling: Option<(Duration, u64)>) {
    eprintln!(
        "swap {} generation={} total={:?} verify={:?} compile={:?} publish={:?} reused_code={} scheduler(wait,slices)={:?}",
        report.func_name,
        report.generation,
        report.total_time,
        report.verify_time,
        report.compile_time,
        report.swap_time,
        report.reused_code,
        scheduling
    );
}
