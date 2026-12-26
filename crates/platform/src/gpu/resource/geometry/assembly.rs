//! Lower strips, loops, fans and fixed-index restart to independent lists.
//! Each range owns a fixed interval large enough for its longest possible
//! result. A patch can join any segments without moving a neighboring range.
use super::*;
use GpuPrimitiveTopology as T;

/// The GPU consumes only lists. This also makes every wgpu pipeline independent
/// of the source width and avoids reserving a strip restart value.
pub(crate) fn list(topology: T) -> T {
    match topology {
        T::Points => T::Points,
        T::Lines | T::LineLoop | T::LineStrip => T::Lines,
        T::Triangles | T::TriangleStrip | T::TriangleFan => T::Triangles,
        _ => unreachable!("validated topology"),
    }
}

/// Splitting a range cannot increase these bounds. Use u64 before summing
/// overlapping ranges and multiplying by the physical element width.
fn maximum(topology: T, count: u32) -> u64 {
    let n = u64::from(count);
    match topology {
        T::Points => n,
        T::Lines => n / 2 * 2,
        T::Triangles => n / 3 * 3,
        T::LineStrip => n.saturating_sub(1) * 2,
        T::LineLoop if n < 2 => 0,
        T::LineLoop => n * 2,
        T::TriangleStrip | T::TriangleFan => n.saturating_sub(2) * 3,
        _ => unreachable!("validated topology"),
    }
}

/// Assemble in source order. A fresh invocation starts with even strip
/// parity. A marker closes a pending line loop and clears all partial input.
/// Keep degenerates, winding and the ES last provoking vertex.
fn assemble(topology: T, marker: Option<u32>, values: impl Iterator<Item = u32>, mut emit: impl FnMut(u32)) {
    let (mut first, mut a, mut b, mut n) = (0, 0, 0, 0usize);
    let close = |n, first, b, emit: &mut dyn FnMut(u32)| {
        if topology == T::LineLoop && n >= 2 {
            emit(b);
            emit(first);
        }
    };
    for c in values {
        if Some(c) == marker {
            close(n, first, b, &mut emit);
            n = 0;
            continue;
        }
        if n == 0 {
            first = c;
        }
        match topology {
            T::Points => emit(c),
            T::Lines if n % 2 == 1 => {
                emit(b);
                emit(c);
            }
            T::LineStrip | T::LineLoop if n > 0 => {
                emit(b);
                emit(c);
            }
            T::Triangles if n % 3 == 2 => {
                emit(a);
                emit(b);
                emit(c);
            }
            T::TriangleStrip if n >= 2 => {
                if n.is_multiple_of(2) {
                    emit(a);
                    emit(b);
                } else {
                    emit(b);
                    emit(a);
                }
                emit(c);
            }
            T::TriangleFan if n >= 2 => {
                emit(first);
                emit(b);
                emit(c);
            }
            _ => {}
        }
        (a, b) = (b, c);
        n += 1;
    }
    close(n, first, b, &mut emit);
}

/// Logical source for a single compilation. Direct ranges use the original
/// vertex number, including a nonzero first vertex.
#[derive(Clone, Copy)]
enum Input<'a> {
    /// Initial typed slice, already validated including any gaps.
    Initial(&'a IndexData<'a>),
    /// Active mutable indices in original units, unpacked once per write.
    Stored(&'a [u32]),
    /// No explicit indices. Generate a bounded identity sequence.
    Direct,
}

impl Input<'_> {
    /// Called only for a known in-bounds source element while editing a mesh.
    fn at(self, i: usize) -> u32 {
        match self {
            Self::Initial(IndexData::U8(s)) => s[i].into(),
            Self::Initial(IndexData::U16(s)) => s[i].into(),
            Self::Initial(IndexData::U32(s)) => s[i],
            Self::Stored(s) => s[i],
            Self::Direct => i as u32,
        }
    }
}

