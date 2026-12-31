//! Program-owned collections retain their creation identity across storage
//! conversions. Host handles are local to a worker, ordinals are session-wide.
use super::{CollectionHandle, JitHostState};
use slime_vm::{value::CollectionId, vm::MAX_COLLECTIONS};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(crate) struct ReleaseLog {
    created: u32,
    released: Vec<CollectionId>,
    incomplete: bool,
}

pub(crate) struct CollectionTrace {
    owners: HashMap<CollectionHandle, CollectionId>,
    log: Arc<Mutex<ReleaseLog>>,
}

impl CollectionTrace {
    pub(crate) fn new(log: &Arc<Mutex<ReleaseLog>>) -> Box<Self> {
        Box::new(Self {
            owners: HashMap::new(),
            log: Arc::clone(log),
        })
    }

    pub(crate) fn create(&mut self, handle: CollectionHandle) {
        let Ok(mut log) = self.log.lock() else { return };
        if log.created as usize == MAX_COLLECTIONS {
            log.incomplete = true;
            return;
        }
        log.created += 1;
        let id = match handle {
            CollectionHandle::Table(_) => CollectionId::Table(log.created),
            CollectionHandle::Columns(_) => CollectionId::Columns(log.created),
        };
        self.owners.insert(handle, id);
    }

    pub(crate) fn convert(&mut self, from: CollectionHandle, to: CollectionHandle) {
        if let Some(id) = self.owners.remove(&from) {
            self.owners.insert(to, id);
        } else if let Ok(mut log) = self.log.lock() {
            log.incomplete = true;
        }
    }

    pub(crate) fn take_owner(&mut self, handle: CollectionHandle) -> Option<CollectionId> {
        self.owners.remove(&handle)
    }

    pub(crate) fn insert_owner(&mut self, handle: CollectionHandle, id: CollectionId) {
        self.owners.insert(handle, id);
    }

    pub(crate) fn release(&mut self, handle: CollectionHandle) {
        let Ok(mut log) = self.log.lock() else { return };
        match self.owners.remove(&handle) {
            Some(id) => log.released.push(id),
            None => log.incomplete = true,
        }
    }
}

impl JitHostState {
    pub(crate) fn trace_collections(&mut self) {
        let log = self.sync.release_log.get_or_init(Arc::default);
        self.collection_trace
            .get_or_insert_with(|| CollectionTrace::new(log));
    }

    pub(crate) fn collection_releases(&self) -> Result<(u32, Vec<CollectionId>), &'static str> {
        let log = self
            .sync
            .release_log
            .get()
            .ok_or("collection tracing disabled")?;
        let log = log.lock().map_err(|_| "collection trace interrupted")?;
        if log.incomplete {
            return Err("collection trace exceeded its limit or has an unknown owner");
        }
        Ok((log.created, log.released.clone()))
    }
}
