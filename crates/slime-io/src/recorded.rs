//! Recording adapter forwarding every capability call to a [`CapRecordSink`],
//! logging [`FsMetaToken`] instead of raw `Fs.read` body payloads on the hot path.

use crate::{
    fnv1a64, CapKind, CapRecordSink, FsCap, FsMetaToken, IoErrorKind, IoResult, RecordEvent,
};

/// Wraps any [`FsCap`] implementation and emits metadata-token events to `S`.
pub struct RecordedFs<'a, F, S> {
    inner: &'a mut F,
    sink: &'a mut S,
}

impl<'a, F: FsCap, S: CapRecordSink> RecordedFs<'a, F, S> {
    /// Attaches a flight-recorder sink around `inner`.
    pub fn new(inner: &'a mut F, sink: &'a mut S) -> Self {
        Self { inner, sink }
    }

    fn emit(&mut self, op: u16, arg_hash: u64, status: u16, meta: Option<FsMetaToken>, value: u64) {
        self.sink.record(RecordEvent {
            cap: CapKind::Fs,
            op,
            arg_hash,
            status,
            meta,
            value,
        });
    }
}

fn err_status(e: &IoErrorKind) -> u16 {
    *e as u16
}

impl<F: FsCap, S: CapRecordSink> FsCap for RecordedFs<'_, F, S> {
    fn read(&mut self, path: &str) -> IoResult<Vec<u8>> {
        let ph = fnv1a64(path.as_bytes());
        let meta = self.inner.stat(path).ok();
        match self.inner.read(path) {
            Ok(bytes) => {
                self.emit(1, ph, 0, meta, bytes.len() as u64);
                Ok(bytes)
            }
            Err(e) => {
                self.emit(1, ph, err_status(&e.kind), meta, 0);
                Err(e)
            }
        }
    }

    fn write(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.write(path, data) {
            Ok(()) => {
                let meta = self.inner.stat(path).ok();
                self.emit(2, ph, 0, meta, data.len() as u64);
                Ok(())
            }
            Err(e) => {
                self.emit(2, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn append(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.append(path, data) {
            Ok(()) => {
                let meta = self.inner.stat(path).ok();
                self.emit(3, ph, 0, meta, data.len() as u64);
                Ok(())
            }
            Err(e) => {
                self.emit(3, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> IoResult<()> {
        let ph = fnv1a64(from.as_bytes()) ^ fnv1a64(to.as_bytes()).rotate_left(17);
        match self.inner.rename(from, to) {
            Ok(()) => {
                let meta = self.inner.stat(to).ok();
                self.emit(4, ph, 0, meta, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(4, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn sync(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.sync(path) {
            Ok(()) => {
                let meta = self.inner.stat(path).ok();
                self.emit(5, ph, 0, meta, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(5, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn remove(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.remove(path) {
            Ok(()) => {
                self.emit(6, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(6, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn mkdir_all(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.mkdir_all(path) {
            Ok(()) => {
                self.emit(7, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(7, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn read_dir(&mut self, path: &str) -> IoResult<Vec<String>> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.read_dir(path) {
            Ok(entries) => {
                self.emit(8, ph, 0, None, entries.len() as u64);
                Ok(entries)
            }
            Err(e) => {
                self.emit(8, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn stat(&mut self, path: &str) -> IoResult<FsMetaToken> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.stat(path) {
            Ok(meta) => {
                self.emit(9, ph, 0, Some(meta), meta.size);
                Ok(meta)
            }
            Err(e) => {
                self.emit(9, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }
}
