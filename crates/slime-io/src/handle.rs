//! Generation-counted logical handle table (`u64((gen << 32) | slot)`).
//!
//! Matches `contracts/v007_ops.toml`:
//! - `slot >= 1` and `generation >= 1`; `0` is never a valid handle.
//! - Closed slots increment their generation before reuse so stale handles fail
//!   with [`IoErrorKind::StaleHandle`].
//! - Reaching `u32::MAX` generations on a slot retires it permanently or reports
//!   [`IoErrorKind::LimitExceeded`] when no reusable slot remains (no wraparound!).
//! - Never exposes raw OS file descriptors or heap addresses.

use crate::{IoError, IoErrorKind, IoResult};

/// Packed 64-bit logical handle (`(generation << 32) | slot`, both `>= 1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct HandleId(pub u64);

impl HandleId {
    /// Invalid sentinel handle (`0`).
    pub const INVALID: Self = Self(0);

    /// Packs non-zero `generation` and `slot` into a logical [`HandleId`].
    pub const fn pack(slot: u32, generation: u32) -> Self {
        Self(((generation as u64) << 32) | (slot as u64))
    }

    /// Returns the 1-based slot index.
    pub const fn slot(self) -> u32 {
        self.0 as u32
    }

    /// Returns the 1-based generation counter.
    pub const fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }

    /// Returns `true` if both `slot` and `generation` are non-zero.
    pub const fn is_valid(self) -> bool {
        self.slot() != 0 && self.generation() != 0
    }

    /// Returns the raw packed wire representation.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Debug)]
struct SlotEntry<T> {
    generation: u32,
    exhausted: bool,
    value: Option<T>,
}

/// Pure safe Rust generational slot table with explicit leak and exhaustion tracking.
#[derive(Debug)]
pub struct HandleTable<T> {
    slots: Vec<SlotEntry<T>>,
    live: usize,
    max_live: usize,
}

impl<T> HandleTable<T> {
    /// Creates a new handle table allowing at most `max_live` concurrent live entries.
    pub fn new(max_live: usize) -> Self {
        Self {
            slots: Vec::new(),
            live: 0,
            max_live: max_live.max(1),
        }
    }

    /// Current number of live handles.
    pub fn live_count(&self) -> usize {
        self.live
    }

    /// Configured maximum concurrent live handles.
    pub fn max_live(&self) -> usize {
        self.max_live
    }

    /// Updates the maximum concurrent live handle cap.
    pub fn set_max_live(&mut self, max_live: usize) {
        self.max_live = max_live.max(1);
    }

    /// Inserts `value` and returns its unique logical [`HandleId`].
    pub fn insert(&mut self, value: T) -> IoResult<HandleId> {
        if self.live >= self.max_live {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                format!("handle limit {} reached", self.max_live),
            ));
        }
        for (idx, entry) in self.slots.iter_mut().enumerate() {
            if entry.value.is_none() && !entry.exhausted {
                let slot = u32::try_from(idx + 1).map_err(|_| {
                    IoError::new(IoErrorKind::LimitExceeded, "handle slot table exhausted")
                })?;
                let gen = entry.generation;
                entry.value = Some(value);
                self.live += 1;
                return Ok(HandleId::pack(slot, gen));
            }
        }
        let next_slot = u32::try_from(self.slots.len() + 1).map_err(|_| {
            IoError::new(IoErrorKind::LimitExceeded, "handle slot table exhausted")
        })?;
        self.slots.push(SlotEntry {
            generation: 1,
            exhausted: false,
            value: Some(value),
        });
        self.live += 1;
        Ok(HandleId::pack(next_slot, 1))
    }

    /// Borrows the live value identified by `id`.
    pub fn get(&self, id: HandleId) -> IoResult<&T> {
        let entry = self.entry(id)?;
        entry
            .value
            .as_ref()
            .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "handle already closed"))
    }

    /// Mutably borrows the live value identified by `id`.
    pub fn get_mut(&mut self, id: HandleId) -> IoResult<&mut T> {
        let entry = self.entry_mut(id)?;
        entry
            .value
            .as_mut()
            .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "handle already closed"))
    }

    /// Removes `id`, bumps its slot generation (retiring it at `u32::MAX`), and returns the value.
    pub fn remove(&mut self, id: HandleId) -> IoResult<T> {
        let entry = self.entry_mut(id)?;
        let value = entry
            .value
            .take()
            .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "handle already closed"))?;
        if entry.generation == u32::MAX {
            entry.exhausted = true;
        } else {
            entry.generation += 1;
        }
        self.live -= 1;
        Ok(value)
    }

    /// Removes and returns all currently live `(HandleId, T)` entries, invalidating every handle.
    pub fn drain_all(&mut self) -> Vec<(HandleId, T)> {
        let mut out = Vec::with_capacity(self.live);
        for (idx, entry) in self.slots.iter_mut().enumerate() {
            if let Some(value) = entry.value.take() {
                let id = HandleId::pack((idx + 1) as u32, entry.generation);
                if entry.generation == u32::MAX {
                    entry.exhausted = true;
                } else {
                    entry.generation += 1;
                }
                self.live -= 1;
                out.push((id, value));
            }
        }
        out
    }

    fn entry(&self, id: HandleId) -> IoResult<&SlotEntry<T>> {
        if !id.is_valid() {
            return Err(IoError::new(IoErrorKind::StaleHandle, "invalid handle id 0"));
        }
        let idx = (id.slot() - 1) as usize;
        let entry = self
            .slots
            .get(idx)
            .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "unknown handle slot"))?;
        if entry.exhausted || entry.value.is_none() || entry.generation != id.generation() {
            return Err(IoError::new(
                IoErrorKind::StaleHandle,
                "stale or closed handle generation",
            ));
        }
        Ok(entry)
    }

    fn entry_mut(&mut self, id: HandleId) -> IoResult<&mut SlotEntry<T>> {
        if !id.is_valid() {
            return Err(IoError::new(IoErrorKind::StaleHandle, "invalid handle id 0"));
        }
        let idx = (id.slot() - 1) as usize;
        let entry = self
            .slots
            .get_mut(idx)
            .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "unknown handle slot"))?;
        if entry.exhausted || entry.value.is_none() || entry.generation != id.generation() {
            return Err(IoError::new(
                IoErrorKind::StaleHandle,
                "stale or closed handle generation",
            ));
        }
        Ok(entry)
    }
}
