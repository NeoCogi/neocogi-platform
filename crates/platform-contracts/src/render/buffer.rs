//! Typed authoring above concrete GPU access interfaces.
//!
//! The encoder allocates ordinary buffers.
//! Application element types and shader packing never become backend parameters.
use crate::render::{abi::*, source::Bytes};
use neocogi_com_sdk::{ComBox, ComInterface, ComRef, ComMut, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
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

    /// Compute the dense byte extent. Binding alignment applies between appends.
    pub fn resolve<T: GpuElement>(self, limits: &GpuLimits) -> Result<GpuBufferDesc, NcStatus> {
        element_layout::<T>()?;
        let (count, usage) = match self {
            Self::Vertex { element_count } => (element_count, GpuBufferUsage::VERTEX),
            Self::Uniform { element_count } => (element_count, GpuBufferUsage::UNIFORM),
        };
        if count == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let byte_len = count.checked_mul(mem::size_of::<T>() as u64).filter(|n| *n <= limits.max_buffer_bytes).ok_or(NC_E_OUT_OF_RANGE)?;
        let desc = GpuBufferDesc { byte_len, usage };
        desc.checked_len()?;
        Ok(desc)
    }
}

/// A packed element type paired with the concrete access granted by the encoder.
pub struct TypedGpuBuffer<T: GpuElement, I: ComInterface> {
    /// Retains the exact leaf projection.
    inner: ComBox<I>,
    /// Checked once at acquisition and immutable for the handle lifetime.
    desc: GpuBufferDesc,
    /// The ABI itself is independent of the element layout.
    element: PhantomData<T>,
}

impl<T: GpuElement, I: ComInterface> TypedGpuBuffer<T, I> {
    /// Borrow the cached descriptor without entering the driver.
    pub fn desc(&self) -> &GpuBufferDesc { &self.desc }

    /// Return the original owning projection.
    pub fn into_gpu_buffer(self) -> ComBox<I> { self.inner }

    /// Number of densely packed elements.
    pub fn element_count(&self) -> u64 { self.desc.byte_len / mem::size_of::<T>() as u64 }

    /// Distance in bytes between consecutive elements.
    pub fn element_stride(&self) -> u64 { mem::size_of::<T>() as u64 }
}

macro_rules! inputs {
    ($($leaf:ident),*) => {$(
        impl<T: GpuElement> TypedGpuBuffer<T, $leaf> {
            /// Check an existing concrete owner against the expected dense layout.
            pub fn wrap(inner: ComBox<$leaf>, desc: GpuBufferDesc) -> Result<Self, NcStatus> {
                element_layout::<T>()?;
                let len = desc.checked_len()?;
                let actual = inner.desc().into_result()?;
                if !len.is_multiple_of(mem::size_of::<T>()) || actual.byte_len != desc.byte_len || actual.usage.bits != desc.usage.bits {
                    return Err(NC_E_INVALID_ARG);
                }
                Ok(Self { inner, desc, element: PhantomData })
            }

            /// Shared binding and transfer input.
            pub fn as_input(&self) -> Result<ComRef<'_, IGpuBufferAbi>, NcStatus> {
                self.inner.query_ref()
            }
        }
    )*};
}
inputs!(IImmutableGpuBufferAbi, IWritableGpuBufferAbi, ITransientGpuBufferAbi);

fn packed<T: GpuElement>(values: &[T]) -> &[u8] {
    // SAFETY: GpuElement forbids uninitialized bytes including padding.
    // The output borrows the same live contiguous storage at alignment one.
    unsafe { slice::from_raw_parts(values.as_ptr().cast(), mem::size_of_val(values)) }
}


impl<T: GpuElement> TypedGpuBuffer<T, IImmutableGpuBufferAbi> {
    /// Initialize the complete allocation exactly once.
    pub fn create_immutable(mut encoder: ComMut<'_, IRenderEncoderAbi>, layout: TypedGpuBufferDesc, values: &[T]) -> Result<Self, NcStatus> {
        let desc = layout.resolve::<T>(&encoder.capabilities().into_result()?.limits().into_result()?)?;
        if mem::size_of_val(values) as u64 != desc.byte_len {
            return Err(NC_E_INVALID_ARG);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(mem::size_of_val(values)).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        bytes.extend_from_slice(packed(values));
        let source = Bytes::source(bytes);
        Self::wrap(encoder.create_immutable_buffer(desc, source.as_com_ref()).into_result()?, desc)
    }

    /// Borrow for ordered host readback.
    pub fn as_source(&self) -> ComRef<'_, IImmutableGpuBufferAbi> { self.inner.as_com_ref() }
}

impl<T: GpuElement> TypedGpuBuffer<T, IWritableGpuBufferAbi> {
    /// Allocate a zero-initialized GPU destination.
    pub fn create_writable(mut encoder: ComMut<'_, IRenderEncoderAbi>, layout: TypedGpuBufferDesc) -> Result<Self, NcStatus> {
        let desc = layout.resolve::<T>(&encoder.capabilities().into_result()?.limits().into_result()?)?;
        Self::wrap(encoder.create_writable_buffer(desc).into_result()?, desc)
    }

    /// Borrow the current revision for ordered host readback.
    pub fn as_source(&self) -> ComRef<'_, IWritableGpuBufferAbi> { self.inner.as_com_ref() }

    /// Exclusive destination for device writes.
    pub fn as_destination(&mut self) -> ComMut<'_, IWritableGpuBufferAbi> { self.inner.as_com_mut() }
}

impl<T: GpuElement> TypedGpuBuffer<T, ITransientGpuBufferAbi> {
    /// Append one dense slice. Each independent append receives an aligned base.
    pub fn append(mut encoder: ComMut<'_, IRenderEncoderAbi>, usage: GpuBufferUsage, values: &[T]) -> Result<Self, NcStatus> {
        element_layout::<T>()?;
        let desc = GpuBufferDesc { byte_len: mem::size_of_val(values) as u64, usage };
        desc.checked_len()?;
        Self::wrap(encoder.append_buffer(usage, NcCopyFromBufferOffset::new(0, packed(values))).into_result()?, desc)
    }
}

fn element_layout<T: GpuElement>() -> Result<(), NcStatus> {
    if !cfg!(target_endian = "little") || mem::size_of::<T>() == 0 {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(())
}
