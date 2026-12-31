//! Command encoder recording, staging copy validation, and multi-queue submission.

use super::*;

impl GpuResourceTracker {
    /// Open a command encoder targeting `queue`.
    pub fn begin_encoder(&mut self, queue: QueueId) -> Result<EncoderId, GpuError> {
        self.ensure_device_alive("begin_encoder")?;
        let id = self.next_encoder_id;
        self.next_encoder_id = self.next_encoder_id.checked_add(1).ok_or_else(|| {
            GpuError::with_context(GpuErrorKind::OutOfMemory, "begin_encoder", "encoder IDs exhausted")
        })?;
        self.encoders.insert(
            id,
            EncoderRecord {
                queue,
                epoch: self.epoch,
                accesses: Vec::new(),
                hazards: Vec::new(),
                written_since_barrier: Vec::new(),
                read_since_barrier: Vec::new(),
                touched_buffers: BTreeSet::new(),
            },
        );
        Ok(EncoderId(id))
    }

    /// Encode a compute/render dispatch, checking handle liveness, bounds, intra-dispatch
    /// aliasing, host-map conflicts, and intra-encoder RAW/WAR/WAW hazards atomically.
    pub fn encode_dispatch(
        &mut self,
        encoder: EncoderId,
        name: &str,
        bindings: &[SubmissionBinding],
    ) -> Result<Vec<GpuResourceHazard>, GpuError> {
        self.encode_bindings(encoder, name, bindings, false)
    }

    /// Encode a direct resident render pass reading a `VERTEX` buffer at binding 0 and
    /// writing a `STORAGE` render target at binding 1.
    pub fn encode_render_pass(
        &mut self,
        encoder: EncoderId,
        name: &str,
        vertex_buffer: DeviceBufferHandle,
        vertex_span: ByteSpan,
        target_buffer: DeviceBufferHandle,
    ) -> Result<Vec<GpuResourceHazard>, GpuError> {
        let bindings = [
            SubmissionBinding {
                buffer: vertex_buffer,
                span: SubresourceSpan::Bytes(vertex_span),
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            },
            SubmissionBinding {
                buffer: target_buffer,
                span: SubresourceSpan::Whole,
                group: 0,
                binding: 1,
                access: GpuAccessMode::ReadWrite,
            },
        ];
        self.encode_bindings(encoder, name, &bindings, true)
    }

