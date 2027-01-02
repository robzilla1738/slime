//! Instance-local registry state shared by the interpreter and JIT.
//! Synchronization belongs to the owner. A JIT worker holds its instance
//! mutex throughout the check and transfer. VM instructions run serially.
use std::collections::HashMap;

use crate::HandleOp;

/// Slots store the caller's exact source type tag and an owned value.
/// An empty entry is an outstanding lease. Retired keys never re-enter
/// circulation, including when the key space is exhausted.
#[derive(Clone, Debug)]
pub struct Handles<T, Spare = ()> {
    pub last_key: u64,
    pub slots: HashMap<u64, Slot<T, Spare>>,
}

/// The JIT can keep its empty payload buffer while a value is checked out.
/// The interpreter moves Values directly and needs no spare storage.
#[derive(Clone, Debug)]
pub struct Slot<T, Spare = ()> {
    pub tag: u32,
    pub value: Option<T>,
    pub spare: Spare,
}

impl<T, Spare> Default for Handles<T, Spare> {
    fn default() -> Self {
        Self {
            last_key: 0,
            slots: HashMap::new(),
        }
    }
}

impl<T, Spare: Default> Handles<T, Spare> {
    /// Move only when the key, type, state and caller's slot all match.
    /// A failed publication must preserve the caller's original value.
    pub fn exchange<E>(
        &mut self,
        op: HandleOp,
        tag: u32,
        key: u64,
        occupied: bool,
        transfer: impl FnOnce(&mut Option<T>, &mut Spare) -> Result<bool, E>,
    ) -> Result<u64, E> {
        if tag == 0 || occupied != op.deposits() {
            return Ok(0);
        }
        if op == HandleOp::Publish {
            let Some(next) = self.last_key.checked_add(1) else {
                return Ok(0);
            };
            let mut value = None;
            let mut spare = Spare::default();
            if self.slots.try_reserve(1).is_err() || !transfer(&mut value, &mut spare)? {
                return Ok(0);
            }
            debug_assert!(value.is_some());
            self.last_key = next;
            self.slots.insert(next, Slot { tag, value, spare });
            return Ok(next);
        }
        let Some(Slot {
            tag: actual,
            value,
            spare,
        }) = self.slots.get_mut(&key)
        else {
            return Ok(0);
        };
        if *actual != tag || value.is_some() == occupied || !transfer(value, spare)? {
            return Ok(0);
        }
        debug_assert_eq!(value.is_some(), occupied);
        if op == HandleOp::Retire {
            self.slots.remove(&key);
        }
        Ok(1)
    }
}
