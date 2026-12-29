//! Typed authoring above an untyped driver resource capability.
//!
//! The encoder allocates ordinary buffers.
//! Application element types and shader packing never become backend parameters.
use crate::render::{abi::*, source::Bytes};
use neocogi_com_sdk::{ComBox, ComOption, ComRef, ComMut, NcCopyFromBufferOffset, NcOutput, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use std::{marker::PhantomData, mem, slice};

/// Plain initialized native values whose exact bytes are their declared GPU layout.
///
/// # Safety
/// Every bit pattern must be valid, values must own no references/resources, and
/// all bytes including padding must be initialized. Native little-endian layout,
/// alignment and stride must exactly match the application's shader declaration.
/// COM codec compatibility alone is not this GPU-packing proof. Reads return
/// CPU-authored contents rather than reading native GPU memory.
pub unsafe trait GpuElement: Copy + 'static {}

macro_rules! numeric_elements {
    ($($ty:ty),* $(,)?) => {$(
        // SAFETY: Numeric scalar values have unrestricted bits, no padding or
        // ownership, and the factory rejects non-little-endian native authoring.
        unsafe impl GpuElement for $ty {}
    )*};
}
numeric_elements!(u8, i8, u16, i16, u32, i32, u64, i64, f32, f64);
// SAFETY: Arrays preserve their element layout and have no inter-element padding.
// Zero-sized arrays are rejected before allocation or transfer.
unsafe impl<T: GpuElement, const N: usize> GpuElement for [T; N] {}

#[derive(Clone, Copy, Debug)]
/// Typed authoring shape; linear capacities count elements rather than raw bytes.
pub enum TypedGpuBufferDesc {
    /// Vertex/instance elements interpreted by an explicit pipeline layout.
    Vertex {
        /// Fixed vertex or instance element capacity.
        element_count: u64,
    },
    /// Uniform elements with explicitly padded portable shader packing.
    Uniform {
        /// Fixed count of explicitly packed uniform elements.
        element_count: u64,
    },
}
impl TypedGpuBufferDesc {
    /// Allocate space for independent appends. The final record needs no
    /// extra gap. A packed array supplied at initialization is always dense.
    pub fn resolve<T: GpuElement>(self, memory: GpuMemory, limits: &GpuLimits) -> Result<GpuBufferDesc, NcStatus> {
        element_layout::<T>()?;
        let (count, usage, alignment) = match self {
            Self::Vertex { element_count } => (element_count, GpuBufferUsage::VERTEX, 4),
            Self::Uniform { element_count } => (element_count, GpuBufferUsage::UNIFORM, u64::from(limits.uniform_alignment)),
        };
        if count == 0 || alignment == 0 || !matches!(memory, GpuMemory::Device | GpuMemory::Upload) {
            return Err(NC_E_INVALID_ARG);
        }
        let stride = mem::size_of::<T>() as u64;
        let spacing = if memory == GpuMemory::Upload {
            stride.checked_next_multiple_of(alignment).ok_or(NC_E_OUT_OF_RANGE)?
        } else {
            stride
        };
        let byte_len = (count - 1)
            .checked_mul(spacing)
            .and_then(|n| n.checked_add(stride))
            .filter(|n| *n <= limits.max_buffer_bytes)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        let desc = GpuBufferDesc { byte_len, usage, memory };
        desc.checked_len()?;
        Ok(desc)
    }

    /// Configured count, independent of native or inter-record padding.
    fn count(self) -> u64 {
        match self {
            Self::Vertex { element_count } | Self::Uniform { element_count } => element_count,
        }
    }
}

/// Borrow one page together with a logical byte interval on that page.
#[derive(Clone, Copy)]
pub struct GpuBufferView<'a> {
    /// Live registration, verified by the device on use.
    pub page: ComRef<'a, IGpuBufferPageAbi>,
    /// Byte offset and payload length, excluding hidden padding.
    pub range: GpuBufferRange,
}

impl<'a> GpuBufferView<'a> {
    /// Restrict vertex records to this append even if later appends have
    /// extended the page. Coordinates on the wire are page-relative.
    pub fn vertex_stream(&self, relative_offset: u64, stride: u32, element_count: u32) -> Result<super::geometry::GpuVertexStream<'a>, NcStatus> {
        if stride == 0 || element_count == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let size = u64::from(stride) * u64::from(element_count);
        self.range.offset.checked_add(self.range.byte_len).ok_or(NC_E_OUT_OF_RANGE)?;
        relative_offset
            .checked_add(size)
            .filter(|end| *end <= self.range.byte_len)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        Ok(super::geometry::GpuVertexStream {
            page: self.page,
            offset: self.range.offset + relative_offset,
            stride,
            element_count,
        })
    }
}

