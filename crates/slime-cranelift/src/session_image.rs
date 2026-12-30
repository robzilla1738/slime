//! Reuse verified machine code without sharing mutable runtime state.
use super::*;

/// Immutable code and the exact type indices embedded by Cranelift.
pub struct JitImage {
    epoch: Arc<CodeEpoch>,
    types: Vec<Type>,
    max_call_depth: u32,
}

/// An isolated execution with private globals, allocations and verifier state.
pub struct JitInstance<'a> {
    image: &'a JitImage,
    host: JitHostState,
}

impl LiveSession {
    /// Freeze the active epoch. No live globals or capability handles are copied.
    pub fn into_image(self) -> JitImage {
        JitImage {
            epoch: self.epoch,
            types: self.host.type_pool,
            max_call_depth: self.options.max_call_depth,
        }
    }

    /// Snapshot an immutable [`JitImage`] view of the active epoch while keeping
    /// this session live for incremental hot-swaps across test runs.
    pub fn snapshot_image(&self) -> JitImage {
        JitImage {
            epoch: Arc::clone(&self.epoch),
            types: self.host.type_pool.clone(),
            max_call_depth: self.options.max_call_depth,
        }
    }
}

impl JitImage {
    /// Returns the hot-swap generation frozen in this image.
    pub fn generation(&self) -> u64 {
        self.epoch.generation
    }

    /// Returns the number of distinct finalized code bundles retained by this image.
    pub fn active_module_count(&self) -> usize {
        self.epoch.modules.len()
    }

    /// Returns the verified MIR module backing this image.
    pub fn module(&self) -> &Module {
        &self.epoch.module
    }

    /// Create a fresh host using the same type IDs as the compiled functions.
    pub fn instantiate(&self) -> Result<JitInstance<'_>, CraneliftError> {
        let mut host =
            JitHostState::new_with_verify(Arc::clone(&self.epoch.module), self.epoch.verify_memory)
                .map_err(CraneliftError::Compile)?;
        for ty in &self.types {
            host.intern_type(ty);
        }
        Ok(JitInstance { image: self, host })
    }
}

impl JitInstance<'_> {
    /// Invoke a compiled function with this instance's own capabilities.
    pub fn call(
        &mut self,
        func: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        invoke_on_host(
            &mut self.host,
            &self.image.epoch,
            self.image.max_call_depth,
            func,
            args,
            caps,
        )
    }

    /// Start tracing collection lifetimes.
    pub fn trace_collections(&mut self) {
        self.host.trace_collections();
    }

    /// Return collection counts and release order for fixture validation.
    pub fn collection_releases(
        &self,
    ) -> Result<(u32, Vec<slime_vm::value::CollectionId>), &'static str> {
        self.host.collection_releases()
    }

    /// Drain this instance's output.
    pub fn take_stdout(&mut self) -> String {
        std::mem::take(&mut self.host.stdout)
    }
}
