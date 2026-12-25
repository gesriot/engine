//! Direct writes to wgpu staging memory. Workers never read mapped memory.
use std::{num::NonZeroU64, time::Duration};

use glam::Mat4;
use wgpu::WriteOnly;

use crate::{RenderError, pbr::ObjectData};

const OBJECT_CHUNK_ROWS: usize = 512;
const STRIDE: usize = size_of::<ObjectData>();

struct ObjectTarget<'a>(WriteOnly<'a, [[u8; STRIDE]]>);

// SAFETY: WriteOnly's Send impl has an implicit Sized bound in wgpu 30. A
// split slice still grants exclusive WRITE access to disjoint [u8; STRIDE]
// elements (which are Send), and rayon joins before the staging view is
// dropped. No buffer handle or readable reference is shared with workers.
unsafe impl Send for ObjectTarget<'_> {}

#[derive(Default)]
pub(crate) struct StageFillTimings {
    pub(crate) packing: Duration,
    pub(crate) sorting: Duration,
}

pub(crate) fn stage(
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    count: usize,
    stride: usize,
    label: &'static str,
) -> Result<Option<wgpu::QueueWriteBufferView>, RenderError> {
    let bytes = count
        .checked_mul(stride)
        .and_then(|size| u64::try_from(size).ok())
        .ok_or(RenderError::Capacity(label))?;
    let Some(size) = NonZeroU64::new(bytes) else {
        return Ok(None);
    };
    debug_assert_eq!(size.get() % wgpu::COPY_BUFFER_ALIGNMENT, 0);
    if size.get() > buffer.size() {
        return Err(RenderError::Capacity(label));
    }
    queue
        .write_buffer_with(buffer, 0, size)
        .map(Some)
        .ok_or(RenderError::Staging(label))
}

pub(crate) fn mapped_bytes(view: &mut Option<wgpu::QueueWriteBufferView>) -> WriteOnly<'_, [u8]> {
    view.as_mut().map(|view| view.slice(..)).unwrap_or_default()
}

pub(crate) fn pack_objects(
    rows: &[usize],
    target: WriteOnly<'_, [u8]>,
    model_at: &(impl Fn(usize) -> (Mat4, u32) + Sync),
    parallel: bool,
) {
    fn write(
        rows: &[usize],
        target: ObjectTarget<'_>,
        model_at: &(impl Fn(usize) -> (Mat4, u32) + Sync),
        parallel: bool,
    ) {
        if parallel && rows.len() > OBJECT_CHUNK_ROWS {
            let midpoint = rows.len() / 2;
            let (left_rows, right_rows) = rows.split_at(midpoint);
            let (left_target, right_target) = target.0.split_at(midpoint);
            let left_target = ObjectTarget(left_target);
            let right_target = ObjectTarget(right_target);
            rayon::join(
                || write(left_rows, left_target, model_at, true),
                || write(right_rows, right_target, model_at, true),
            );
        } else {
            target.0.write_iter(rows.iter().map(|&id| {
                let (model, palette_slot) = model_at(id);
                bytemuck::cast(ObjectData::pack_validated(model, palette_slot))
            }));
        }
    }

    let (target, remainder) = target.into_chunks::<STRIDE>();
    debug_assert!(remainder.is_empty());
    write(rows, ObjectTarget(target), model_at, parallel);
}