/// A single bounded interval. Only its live prefix is captured into the draw.
fn compile(topology: T, rotate: bool, marker: Option<u32>, input: Input<'_>, range: GpuDrawRange, format: IndexFormat, dest: &mut [u8]) -> u32 {
    let end = range.first + range.count;
    let mut count = 0;
    assemble(topology, marker, (range.first..end).map(|i| input.at(i as usize)), |index| {
        // The last ES vertex supplies flat values. On first-provoking hardware
        // place (a,b,c) at (c,a,b) after strip parity correction. This cyclic
        // permutation preserves winding and all smooth interpolation.
        let element = if rotate { if count % 3 == 2 { count - 2 } else { count + 1 } } else { count };
        let at = element * format.width();
        let bytes = index.to_le_bytes();
        dest[at..at + format.width()].copy_from_slice(&bytes[..format.width()]);
        count += 1;
    });
    count as u32
}

/// Geometry-owned source and destination layout. Draws copy out a physical
/// range and an Rc to the matching storage version, never this mutable table.
pub(super) struct Expansion {
    /// The public topology remains on both the pipeline and geometry.
    topology: T,
    /// Cyclic permutation for first-provoking triangle list backends.
    rotate: bool,
    /// Only the selected original width can break a segment.
    pub(super) marker: Option<u32>,
    /// Dynamic and streamed indices need the rest of an intersected range.
    /// Static and implicit ramps retain no extra source copy.
    source: Vec<u32>,
    /// Physical draw ordinals. First is fixed, count changes after a patch.
    pub(super) ranges: Vec<GpuDrawRange>,
    /// Original input copy and the private range table live with this mesh.
    _charge: ByteCharge,
}

