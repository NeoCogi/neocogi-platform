//! Validate the subset used by animation, skin and geometry readers before constructing their iterators.
use gltf::{
    Accessor,
    accessor::{DataType, Dimensions},
    buffer::View,
};

/// The typed reader for each supported semantic assumes a specific shape and encoding.
#[derive(Clone, Copy)]
pub(super) enum Field {
    /// Three floating point position components.
    Position,
    /// Three floating point normal components.
    Normal,
    /// Two floating point or normalized unsigned texture coordinates.
    Uv,
    /// Four unnormalized unsigned joint indices.
    Joints,
    /// Four floating point or normalized unsigned skin weights.
    Weights,
    /// One inverse transform per joint.
    InverseBind,
    /// Unsigned scalar mesh indices.
    Indices,
    /// Seconds in the first animation clip.
    Time,
    /// Three-component floating point translation keys.
    Translation,
    /// Three-component floating point scale keys.
    Scale,
    /// XYZW quaternions, optionally encoded as normalized integers.
    Rotation,
}

impl Field {
    /// Decode only after validating the declaration and all referenced spans.
    /// A declared attribute can fail here, but cannot become an omitted attribute.
    pub(super) fn read<I: Iterator>(
        self,
        accessor: Accessor<'_>,
        count: usize,
        buffers: &[Vec<u8>],
        reader: impl FnOnce() -> Option<I>,
    ) -> Result<Vec<I::Item>, String> {
        let name = self.check(&accessor, count, buffers)?;
        let error = |reason: &str| format!("{name} accessor {}: {reason}", accessor.index());
        let values: Vec<_> = reader().ok_or_else(|| error("unreadable data"))?.collect();
        if values.len() != count {
            return Err(error("decoded element count differs from declaration"));
        }
        Ok(values)
    }

    /// Check the declared meaning and every byte span without invoking a typed reader.
    /// Animation samplers require both declarations to pass before decoding either side.
    pub(super) fn check(self, accessor: &Accessor<'_>, count: usize, buffers: &[Vec<u8>]) -> Result<&'static str, String> {
        use DataType::{F32, I8, I16, U8, U16, U32};
        use Dimensions::{Mat4, Scalar, Vec2, Vec3, Vec4};
        let component = accessor.data_type();
        let float = component == F32 && !accessor.normalized();
        let unsigned = matches!(component, U8 | U16);
        let fraction = float || (unsigned && accessor.normalized());
        let (name, shape, supported) = match self {
            Self::Time => ("animation input", Scalar, float),
            Self::Translation => ("translation", Vec3, float),
            Self::Scale => ("scale", Vec3, float),
            Self::Rotation => ("rotation", Vec4, float || (accessor.normalized() && matches!(component, I8 | U8 | I16 | U16))),
            Self::Position => ("POSITION", Vec3, float),
            Self::Normal => ("NORMAL", Vec3, float),
            Self::Uv => ("TEXCOORD_0", Vec2, fraction),
            Self::Joints => ("JOINTS_0", Vec4, unsigned && !accessor.normalized()),
            Self::Weights => ("WEIGHTS_0", Vec4, fraction),
            Self::InverseBind => ("inverseBindMatrices", Mat4, float),
            Self::Indices => ("indices", Scalar, (unsigned || component == U32) && !accessor.normalized()),
        };
        let error = |reason: &str| format!("{name} accessor {}: {reason}", accessor.index());
        if accessor.dimensions() != shape || !supported {
            return Err(error("unsupported shape, component type or normalization"));
        }
        if count == 0 || count != accessor.count() || u32::try_from(count).is_err() {
            return Err(error("invalid or mismatched element count"));
        }
        storage(accessor, buffers).map_err(error)?;
        Ok(name)
    }
}

/// Bound normal, sparse and encoded image views to the same authored prefix.
pub(super) fn view_bytes<'a>(buffers: &'a [Vec<u8>], view: &View<'_>) -> Result<&'a [u8], &'static str> {
    let end = view.offset().checked_add(view.length()).ok_or("view range overflow")?;
    let buffer = view.buffer();
    if end > buffer.length() {
        return Err("view exceeds the declared buffer length");
    }
    buffers
        .get(buffer.index())
        .and_then(|data| data.get(view.offset()..end))
        .ok_or("view exceeds the source buffer")
}

/// Match the iterator's final unpadded element. Both the outer view and
/// the strided subrange must be inside the loaded buffer.
fn span<'a>(buffers: &'a [Vec<u8>], view: View<'_>, offset: usize, count: usize, width: usize) -> Result<(&'a [u8], usize), &'static str> {
    let stride = view.stride().unwrap_or(width);
    if stride < width {
        return Err("byte stride is smaller than one element");
    }
    let bytes = view_bytes(buffers, &view)?;
    let end = count
        .checked_sub(1)
        .and_then(|last| last.checked_mul(stride))
        .and_then(|last| offset.checked_add(last))
        .and_then(|last| last.checked_add(width))
        .ok_or("element range overflow")?;
    Ok((bytes.get(offset..end).ok_or("elements exceed the buffer view")?, stride))
}

/// Sparse accessors can have an implicit zero base. The glTF iterator assumes
/// one value per index, consumes indices in order and silently skips stale ones.
fn storage(accessor: &Accessor<'_>, buffers: &[Vec<u8>]) -> Result<(), &'static str> {
    let width = accessor.size();
    if let Some(view) = accessor.view() {
        span(buffers, view, accessor.offset(), accessor.count(), width)?;
    } else if accessor.sparse().is_none() || accessor.offset() != 0 {
        return Err("missing base buffer view");
    }
    if let Some(sparse) = accessor.sparse() {
        let count = sparse.count();
        if !(1..=accessor.count()).contains(&count) {
            return Err("invalid sparse count");
        }
        let values = sparse.values();
        span(buffers, values.view(), values.offset(), count, width)?;
        let indices = sparse.indices();
        let size = indices.index_type().size();
        let (bytes, stride) = span(buffers, indices.view(), indices.offset(), count, size)?;
        let mut previous = None;
        for element in bytes.chunks(stride) {
            // All supported sparse indices are little-endian u8, u16 or u32.
            let mut encoded = [0; 4];
            encoded[..size].copy_from_slice(&element[..size]);
            let index = u32::from_le_bytes(encoded) as usize;
            if index >= accessor.count() || previous.is_some_and(|last| last >= index) {
                return Err("sparse indices must increase strictly and stay in range");
            }
            previous = Some(index);
        }
    }
    Ok(())
}
