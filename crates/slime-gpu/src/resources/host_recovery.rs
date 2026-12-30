//! Host mutations, mappings, readbacks, cancellation, fence completion, and device loss.

use super::*;

impl GpuResourceTracker {
    /// Inspect the exact blockers governing when CPU mutation of `span` becomes legal.
    pub fn legal_cpu_mutation_point(
        &self,
        handle: DeviceBufferHandle,
        span: ByteSpan,
    ) -> Result<CpuMutationReadiness, GpuError> {
        let desc = self.validate_live_handle(handle, "legal_cpu_mutation_point")?;
        span.validate_within(desc.byte_size, "legal_cpu_mutation_point")?;
        let sub_span = SubresourceSpan::Bytes(span);
        let mut out = CpuMutationReadiness {
            device_lost: self.lost_reason.is_some(),
            ..CpuMutationReadiness::default()
        };
        for sub in self.submissions.values() {
            if sub.touched_buffers.contains(&handle.id)
                && sub.accesses.iter().any(|a| a.span.overlaps(sub_span))
            {
                if sub.abandoned {
                    out.blocking_abandoned.push(sub.handle.fence);
                } else {
                    out.blocking_fences.push(sub.handle.fence);
                }
            }
        }
        for (&enc_id, enc) in &self.encoders {
            if enc.touched_buffers.contains(&handle.id)
                && enc.accesses.iter().any(|a| a.span.overlaps(sub_span))
            {
                out.blocking_encoders.push(EncoderId(enc_id));
            }
        }
        for (&map_id, map) in &self.host_maps {
            if map.handle.buffer.id == handle.id && map.handle.span.overlaps(span) {
                out.blocking_maps.push(map_id);
            }
        }
        for (&rb_id, rb) in &self.readbacks {
            if rb.buffer.id == handle.id && rb.span.overlaps(span) {
                out.blocking_readbacks.push(rb_id);
            }
        }
        Ok(out)
    }