/// Allocate all range slots and any retained editable source before publishing
/// the first version. Subsequent writes cannot make an interval overflow.
pub(super) fn build<B: NativeResources>(
    domain: &ResourceGroup<B>,
    key: ContentKey,
    primitive: GpuPrimitiveState,
    ranges: &[GpuDrawRange],
    vertices: Option<u32>,
    data: Option<(GpuBufferUpdate, IndexData<'_>)>,
) -> Result<IndexBuffer<B>, NcStatus> {
    let topology = primitive.topology;
    let (input, source, capacity, format, update, marker) = if let Some((update, ref values)) = data {
        if update == GpuBufferUpdate::Device {
            return Err(NC_E_INVALID_ARG);
        }
        let marker = primitive.restart.then(|| values.maximum());
        let format = values.physical(cfg!(target_arch = "wasm32") && !primitive.restart, vertices);
        (Input::Initial(values), Some(values.format()), values.capacity()?, format, update, marker)
    } else {
        // A lowered direct range must still meet the physical index limit.
        // Empty/incomplete input produces no index, even at the last vertex.
        for range in ranges {
            if maximum(topology, range.count) != 0 && range.first + range.count > 1 << 24 {
                return Err(NC_E_OUT_OF_RANGE);
            }
        }
        (Input::Direct, None, 0, IndexFormat::U32, GpuBufferUpdate::Static, None)
    };
    let total = ranges
        .iter()
        .try_fold(0u64, |sum, r| sum.checked_add(maximum(topology, r.count)).ok_or(NC_E_OUT_OF_RANGE))?;
    // Never realize an empty buffer. A zero-count prefix skips the native draw.
    let len = total
        .max(1)
        .checked_mul(format.width() as u64)
        .filter(|&n| n <= MAX_BUFFER_BYTES as u64)
        .ok_or(NC_E_OUT_OF_RANGE)? as usize;
    let retained = if update == GpuBufferUpdate::Static { 0 } else { capacity as usize };
    let extra = retained
        .checked_mul(size_of::<u32>())
        .and_then(|n| n.checked_add(std::mem::size_of_val(ranges)))
        .filter(|&n| n <= MAX_BUFFER_BYTES)
        .ok_or(NC_E_OUT_OF_RANGE)?;
    let charge = domain.account.bytes(extra)?;
    let rotate = B::first_provoking(&domain.target.core) && list(topology) == T::Triangles;
    let mut expansion = Expansion {
        topology,
        rotate,
        marker,
        source: Vec::new(),
        ranges: Vec::new(),
        _charge: charge,
    };
    expansion.source.try_reserve_exact(retained).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    expansion.ranges.try_reserve_exact(ranges.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    let storage = VersionedStorage::new(
        update,
        len,
        || {
            let charge = Rc::new(domain.account.bytes(len)?);
            if let Input::Initial(values) = input {
                values.validate_with_marker(vertices, marker)?;
            }
            expansion.source.extend((0..retained).map(|i| input.at(i)));
            let mut bytes = UploadBytes::new(len)?;
            let mut first = 0u32;
            for &range in ranges {
                let offset = first as usize * format.width();
                let count = compile(topology, rotate, marker, input, range, format, &mut bytes.bytes_mut()[offset..]);
                expansion.ranges.push(GpuDrawRange { first, count });
                first += maximum(topology, range.count) as u32;
            }
            Ok(BufferVersion::linear(
                domain,
                key,
                LinearRole::Index,
                update,
                VersionBytes::Upload(bytes),
                charge,
            ))
        },
        &domain.account,
    )?;
    Ok(IndexBuffer {
        source,
        format,
        capacity,
        update,
        storage,
        expanded: Some(expansion),
    })
}

impl Expansion {
    /// Called only inside the infallible commit step of a selected idle slot.
    /// A preserving edit can change every subsequent primitive within each
    /// intersected range. A streamed edit also resets every untouched element.
    pub(super) fn patch(&mut self, ranges: &[GpuDrawRange], first: usize, data: IndexData<'_>, streamed: bool, format: IndexFormat, dest: &mut [u8]) {
        if streamed {
            self.source.fill(0);
        }
        let end = first + data.len();
        for (i, item) in self.source[first..end].iter_mut().enumerate() {
            *item = Input::Initial(&data).at(i);
        }
        for (&range, physical) in ranges.iter().zip(&mut self.ranges) {
            if streamed || (range.first as usize) < end && first < ((range.first + range.count) as usize) {
                let offset = physical.first as usize * format.width();
                physical.count = compile(
                    self.topology,
                    self.rotate,
                    self.marker,
                    Input::Stored(&self.source),
                    range,
                    format,
                    &mut dest[offset..],
                );
            }
        }
    }
}

/// Single-entry cache local to one recording view. It retains the last
/// procedural list only until the next replacement or end of the view.
pub(crate) struct Ramp<B: NativeResources> {
    /// Logical topology and original direct range are the entire cache key.
    key: (T, u32, u32),
    /// Immutable native list and the matching element count.
    buffer: IndexBuffer<B>,
}

impl<B: NativeResources> Ramp<B> {
    /// No command can reach the cache after admission. Each draw retains
    /// only its own index binding, so replacing the entry is always legal.
    pub(crate) fn capture(
        cache: &mut Option<Self>,
        resources: &mut ResourceManager<B>,
        domain: &ResourceGroup<B>,
        primitive: GpuPrimitiveState,
        range: GpuDrawRange,
        instances: u32,
    ) -> Result<(DrawRange, Option<IndexBinding<B>>), NcStatus> {
        let key = (primitive.topology, range.first, range.count);
        if cache.as_ref().is_none_or(|r| r.key != key) {
            // Release the obsolete table and any otherwise unreferenced storage
            // before attempting to reserve the new listing.
            *cache = None;
            let buffer = build(domain, resources.content_key()?, primitive, &[range], None, None)?;
            *cache = Some(Self { key, buffer });
        }
        let buffer = &cache.as_ref().unwrap().buffer;
        let count = buffer.expanded.as_ref().unwrap().ranges[0].count;
        Ok((DrawRange::Indices { first: 0, count, instances }, Some(buffer.capture())))
    }
}