/// Sole owner of a registered linear allocation and its typed authoring layout.
pub struct TypedGpuBuffer<T: GpuElement> {
    /// Device resource, lent exclusively during page selection.
    inner: ComBox<IGpuBufferAbi>,
    /// Descriptor authenticated during construction.
    info: GpuBufferDesc,
    /// Exact initialized count or largest single typed append.
    count: u64,
    /// No application elements are owned by this wrapper.
    element: PhantomData<T>,
}

/// One independent upload page. Dropping it relinquishes the writer,
/// while captured draws continue to own their initialized spans.
pub struct TypedUpload<T: GpuElement> {
    /// Exclusive writer, borrowed as a reader by binding operations.
    page: ComBox<IGpuBufferPageAbi>,
    /// Limit for each typed input slice. Cumulative capacity is in bytes.
    count: u64,
    /// Preserves the allocation's element representation.
    element: PhantomData<T>,
}

/// Reinterpret only initialized, GPU-packed, non-owning values.
fn packed<T: GpuElement>(values: &[T]) -> &[u8] {
    // SAFETY: GpuElement forbids uninitialized bytes including padding.
    // The output borrows the same live contiguous storage at alignment one.
    unsafe { slice::from_raw_parts(values.as_ptr().cast(), mem::size_of_val(values)) }
}

impl<T: GpuElement> TypedGpuBuffer<T> {
    /// Supply exactly the specified number of packed elements once.
    pub fn create_initialized(mut encoder: ComMut<'_, IRenderEncoderAbi>, layout: TypedGpuBufferDesc, values: &[T]) -> Result<Self, NcStatus> {
        let info = layout.resolve::<T>(GpuMemory::Device, &encoder.capabilities().into_result()?.limits().into_result()?)?;
        if values.len() as u64 != layout.count() {
            return Err(NC_E_INVALID_ARG);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(mem::size_of_val(values)).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        bytes.extend_from_slice(packed(values));
        let source = Bytes::source(bytes);
        let inner = encoder.create_buffer(info, ComOption::Some(source.as_com_ref())).into_result()?;
        Self::wrap(encoder, inner, layout)
    }

    /// Reserve the fixed upload pages without initializing any ranges.
    pub fn create_upload(mut encoder: ComMut<'_, IRenderEncoderAbi>, layout: TypedGpuBufferDesc) -> Result<Self, NcStatus> {
        let info = layout.resolve::<T>(GpuMemory::Upload, &encoder.capabilities().into_result()?.limits().into_result()?)?;
        let inner = encoder.create_buffer(info, ComOption::None).into_result()?;
        Self::wrap(encoder, inner, layout)
    }

    /// Check the supplied logical count and layout against the exact registered shape.
    pub fn wrap(mut encoder: ComMut<'_, IRenderEncoderAbi>, inner: ComBox<IGpuBufferAbi>, layout: TypedGpuBufferDesc) -> Result<Self, NcStatus> {
        let info = encoder.buffer_info(inner.as_com_ref()).into_result()?;
        let expected = layout.resolve::<T>(info.memory, &encoder.capabilities().into_result()?.limits().into_result()?)?;
        if expected.byte_len != info.byte_len || expected.usage.bits != info.usage.bits {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(Self {
            inner,
            info,
            count: layout.count(),
            element: PhantomData,
        })
    }

    /// Select an independent writer. The returned page can outlive this buffer.
    pub fn acquire(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>) -> Result<TypedUpload<T>, NcStatus> {
        let page = encoder.acquire_upload_page(self.inner.as_com_mut()).into_result()?;
        Ok(TypedUpload {
            page,
            count: self.count,
            element: PhantomData,
        })
    }

    /// Pin initialized data from a Device allocation.
    pub fn current(&self, mut encoder: ComMut<'_, IRenderEncoderAbi>) -> Result<ComBox<IGpuBufferPageAbi>, NcStatus> {
        encoder.current_buffer_page(self.as_gpu_buffer()).into_result()
    }

    /// Borrows the original registered resource; this is not a wrapper COM projection.
    pub fn as_gpu_buffer(&self) -> ComRef<'_, IGpuBufferAbi> {
        self.inner.as_com_ref()
    }
    /// Borrow the underlying buffer mutably to forward raw byte transfers.
    /// All earlier borrows must end before an upload can begin.
    pub fn as_gpu_buffer_mut(&mut self) -> neocogi_com_sdk::ComMut<'_, IGpuBufferAbi> {
        self.inner.as_com_mut()
    }
    /// Transfers the same sole driver owner, discarding only local typed metadata.
    pub fn into_gpu_buffer(self) -> ComBox<IGpuBufferAbi> {
        self.inner
    }
    /// Returns immutable shape and update policy without another foreign call.
    pub fn info(&self) -> GpuBufferDesc {
        self.info
    }
    /// Returns the fixed number of authored elements.
    pub fn element_count(&self) -> u64 {
        self.count
    }
    /// Returns the exact application-declared packed GPU stride.
    pub fn element_stride(&self) -> usize {
        mem::size_of::<T>()
    }

