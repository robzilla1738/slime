//! Test-only OS counters. Clock reads bracket the measured wall interval,
//! including a little extra work. They never reduce the observed duration.
use std::time::Duration;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn thread_cpu() -> Option<Duration> {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime writes one timespec into the live, aligned local.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    if status != 0 {
        return None;
    }
    Some(Duration::new(ts.tv_sec.try_into().ok()?, ts.tv_nsec.try_into().ok()?))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn thread_cpu() -> Option<Duration> {
    None
}

#[derive(Clone, Copy, Debug)]
pub struct Events {
    voluntary: libc::c_long,
    involuntary: libc::c_long,
    minor_faults: libc::c_long,
    major_faults: libc::c_long,
}

impl Events {
    #[cfg(target_os = "linux")]
    pub fn read() -> Option<Self> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage receives writable storage for one native rusage.
        if unsafe { libc::getrusage(libc::RUSAGE_THREAD, usage.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: Successful getrusage initialized the caller's output object.
        let usage = unsafe { usage.assume_init() };
        Some(Self {
            voluntary: usage.ru_nvcsw,
            involuntary: usage.ru_nivcsw,
            minor_faults: usage.ru_minflt,
            major_faults: usage.ru_majflt,
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn read() -> Option<Self> {
        None
    }

    pub fn elapsed(self) -> Option<Self> {
        let now = Self::read()?;
        Some(Self {
            voluntary: now.voluntary - self.voluntary,
            involuntary: now.involuntary - self.involuntary,
            minor_faults: now.minor_faults - self.minor_faults,
            major_faults: now.major_faults - self.major_faults,
        })
    }
}