    fn encode_bindings(
        &mut self,
        encoder: EncoderId,
        name: &str,
        bindings: &[SubmissionBinding],
        vertex_read_at_0: bool,
    ) -> Result<Vec<GpuResourceHazard>, GpuError> {
        self.ensure_device_alive(name)?;
        self.validate_encoder(encoder, name)?;

        for b in bindings {
            let desc = self.validate_live_handle(b.buffer, name)?;
            b.span.validate_within(desc.byte_size, name)?;
            let legal_usage = match b.access {
                GpuAccessMode::Read if vertex_read_at_0 && b.group == 0 && b.binding == 0 => {
                    desc.usage.contains(BufferUsage::VERTEX)
                }
                GpuAccessMode::Read => {
                    desc.usage.contains(BufferUsage::STORAGE)
                        || desc.usage.contains(BufferUsage::UNIFORM)
                }
                GpuAccessMode::ReadWrite => desc.usage.contains(BufferUsage::STORAGE),
            };
            if !legal_usage {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    name,
                    format!(
                        "buffer `{}` lacks required shader usage for {:?}",
                        desc.label, b.access
                    ),
                ));
            }
            self.check_host_map_conflict(b.buffer, b.span, b.access, name)?;
            self.check_readback_write_conflict(b.buffer, b.span, b.access, name)?;
        }

        for i in 0..bindings.len() {
            for j in (i + 1)..bindings.len() {
                let a = bindings[i];
                let b = bindings[j];
                if a.buffer.id == b.buffer.id
                    && a.span.overlaps(b.span)
                    && (a.access == GpuAccessMode::ReadWrite
                        || b.access == GpuAccessMode::ReadWrite)
                {
                    return Err(GpuError::with_context(
                        GpuErrorKind::BindingAlias,
                        name,
                        format!(
                            "binding @group({}) @binding({}) aliases mutable resource with @group({}) @binding({})",
                            a.group, a.binding, b.group, b.binding
                        ),
                    ));
                }
            }
        }

        let accesses: Vec<EncodedAccess> = bindings
            .iter()
            .map(|b| EncodedAccess {
                buffer: b.buffer,
                span: b.span,
                access: b.access,
            })
            .collect();
        let hazards = self.append_encoder_accesses(encoder, &accesses);
        Ok(hazards)
    }

    /// Encode a staging upload, staging readback, or device copy atomically.
    pub fn encode_copy(
        &mut self,
        encoder: EncoderId,
        src: DeviceBufferHandle,
        src_span: ByteSpan,
        dst: DeviceBufferHandle,
        dst_span: ByteSpan,
    ) -> Result<TransferKind, GpuError> {
        self.ensure_device_alive("encode_copy")?;
        self.validate_encoder(encoder, "encode_copy")?;
        let src_desc = self.validate_live_handle(src, "encode_copy")?.clone();
        let dst_desc = self.validate_live_handle(dst, "encode_copy")?.clone();
        src_span.validate_within(src_desc.byte_size, "encode_copy")?;
        dst_span.validate_within(dst_desc.byte_size, "encode_copy")?;
        if src_span.len != dst_span.len {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "encode_copy",
                format!(
                    "copy length mismatch: src {} bytes != dst {} bytes",
                    src_span.len, dst_span.len
                ),
            ));
        }
        if !src_desc.usage.contains(BufferUsage::COPY_SRC) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "encode_copy",
                format!("source buffer `{}` lacks COPY_SRC usage", src_desc.label),
            ));
        }
        if !dst_desc.usage.contains(BufferUsage::COPY_DST) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "encode_copy",
                format!(
                    "destination buffer `{}` lacks COPY_DST usage",
                    dst_desc.label
                ),
            ));
        }
        if src.id == dst.id && src_span.overlaps(dst_span) {
            return Err(GpuError::with_context(
                GpuErrorKind::BindingAlias,
                "encode_copy",
                "copy source and destination spans overlap",
            ));
        }
        let src_sub = SubresourceSpan::Bytes(src_span);
        let dst_sub = SubresourceSpan::Bytes(dst_span);
        self.check_host_map_conflict(src, src_sub, GpuAccessMode::Read, "encode_copy")?;
        self.check_host_map_conflict(dst, dst_sub, GpuAccessMode::ReadWrite, "encode_copy")?;
        self.check_readback_write_conflict(dst, dst_sub, GpuAccessMode::ReadWrite, "encode_copy")?;
        let kind = match (src_desc.memory, dst_desc.memory) {
            (MemoryKind::StagingUpload | MemoryKind::Shared, MemoryKind::DeviceLocal) => {
                TransferKind::Upload
            }
            (MemoryKind::DeviceLocal, MemoryKind::StagingReadback | MemoryKind::Shared) => {
                TransferKind::Readback
            }
            _ => TransferKind::DeviceCopy,
        };
        let accesses = [
            EncodedAccess {
                buffer: src,
                span: src_sub,
                access: GpuAccessMode::Read,
            },
            EncodedAccess {
                buffer: dst,
                span: dst_sub,
                access: GpuAccessMode::ReadWrite,
            },
        ];
        self.append_encoder_accesses(encoder, &accesses);
        Ok(kind)
    }

    /// Discard an unsubmitted encoder and immediately release its consumer leases.
    pub fn cancel_encoder(&mut self, encoder: EncoderId) -> Result<Vec<DeviceBufferHandle>, GpuError> {
        let Some(rec) = self.encoders.remove(&encoder.0) else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                "cancel_encoder",
                format!("encoder {} is already submitted or cancelled", encoder.0),
            ));
        };
        if rec.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                "cancel_encoder",
                "encoder belongs to a lost device epoch",
            ));
        }
        self.total_cancellations += 1;
        let mut freed = Vec::new();
        for buf_id in rec.touched_buffers {
            self.remove_consumer(buf_id, ConsumerKey::Encoder(encoder.0));
            if let Some(handle) = self.try_free_slot(buf_id) {
                freed.push(handle);
            }
        }
        Ok(freed)
    }

    /// Submit `encoder` on its queue, enforcing cross-queue fence ordering and host-map exclusivity.
    ///
    /// If submission fails, the encoder remains intact so the caller can retry with valid
    /// wait fences or call [`Self::cancel_encoder`].
    pub fn submit(
        &mut self,
        encoder: EncoderId,
        wait_fences: &[FenceToken],
    ) -> Result<SubmissionReport, GpuError> {
        self.ensure_device_alive("submit")?;
        self.validate_encoder(encoder, "submit")?;
        let (queue, accesses) = {
            let rec = &self.encoders[&encoder.0];
            (rec.queue, rec.accesses.clone())
        };

        let mut frontier = BTreeMap::new();
        let next_fence = self.queues.get(&queue).map_or(1, |q| q.next_fence);
        if next_fence > 1 {
            frontier.insert(queue, next_fence - 1);
        }
        for &wf in wait_fences {
            if wf.epoch != self.epoch {
                return Err(GpuError::with_context(
                    GpuErrorKind::AbandonedGeneration,
                    "submit",
                    format!(
                        "wait fence ({:?}, {}) belongs to abandoned epoch {}",
                        wf.queue, wf.value, wf.epoch.0
                    ),
                ));
            }
            if self.is_fence_abandoned(wf.queue, wf.value) {
                return Err(GpuError::with_context(
                    GpuErrorKind::AbandonedGeneration,
                    "submit",
                    format!(
                        "cannot wait on abandoned fence ({:?}, {})",
                        wf.queue, wf.value
                    ),
                ));
            }
            let last_submitted = self
                .queues
                .get(&wf.queue)
                .map_or(0, |q| q.next_fence.saturating_sub(1));
            if wf.value > last_submitted {
                return Err(GpuError::with_context(
                    GpuErrorKind::StaleHandle,
                    "submit",
                    format!(
                        "wait fence ({:?}, {}) has not been submitted (latest {last_submitted})",
                        wf.queue, wf.value
                    ),
                ));
            }
            frontier
                .entry(wf.queue)
                .and_modify(|v| *v = (*v).max(wf.value))
                .or_insert(wf.value);
        }
        // Transitive closure over live non-abandoned submissions ordered before this submit.
        loop {
            let mut changed = false;
            for sub in self.submissions.values() {
                if sub.abandoned {
                    continue;
                }
                let covered = frontier
                    .get(&sub.handle.fence.queue)
                    .copied()
                    .unwrap_or(0)
                    >= sub.handle.fence.value;
                if covered {
                    for (&q, &fv) in &sub.frontier {
                        let entry = frontier.entry(q).or_insert(0);
                        if fv > *entry {
                            *entry = fv;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }

        for acc in &accesses {
            self.check_host_map_conflict(acc.buffer, acc.span, acc.access, "submit")?;
            self.check_readback_write_conflict(acc.buffer, acc.span, acc.access, "submit")?;
            for sub in self.submissions.values() {
                if !sub.touched_buffers.contains(&acc.buffer.id) {
                    continue;
                }
                for prior in &sub.accesses {
                    if prior.buffer.id != acc.buffer.id || !prior.span.overlaps(acc.span) {
                        continue;
                    }
                    if sub.abandoned {
                        return Err(GpuError::with_context(
                            GpuErrorKind::InFlightHazard,
                            "submit",
                            format!(
                                "buffer slot {} overlaps cancelled submission {} still retiring on queue {:?} fence {}",
                                acc.buffer.id,
                                sub.handle.id,
                                sub.handle.fence.queue,
                                sub.handle.fence.value
                            ),
                        ));
                    }
                    if (acc.access == GpuAccessMode::ReadWrite
                        || prior.access == GpuAccessMode::ReadWrite)
                        && frontier
                            .get(&sub.handle.fence.queue)
                            .copied()
                            .unwrap_or(0)
                            < sub.handle.fence.value
                    {
                        return Err(GpuError::with_context(
                            GpuErrorKind::InFlightHazard,
                            "submit",
                            format!(
                                "unordered cross-queue conflict on buffer slot {} with queue {:?} fence {}",
                                acc.buffer.id, sub.handle.fence.queue, sub.handle.fence.value
                            ),
                        ));
                    }
                }
            }
        }

        let sub_id = self.next_submission_id;
        self.next_submission_id = self.next_submission_id.checked_add(1).ok_or_else(|| {
            GpuError::with_context(GpuErrorKind::OutOfMemory, "submit", "submission IDs exhausted")
        })?;
        let qstate = self.queues.entry(queue).or_default();
        let fence_val = qstate.next_fence;
        qstate.next_fence = fence_val.checked_add(1).ok_or_else(|| {
            GpuError::with_context(GpuErrorKind::OutOfMemory, "submit", "fence values exhausted")
        })?;
        let rec = self.encoders.remove(&encoder.0).expect("validated encoder");
        for buf_id in &rec.touched_buffers {
            self.remove_consumer(*buf_id, ConsumerKey::Encoder(encoder.0));
            if let Some(buf) = self.slots[*buf_id as usize].live.as_mut() {
                buf.consumers.insert(ConsumerKey::Submission(sub_id));
            }
        }
        let handle = SubmissionHandle {
            id: sub_id,
            fence: FenceToken {
                queue,
                value: fence_val,
                epoch: self.epoch,
            },
        };
        self.submissions.insert(
            sub_id,
            SubmissionRecord {
                handle,
                frontier,
                accesses: rec.accesses,
                touched_buffers: rec.touched_buffers,
                abandoned: false,
            },
        );
        Ok(SubmissionReport {
            submission: handle,
            hazards: rec.hazards,
        })
    }

    fn append_encoder_accesses(
        &mut self,
        encoder: EncoderId,
        accesses: &[EncodedAccess],
    ) -> Vec<GpuResourceHazard> {
        let mut new_hazards = Vec::new();
        let mut newly_touched = Vec::new();
        {
            let rec = self.encoders.get_mut(&encoder.0).expect("validated encoder");
            for acc in accesses {
                match acc.access {
                    GpuAccessMode::Read => {
                        if rec
                            .written_since_barrier
                            .iter()
                            .any(|(id, s)| *id == acc.buffer.id && s.overlaps(acc.span))
                        {
                            new_hazards.push(GpuResourceHazard {
                                resource: to_resource_target(acc.buffer.id, acc.span),
                                kind: GpuHazardKind::ReadAfterWrite,
                            });
                        }
                    }
                    GpuAccessMode::ReadWrite => {
                        if rec
                            .written_since_barrier
                            .iter()
                            .any(|(id, s)| *id == acc.buffer.id && s.overlaps(acc.span))
                        {
                            new_hazards.push(GpuResourceHazard {
                                resource: to_resource_target(acc.buffer.id, acc.span),
                                kind: GpuHazardKind::WriteAfterWrite,
                            });
                        } else if rec
                            .read_since_barrier
                            .iter()
                            .any(|(id, s)| *id == acc.buffer.id && s.overlaps(acc.span))
                        {
                            new_hazards.push(GpuResourceHazard {
                                resource: to_resource_target(acc.buffer.id, acc.span),
                                kind: GpuHazardKind::WriteAfterRead,
                            });
                        }
                    }
                }
            }
            for acc in accesses {
                let next_written: Vec<_> = std::mem::take(&mut rec.written_since_barrier)
                    .into_iter()
                    .flat_map(|(id, s)| {
                        if id == acc.buffer.id
                            && new_hazards
                                .iter()
                                .any(|h| matches_target(h.resource, acc.buffer.id, acc.span))
                        {
                            s.subtract(acc.span)
                                .into_iter()
                                .map(|rem| (id, rem))
                                .collect::<Vec<_>>()
                        } else {
                            vec![(id, s)]
                        }
                    })
                    .collect();
                rec.written_since_barrier = next_written;
                let next_read: Vec<_> = std::mem::take(&mut rec.read_since_barrier)
                    .into_iter()
                    .flat_map(|(id, s)| {
                        if id == acc.buffer.id
                            && new_hazards
                                .iter()
                                .any(|h| matches_target(h.resource, acc.buffer.id, acc.span))
                        {
                            s.subtract(acc.span)
                                .into_iter()
                                .map(|rem| (id, rem))
                                .collect::<Vec<_>>()
                        } else {
                            vec![(id, s)]
                        }
                    })
                    .collect();
                rec.read_since_barrier = next_read;
            }
            for acc in accesses {
                match acc.access {
                    GpuAccessMode::Read => rec.read_since_barrier.push((acc.buffer.id, acc.span)),
                    GpuAccessMode::ReadWrite => {
                        rec.written_since_barrier.push((acc.buffer.id, acc.span));
                    }
                }
                rec.accesses.push(*acc);
                if rec.touched_buffers.insert(acc.buffer.id) {
                    newly_touched.push(acc.buffer.id);
                }
            }
            rec.hazards.extend_from_slice(&new_hazards);
        }
        for buf_id in newly_touched {
            if let Some(buf) = self.slots[buf_id as usize].live.as_mut() {
                buf.consumers.insert(ConsumerKey::Encoder(encoder.0));
            }
        }
        new_hazards
    }
}