    /// Serve a typed COM append through a checked projection of the same allocation.
    pub fn append_elements(
        &mut self,
        mut encoder: ComMut<'_, IRenderEncoderAbi>,
        page: ComMut<'_, IGpuBufferPageAbi>,
        values: &[T],
    ) -> Result<GpuBufferRange, NcStatus> {
        encoder.check_buffer_page(self.as_gpu_buffer(), page.as_com_ref()).into_result()?;
        append(encoder, page, self.count, values)
    }

    /// Copy a whole number of initialized elements into the exact output.
    pub fn read(&self, mut encoder: ComMut<'_, IRenderEncoderAbi>, view: GpuBufferView<'_>, values: &mut [T]) -> Result<(), NcStatus> {
        let len = mem::size_of_val(values);
        if !view.range.offset.is_multiple_of(mem::align_of::<T>() as u64)
            || view.range.byte_len != len as u64
            || values.is_empty()
            || values.len() as u64 > self.count
        {
            return Err(NC_E_INVALID_ARG);
        }
        encoder.check_buffer_page(self.as_gpu_buffer(), view.page).into_result()?;
        // SAFETY: all bit patterns are valid T, including after partial
        // failure. The exclusive slice spans exactly len initialized bytes.
        let slots = unsafe { slice::from_raw_parts_mut(values.as_mut_ptr().cast::<mem::MaybeUninit<u8>>(), len) };
        let mut written = 0;
        encoder
            .read_page(view.page, view.range, NcOutput::from_slots(0, slots, &mut written)?)
            .into_result()?;
        if written != len {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(())
    }
}

/// The device enforces the shared byte cursor across typed and raw appends.
fn append<T: GpuElement>(
    mut encoder: ComMut<'_, IRenderEncoderAbi>,
    page: ComMut<'_, IGpuBufferPageAbi>,
    count: u64,
    values: &[T],
) -> Result<GpuBufferRange, NcStatus> {
    if values.len() as u64 > count {
        return Err(NC_E_OUT_OF_RANGE);
    }
    // Raw appends share the same cursor. Never issue an append whose
    // returned byte interval could not be read back as this element type.
    let alignment = mem::align_of::<T>() as u64;
    if alignment > 4 {
        let info = encoder.page_info(page.as_com_ref()).into_result()?;
        let quantum = if info.usage.contains(GpuBufferUsage::UNIFORM) {
            u64::from(encoder.capabilities().into_result()?.limits().into_result()?.uniform_alignment)
        } else {
            4
        };
        if !info.sealed
            && (quantum == 0
                || !info
                    .initialized
                    .checked_next_multiple_of(quantum)
                    .ok_or(NC_E_OUT_OF_RANGE)?
                    .is_multiple_of(alignment))
        {
            return Err(NC_E_INVALID_ARG);
        }
    }
    encoder.append_buffer(page, NcCopyFromBufferOffset::new(0, packed(values))).into_result()
}

impl<T: GpuElement> TypedUpload<T> {
    /// Append a packed slice and return its byte coordinates.
    pub fn append(&mut self, encoder: ComMut<'_, IRenderEncoderAbi>, values: &[T]) -> Result<GpuBufferRange, NcStatus> {
        append(encoder, self.page.as_com_mut(), self.count, values)
    }
    /// Pair an interval with this page. Binding validates its bounds.
    pub fn view(&self, range: GpuBufferRange) -> GpuBufferView<'_> {
        GpuBufferView { page: self.page.as_com_ref(), range }
    }
    /// Prevent further writes before the first consuming submission.
    pub fn seal(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>) -> Result<(), NcStatus> {
        encoder.seal_upload_page(self.page.as_com_mut()).into_result()
    }
    /// Transfer this page to a typed COM caller.
    pub fn into_page(self) -> ComBox<IGpuBufferPageAbi> {
        self.page
    }
}

/// Validate the scalar representation before creating byte views.
fn element_layout<T: GpuElement>() -> Result<(), NcStatus> {
    if !cfg!(target_endian = "little") || mem::size_of::<T>() == 0 {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(())
}