    /// Validate a direct CPU write to `span`, rejecting in-flight GPU or active map overlaps.
    pub fn host_write(&self, handle: DeviceBufferHandle, span: ByteSpan) -> Result<(), GpuError> {
        let desc = self.validate_live_handle(handle, "host_write")?;
        span.validate_within(desc.byte_size, "host_write")?;
        let allowed = desc.usage.contains(BufferUsage::HOST_WRITE)
            || desc.usage.contains(BufferUsage::MAP_WRITE)
            || (desc.memory != MemoryKind::StagingReadback
                && desc.usage.contains(BufferUsage::COPY_DST));
        if !allowed {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "host_write",
                format!("buffer `{}` is not writable by the host", desc.label),
            ));
        }
        let readiness = self.legal_cpu_mutation_point(handle, span)?;
        if !readiness.blocking_maps.is_empty() {
            return Err(GpuError::with_context(
                GpuErrorKind::HostMapConflict,
                "host_write",
                format!(
                    "span [{}, +{}) overlaps active host map {:?}",
                    span.offset, span.len, readiness.blocking_maps
                ),
            ));
        }
        if !readiness.blocking_fences.is_empty()
            || !readiness.blocking_abandoned.is_empty()
            || !readiness.blocking_encoders.is_empty()
            || !readiness.blocking_readbacks.is_empty()
        {
            return Err(GpuError::with_context(
                GpuErrorKind::InFlightHazard,
                "host_write",
                format!(
                    "host write before GPU completion on `{}` (fences={:?}, retiring={:?}, encoders={:?}, readbacks={:?})",
                    desc.label,
                    readiness.blocking_fences,
                    readiness.blocking_abandoned,
                    readiness.blocking_encoders,
                    readiness.blocking_readbacks
                ),
            ));
        }
        Ok(())
    }

    /// Validate a direct CPU read of `span`, allowing concurrent GPU reads and disjoint writes.
    pub fn host_read(&self, handle: DeviceBufferHandle, span: ByteSpan) -> Result<(), GpuError> {
        let desc = self.validate_live_handle(handle, "host_read")?;
        span.validate_within(desc.byte_size, "host_read")?;
        if desc.memory == MemoryKind::DeviceLocal && !desc.usage.contains(BufferUsage::MAP_READ) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "host_read",
                format!(
                    "device-local buffer `{}` requires staging readback before host read",
                    desc.label
                ),
            ));
        }
        let sub_span = SubresourceSpan::Bytes(span);
        for map in self.host_maps.values() {
            if map.handle.buffer.id == handle.id
                && map.handle.access == HostMapAccess::Write
                && map.handle.span.overlaps(span)
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::HostMapConflict,
                    "host_read",
                    format!("span overlaps active write map {}", map.handle.id),
                ));
            }
        }
        for sub in self.submissions.values() {
            if sub.touched_buffers.contains(&handle.id)
                && sub
                    .accesses
                    .iter()
                    .any(|a| a.access == GpuAccessMode::ReadWrite && a.span.overlaps(sub_span))
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::InFlightHazard,
                    "host_read",
                    format!(
                        "host read overlaps in-flight GPU write on queue {:?} fence {}",
                        sub.handle.fence.queue, sub.handle.fence.value
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Map `span` for host read or exclusive host write, retaining a consumer lease until unmap.
    pub fn map_buffer(
        &mut self,
        handle: DeviceBufferHandle,
        span: ByteSpan,
        access: HostMapAccess,
    ) -> Result<HostMapHandle, GpuError> {
        let desc = self.validate_live_handle(handle, "map_buffer")?.clone();
        span.validate_within(desc.byte_size, "map_buffer")?;
        if desc.memory == MemoryKind::DeviceLocal {
            return Err(GpuError::with_context(
                GpuErrorKind::HostMapConflict,
                "map_buffer",
                format!("device-local buffer `{}` cannot be host-mapped", desc.label),
            ));
        }
        let need_flag = match access {
            HostMapAccess::Read => BufferUsage::MAP_READ,
            HostMapAccess::Write => BufferUsage::MAP_WRITE,
        };
        if !desc.usage.contains(need_flag) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "map_buffer",
                format!("buffer `{}` lacks {:?} map usage", desc.label, access),
            ));
        }
        for map in self.host_maps.values() {
            if map.handle.buffer.id == handle.id
                && map.handle.span.overlaps(span)
                && (access == HostMapAccess::Write || map.handle.access == HostMapAccess::Write)
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::HostMapConflict,
                    "map_buffer",
                    format!("mapping conflicts with active host map {}", map.handle.id),
                ));
            }
        }
        let sub_span = SubresourceSpan::Bytes(span);
        for sub in self.submissions.values() {
            if sub.touched_buffers.contains(&handle.id)
                && sub.accesses.iter().any(|a| {
                    a.span.overlaps(sub_span)
                        && (access == HostMapAccess::Write
                            || a.access == GpuAccessMode::ReadWrite
                            || sub.abandoned)
                })
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::InFlightHazard,
                    "map_buffer",
                    format!(
                        "mapping overlaps in-flight submission on queue {:?} fence {}",
                        sub.handle.fence.queue, sub.handle.fence.value
                    ),
                ));
            }
        }
        if access == HostMapAccess::Write {
            for (&enc_id, enc) in &self.encoders {
                if enc.touched_buffers.contains(&handle.id)
                    && enc.accesses.iter().any(|a| a.span.overlaps(sub_span))
                {
                    return Err(GpuError::with_context(
                        GpuErrorKind::InFlightHazard,
                        "map_buffer",
                        format!("write map overlaps pending encoder {enc_id}"),
                    ));
                }
            }
            for (&rb_id, rb) in &self.readbacks {
                if rb.buffer.id == handle.id && rb.span.overlaps(span) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::InFlightHazard,
                        "map_buffer",
                        format!("write map overlaps unconsumed readback {rb_id}"),
                    ));
                }
            }
        }
        let id = self.next_map_id;
        self.next_map_id = self.next_map_id.checked_add(1).ok_or_else(|| {
            GpuError::with_context(GpuErrorKind::OutOfMemory, "map_buffer", "map IDs exhausted")
        })?;
        let map_handle = HostMapHandle {
            id,
            buffer: handle,
            span,
            access,
        };
        self.host_maps.insert(
            id,
            HostMapRecord {
                handle: map_handle,
                released_on_loss: false,
            },
        );
        self.slots[handle.id as usize]
            .live
            .as_mut()
            .expect("validated live buffer")
            .consumers
            .insert(ConsumerKey::HostMap(id));
        Ok(map_handle)
    }

    /// Validate a host write through an active exclusive write mapping.
    pub fn write_mapped(
        &self,
        map: HostMapHandle,
        rel_offset: u64,
        len: u64,
    ) -> Result<(), GpuError> {
        self.ensure_device_alive("write_mapped")?;
        let rec = self.validate_map(map, "write_mapped")?;
        if rec.handle.access != HostMapAccess::Write {
            return Err(GpuError::with_context(
                GpuErrorKind::HostMapConflict,
                "write_mapped",
                format!("map {} is read-only", map.id),
            ));
        }
        let rel = ByteSpan::new(rel_offset, len);
        rel.validate_within(rec.handle.span.len, "write_mapped")?;
        Ok(())
    }

    /// Release an active host mapping, freeing the buffer if it was the last consumer.
    pub fn unmap_buffer(&mut self, map: HostMapHandle) -> Result<Option<DeviceBufferHandle>, GpuError> {
        if map.buffer.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                "unmap_buffer",
                "host map belongs to a lost device epoch",
            ));
        }
        let Some(rec) = self.host_maps.remove(&map.id) else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "unmap_buffer",
                format!("host map {} is stale or already unmapped", map.id),
            ));
        };
        if rec.handle != map {
            self.host_maps.insert(map.id, rec);
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "unmap_buffer",
                "host map metadata mismatch",
            ));
        }
        self.remove_consumer(map.buffer.id, ConsumerKey::HostMap(map.id));
        let freed = self.try_free_slot(map.buffer.id);
        if rec.released_on_loss {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                "unmap_buffer",
                "host map was invalidated by device loss",
            ));
        }
        Ok(freed)
    }

    /// Register a readback handle tied to `submission` and `buffer`'s current generation.
    pub fn begin_readback(
        &mut self,
        submission: SubmissionHandle,
        buffer: DeviceBufferHandle,
        span: ByteSpan,
    ) -> Result<ReadbackHandle, GpuError> {
        self.ensure_device_alive("begin_readback")?;
        let desc = self.validate_live_handle(buffer, "begin_readback")?;
        span.validate_within(desc.byte_size, "begin_readback")?;
        if submission.fence.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "begin_readback",
                "readback requested for a submission from an abandoned device epoch",
            ));
        }
        if submission.fence.value == 0 {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "begin_readback",
                "fence value must be positive (>= 1)",
            ));
        }
        if self.is_fence_abandoned(submission.fence.queue, submission.fence.value) {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "begin_readback",
                format!(
                    "submission {} on queue {:?} fence {} was cancelled",
                    submission.id, submission.fence.queue, submission.fence.value
                ),
            ));
        }
        let last_submitted = self
            .queues
            .get(&submission.fence.queue)
            .map_or(0, |q| q.next_fence.saturating_sub(1));
        if submission.fence.value > last_submitted {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "begin_readback",
                "readback references an unsubmitted fence token",
            ));
        }
        let verified_submission = if let Some(sub) = self.submissions.get(&submission.id) {
            sub.handle == submission
        } else if self.completed_fence(submission.fence.queue) >= submission.fence.value {
            self.recent_completed_submissions.contains(&submission)
        } else {
            false
        };
        if !verified_submission {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "begin_readback",
                format!(
                    "submission handle ({}, {:?}, {}) does not match any live or recent completed submission",
                    submission.id, submission.fence.queue, submission.fence.value
                ),
            ));
        }
        let id = self.next_readback_id;
        self.next_readback_id = self.next_readback_id.checked_add(1).ok_or_else(|| {
            GpuError::with_context(GpuErrorKind::OutOfMemory, "begin_readback", "readback IDs exhausted")
        })?;
        self.readbacks.insert(
            id,
            ReadbackRecord {
                buffer,
                span,
                submission,
            },
        );
        self.slots[buffer.id as usize]
            .live
            .as_mut()
            .expect("validated live buffer")
            .consumers
            .insert(ConsumerKey::Readback(id));
        Ok(ReadbackHandle {
            id,
            buffer,
            span,
            submission,
        })
    }

    /// Consume a completed readback, rejecting pending, stale, or abandoned generations.
    pub fn finish_readback(
        &mut self,
        readback: ReadbackHandle,
    ) -> Result<Option<DeviceBufferHandle>, GpuError> {
        if readback.submission.fence.epoch != self.epoch || readback.buffer.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "finish_readback",
                "readback belongs to an abandoned device epoch",
            ));
        }
        if self.is_fence_abandoned_exact(readback.submission.fence.queue, readback.submission.fence.value)
        {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "finish_readback",
                format!(
                    "readback from cancelled submission {} (queue {:?} fence {}) rejected",
                    readback.submission.id,
                    readback.submission.fence.queue,
                    readback.submission.fence.value
                ),
            ));
        }
        let Some(rec) = self.readbacks.get(&readback.id) else {
            let wm = self
                .abandoned_watermarks
                .get(&readback.submission.fence.queue)
                .copied()
                .unwrap_or(0);
            if readback.submission.fence.value <= wm {
                return Err(GpuError::with_context(
                    GpuErrorKind::AbandonedGeneration,
                    "finish_readback",
                    format!(
                        "readback {} falls at or below compacted abandoned watermark {wm}",
                        readback.id
                    ),
                ));
            }
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "finish_readback",
                format!("readback {} was already consumed or cancelled", readback.id),
            ));
        };
        if rec.buffer != readback.buffer
            || rec.span != readback.span
            || rec.submission != readback.submission
        {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "finish_readback",
                "readback metadata mismatch",
            ));
        }
        let gen_matches = self
            .slots
            .get(readback.buffer.id as usize)
            .and_then(|s| s.live.as_ref())
            .is_some_and(|b| b.generation == readback.buffer.generation);
        if !gen_matches {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "finish_readback",
                format!(
                    "buffer slot {} generation {} is no longer current",
                    readback.buffer.id, readback.buffer.generation
                ),
            ));
        }
        if self.completed_fence(readback.submission.fence.queue) < readback.submission.fence.value {
            return Err(GpuError::with_context(
                GpuErrorKind::InFlightHazard,
                "finish_readback",
                format!(
                    "readback before completion of queue {:?} fence {}",
                    readback.submission.fence.queue, readback.submission.fence.value
                ),
            ));
        }
        let sub_span = SubresourceSpan::Bytes(readback.span);
        for sub in self.submissions.values() {
            if sub.touched_buffers.contains(&readback.buffer.id)
                && sub
                    .accesses
                    .iter()
                    .any(|a| a.access == GpuAccessMode::ReadWrite && a.span.overlaps(sub_span))
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::InFlightHazard,
                    "finish_readback",
                    format!(
                        "readback span overlaps newer in-flight GPU write on queue {:?} fence {}",
                        sub.handle.fence.queue, sub.handle.fence.value
                    ),
                ));
            }
        }
        for map in self.host_maps.values() {
            if map.handle.buffer.id == readback.buffer.id
                && map.handle.access == HostMapAccess::Write
                && map.handle.span.overlaps(readback.span)
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::HostMapConflict,
                    "finish_readback",
                    format!("readback span overlaps active write map {}", map.handle.id),
                ));
            }
        }
        self.readbacks.remove(&readback.id);
        self.remove_consumer(readback.buffer.id, ConsumerKey::Readback(readback.id));
        Ok(self.try_free_slot(readback.buffer.id))
    }

    /// Cancel an unconsumed readback and release its consumer lease.
    pub fn cancel_readback(
        &mut self,
        readback: ReadbackHandle,
    ) -> Result<Option<DeviceBufferHandle>, GpuError> {
        let Some(rec) = self.readbacks.get(&readback.id) else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "cancel_readback",
                format!("readback {} is stale or already removed", readback.id),
            ));
        };
        if rec.buffer != readback.buffer
            || rec.span != readback.span
            || rec.submission != readback.submission
        {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "cancel_readback",
                "readback metadata mismatch",
            ));
        }
        let rec = self.readbacks.remove(&readback.id).expect("checked readback");
        self.remove_consumer(rec.buffer.id, ConsumerKey::Readback(readback.id));
        Ok(self.try_free_slot(rec.buffer.id))
    }

    /// Cancel an in-flight submission and transitively invalidate dependent submissions.
    ///
    /// Immediately marks the submission (and any downstream ordered consumer whose inputs
    /// overlap a written span) abandoned so readbacks and waits fail with
    /// `E_GPU_ABANDONED_GENERATION`, while keeping device bytes pinned until hardware
    /// fence retirement completes.
    pub fn cancel_submission(&mut self, submission: SubmissionHandle) -> Result<CancelReport, GpuError> {
        if submission.fence.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "cancel_submission",
                "submission belongs to an abandoned device epoch",
            ));
        }
        let Some(sub) = self.submissions.get_mut(&submission.id) else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "cancel_submission",
                format!("submission {} is already retired", submission.id),
            ));
        };
        if sub.handle != submission {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "cancel_submission",
                "submission handle mismatch",
            ));
        }
        if sub.abandoned {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "cancel_submission",
                format!("submission {} was already cancelled", submission.id),
            ));
        }
        sub.abandoned = true;
        let mut newly_abandoned = vec![(
            sub.handle,
            sub.accesses
                .iter()
                .filter(|a| a.access == GpuAccessMode::ReadWrite)
                .map(|a| (a.buffer.id, a.span))
                .collect::<Vec<_>>(),
        )];
        let mut touched = sub.touched_buffers.clone();
        self.record_abandoned_fence(submission.fence.queue, submission.fence.value);
        self.total_cancellations += 1;

        // Transitively invalidate FIFO and cross-queue consumers reading/writing spans
        // produced by any cancelled submission.
        let mut cascaded_submissions = Vec::new();
        let mut abandoned_sub_ids = vec![submission.id];
        let mut cursor = 0usize;
        while cursor < newly_abandoned.len() {
            let (prod_handle, prod_writes) = newly_abandoned[cursor].clone();
            cursor += 1;
            if prod_writes.is_empty() {
                continue;
            }
            let dep_ids: Vec<u64> = self
                .submissions
                .iter()
                .filter(|(_, s)| {
                    if s.abandoned {
                        return false;
                    }
                    let ordered_after = s
                        .frontier
                        .get(&prod_handle.fence.queue)
                        .copied()
                        .unwrap_or(0)
                        >= prod_handle.fence.value;
                    ordered_after
                        && s.accesses.iter().any(|a| {
                            prod_writes
                                .iter()
                                .any(|&(pid, pspan)| pid == a.buffer.id && pspan.overlaps(a.span))
                        })
                })
                .map(|(&id, _)| id)
                .collect();
            for dep_id in dep_ids {
                let (dep_handle, dep_writes, dep_touched) = {
                    let dep = self.submissions.get_mut(&dep_id).expect("dep submission");
                    dep.abandoned = true;
                    (
                        dep.handle,
                        dep.accesses
                            .iter()
                            .filter(|a| a.access == GpuAccessMode::ReadWrite)
                            .map(|a| (a.buffer.id, a.span))
                            .collect::<Vec<_>>(),
                        dep.touched_buffers.clone(),
                    )
                };
                self.record_abandoned_fence(dep_handle.fence.queue, dep_handle.fence.value);
                self.total_cancellations += 1;
                touched.extend(dep_touched);
                cascaded_submissions.push(dep_handle);
                abandoned_sub_ids.push(dep_id);
                newly_abandoned.push((dep_handle, dep_writes));
            }
        }

        // Drop readback consumer leases tied to abandoned submissions so callers that
        // drop failed ReadbackHandles cannot leak device memory.
        let dead_rbs: Vec<(u64, u32)> = self
            .readbacks
            .iter()
            .filter(|(_, r)| abandoned_sub_ids.contains(&r.submission.id))
            .map(|(&id, r)| (id, r.buffer.id))
            .collect();
        for (rb_id, buf_id) in &dead_rbs {
            self.readbacks.remove(rb_id);
            self.remove_consumer(*buf_id, ConsumerKey::Readback(*rb_id));
        }
        let retiring_bytes = touched
            .iter()
            .filter_map(|&id| self.slots.get(id as usize)?.live.as_ref())
            .map(|b| b.desc.byte_size)
            .sum();
        Ok(CancelReport {
            submission,
            cascaded_submissions,
            invalidated_readbacks: dead_rbs.len(),
            retiring_bytes,
        })
    }

    /// Advance `queue`'s completed fence, retiring submissions and freeing buffers whose
    /// last real consumer finished.
    pub fn complete_fence(
        &mut self,
        queue: QueueId,
        value: u64,
    ) -> Result<CompletionReport, GpuError> {
        self.ensure_device_alive("complete_fence")?;
        if value == 0 {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "complete_fence",
                "fence value must be positive (>= 1)",
            ));
        }
        let qstate = self.queues.entry(queue).or_default();
        let last_submitted = qstate.next_fence.saturating_sub(1);
        if value > last_submitted {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "complete_fence",
                format!("cannot complete unsubmitted fence {value} on queue {queue:?} (latest {last_submitted})"),
            ));
        }
        if value <= qstate.completed_fence {
            return Ok(CompletionReport::default());
        }
        qstate.completed_fence = value;

        let done_ids: Vec<u64> = self
            .submissions
            .iter()
            .filter(|(_, s)| s.handle.fence.queue == queue && s.handle.fence.value <= value)
            .map(|(&id, _)| id)
            .collect();
        let mut report = CompletionReport::default();
        let mut freed_set = BTreeSet::new();
        for id in done_ids {
            let sub = self.submissions.remove(&id).expect("collected submission");
            for buf_id in sub.touched_buffers {
                self.remove_consumer(buf_id, ConsumerKey::Submission(id));
                if let Some(handle) = self.try_free_slot(buf_id) {
                    if freed_set.insert(handle) {
                        report.freed_buffers.push(handle);
                    }
                }
            }
            if sub.abandoned {
                report.retired_abandoned.push(sub.handle);
            } else {
                self.record_completed_submission(sub.handle);
                report.retired_completed.push(sub.handle);
            }
        }
        self.compact_abandoned_fences(queue);
        Ok(report)
    }

    /// Advance a fence using its stamped [`FenceToken`], rejecting late callbacks from
    /// abandoned epochs without mutating live state.
    pub fn complete_fence_token(&mut self, token: FenceToken) -> Result<CompletionReport, GpuError> {
        if token.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::AbandonedGeneration,
                "complete_fence_token",
                format!(
                    "late completion callback for epoch {} ignored on active epoch {}",
                    token.epoch.0, self.epoch.0
                ),
            ));
        }
        self.complete_fence(token.queue, token.value)
    }

    /// Transition the current epoch into the lost state, abandoning all in-flight work
    /// and invalidating active host mappings.
    pub fn mark_device_lost(&mut self, reason: impl Into<String>) -> DeviceLossReport {
        self.lost_reason = Some(reason.into());
        self.total_device_losses += 1;
        let mut abandoned_submissions = 0usize;
        let mut pairs = Vec::new();
        for sub in self.submissions.values_mut() {
            if !sub.abandoned {
                sub.abandoned = true;
                abandoned_submissions += 1;
                pairs.push((sub.handle.fence.queue, sub.handle.fence.value));
            }
        }
        for (q, v) in pairs {
            self.record_abandoned_fence(q, v);
        }
        self.readbacks.clear();
        let invalidated_maps = self.host_maps.len();
        for map in self.host_maps.values_mut() {
            map.released_on_loss = true;
        }
        DeviceLossReport {
            lost_epoch: self.epoch,
            abandoned_submissions,
            invalidated_maps,
            orphaned_bytes: self.live_bytes,
        }
    }

    /// Recover from device loss by advancing to a fresh [`DeviceEpoch`] and reclaiming
    /// orphaned resources from the destroyed context.
    pub fn recover_device(&mut self) -> Result<DeviceRecoveryReport, GpuError> {
        if self.lost_reason.is_none() {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "recover_device",
                "device is not currently lost",
            ));
        }
        let lost_epoch = self.epoch;
        let new_epoch = DeviceEpoch(self.epoch.0.checked_add(1).ok_or_else(|| {
            GpuError::with_context(
                GpuErrorKind::OutOfMemory,
                "recover_device",
                "device epoch counter exhausted",
            )
        })?);
        let reclaimed_bytes = self.live_bytes;
        let freed_count = self.slots.iter().filter(|s| s.live.is_some()).count() as u64;
        self.epoch = new_epoch;
        self.lost_reason = None;
        self.live_bytes = 0;
        self.slots.clear();
        self.free_slots.clear();
        self.queues.clear();
        self.encoders.clear();
        self.submissions.clear();
        self.host_maps.clear();
        self.readbacks.clear();
        self.abandoned_fences.clear();
        self.abandoned_watermarks.clear();
        self.recent_completed_submissions.clear();
        self.total_frees += freed_count;
        Ok(DeviceRecoveryReport {
            lost_epoch,
            new_epoch,
            reclaimed_bytes,
        })
    }
}
