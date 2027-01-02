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
    #[cfg(any(test, feature = "test-support"))]
    crate::gpu::testing::derived::record(|work| {
        work.assembled_ranges += 1;
        work.assembled_bytes += (count * format.width()) as u64;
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
    /// Physical draw ordinals. First is fixed, count changes after a patch.
    pub(super) ranges: Vec<GpuDrawRange>,
}

/// A lowered direct range must fit the portable element limit. An incomplete
/// primitive emits no indices, even when it begins beyond the last element.
fn direct_count(topology: T, range: GpuDrawRange) -> Result<u64, NcStatus> {
    let count = maximum(topology, range.count);
    if count != 0 && range.first.checked_add(range.count).is_none_or(|end| end > MAX_ELEMENT_INDEX + 1) {
        return Err(NC_E_OUT_OF_RANGE);
    }
    Ok(count)
}

/// Allocate all range slots and any retained editable source before publishing
/// the first version. Subsequent writes cannot make an interval overflow.
pub(super) fn build<B: NativeResources>(
    core: &Rc<B::Core>,

    key: ContentKey,
    primitive: GpuPrimitiveState,
    ranges: &[GpuDrawRange],
    vertices: Option<u32>,
    data: Option<(bool, IndexData<'_>)>,
) -> Result<IndexBuffer<B>, NcStatus> {
    let topology = primitive.topology;
    let (input, source, capacity, format, editable, marker) = if let Some((editable, ref values)) = data {
        let marker = primitive.restart.then(|| values.maximum());
        let format = values.physical(cfg!(target_arch = "wasm32") && !primitive.restart, vertices);
        (Input::Initial(values), Some(values.format()), values.capacity()?, format, editable, marker)
    } else {
        (Input::Direct, None, 0, IndexFormat::U32, false, None)
    };
    let total = ranges.iter().try_fold(0u64, |sum, &range| {
        let n = if source.is_none() {
            direct_count(topology, range)?
        } else {
            maximum(topology, range.count)
        };
        sum.checked_add(n).ok_or(NC_E_OUT_OF_RANGE)
    })?;
    // Never realize an empty buffer. A zero-count prefix skips the native draw.
    let len = total
        .max(1)
        .checked_mul(format.width() as u64)
        .filter(|&n| n <= MAX_BUFFER_BYTES as u64)
        .ok_or(NC_E_OUT_OF_RANGE)? as usize;

    let rotate = B::first_provoking(core) && list(topology) == T::Triangles;
    let mut expansion = Expansion {
        topology,
        rotate,
        marker,
        ranges: Vec::new(),
    };
    expansion.ranges.try_reserve_exact(ranges.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    let mut bytes = IndexBuffer::<B>::allocate(core, len)?;
    if let Input::Initial(values) = input {
        values.validate_with_marker(vertices, marker)?;
    }
    let mut first = 0;
    for &range in ranges {
        let offset = first as usize * format.width();
        let count = compile(topology, rotate, marker, input, range, format, &mut bytes[offset..]);
        expansion.ranges.push(GpuDrawRange { first, count });
        first += maximum(topology, range.count) as u32;
    }
    Ok(IndexBuffer {
        source,
        expanded: Some(expansion),
        format,
        capacity,
        editable,
        storage: Rc::new(BufferVersion::linear(core, key, LinearRole::Index, VersionBytes::initial(bytes))),
    })
}

impl Expansion {
    /// Recompile solely from the full validated input. No editable source shadow.
    pub(super) fn compile_set(&mut self, ranges: &[GpuDrawRange], data: &IndexData<'_>, format: IndexFormat, dest: &mut [u8]) {
        for (out, &range) in self.ranges.iter_mut().zip(ranges) {
            let offset = out.first as usize * format.width();
            out.count = compile(
                self.topology,
                self.rotate,
                self.marker,
                Input::Initial(data),
                range,
                format,
                &mut dest[offset..],
            );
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
    /// Reject an impossible procedural list entry before allocating its ramp.
    /// One 24-bit input range expands to at most three u32 indices per vertex.
    pub(crate) fn validate(core: &B::Core, topology: T, range: GpuDrawRange) -> Result<(), NcStatus> {
        let bytes = direct_count(topology, range)?.max(1) * 4;
        if bytes > B::max_buffer_bytes(core).min(MAX_BUFFER_BYTES as u64) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(())
    }

    /// No command can reach the cache after admission. Each draw retains
    /// only its own index binding, so replacing the entry is always legal.
    pub(crate) fn capture(
        cache: &mut Option<Self>,
        resources: &mut ResourceManager<B>,
        core: &Rc<B::Core>,

        primitive: GpuPrimitiveState,
        range: GpuDrawRange,
        instances: u32,
    ) -> Result<(DrawRange, Option<IndexBinding<B>>), NcStatus> {
        let key = (primitive.topology, range.first, range.count);
        if cache.as_ref().is_none_or(|r| r.key != key) {
            // Release the obsolete table and any otherwise unreferenced storage
            // before attempting to reserve the new listing.
            *cache = None;
            // Procedural ramps are prepared with the draw. They cannot issue
            // an independent copy during command recording.
            let buffer = build(core, resources.content_key()?, primitive, &[range], None, None)?;
            *cache = Some(Self { key, buffer });
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::derived::record(|work| work.ramps += 1);
        } else {
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::derived::record(|work| work.ramp_hits += 1);
        }
        let buffer = &cache.as_ref().unwrap().buffer;
        let count = buffer.expanded.as_ref().unwrap().ranges[0].count;
        Ok((DrawRange::Indices { first: 0, count, instances }, Some(buffer.capture())))
    }
}
