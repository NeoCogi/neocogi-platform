//! A recording is the sole writer of four typed arrays. Growth is geometric while
//! both replacement and compaction fit. Only the sealed block can lend their slices.
use super::*;

/// Bindings in recorded command order. Each version is owned once per captured use.
pub(super) struct Bindings<B: NativeResources> {
    /// Direct vertex and instance streams captured in pipeline declaration order.
    pub(super) vertices: Vec<VertexBinding<B>>,
    /// Exact source and sampler, in shader binding order.
    pub(super) textures: Vec<SampledBinding<B>>,
    /// Includes backend metadata after the public ranges.
    pub(super) uniforms: Vec<UniformBinding<B>>,
}

impl<B: NativeResources> Bindings<B> {
    /// Independent recordings allocate only the binding kinds they actually use.
    pub(super) fn new() -> Self {
        Self {
            vertices: Vec::new(),
            textures: Vec::new(),
            uniforms: Vec::new(),
        }
    }

    /// Elements consumed so far, in the same order as the range header.
    pub(super) fn lengths(&self) -> [usize; 3] {
        [self.vertices.len(), self.textures.len(), self.uniforms.len()]
    }
}

/// Byte sizes of the columns, in command, vertex, sampled, uniform order.
fn strides<B: NativeResources>() -> [usize; 4] {
    [
        size_of::<Command<B>>(),
        size_of::<VertexBinding<B>>(),
        size_of::<SampledBinding<B>>(),
        size_of::<UniformBinding<B>>(),
    ]
}

/// Allocate a replacement before disturbing the old data. Keep both allocations
/// charged through the move. Failure discards the candidate and refunds its share.
fn replace<T>(items: &mut Vec<T>, count: usize, charge: &mut PendingCharge) -> Result<(), NcStatus> {
    debug_assert!(count >= items.len());
    let old = charge.bytes();
    let bytes = |n: usize| n.checked_mul(size_of::<T>()).and_then(|v| v.checked_add(old)).ok_or(NC_E_OUT_OF_RANGE);
    charge.resize_unique(bytes(count)?)?;
    let mut next = Vec::new();
    // Exercise Vec's real error and rollback path without exhausting RAM.
    #[cfg(test)]
    let count = if crate::gpu::testing::reservation().is_ok() { count } else { usize::MAX };
    let result = next
        .try_reserve_exact(count)
        .map_err(|_| NC_E_OUT_OF_MEMORY)
        .and_then(|_| charge.resize_unique(bytes(next.capacity())?));
    if let Err(error) = result {
        drop(next);
        charge.resize_unique(old)?;
        return Err(error);
    }
    let previous = items.capacity() * size_of::<T>();
    next.append(items);
    *items = next;
    charge.resize_unique(charge.bytes() - previous)
}

impl<B: NativeResources> ViewData<B> {
    /// Capacity in elements. Scopes retain their own logical-only charge.
    fn capacities(&self) -> [usize; 4] {
        [
            self.commands.capacity(),
            self.bindings.vertices.capacity(),
            self.bindings.textures.capacity(),
            self.bindings.uniforms.capacity(),
        ]
    }

    /// Occupied elements, including clears, but excluding validated empty draws.
    fn lengths(&self) -> [usize; 4] {
        let [v, t, u] = self.bindings.lengths();
        [self.commands.len(), v, t, u]
    }

    /// Install the requested capacities one at a time. Earlier successful moves
    /// remain charged if the next fails and the view must be rejected.
    fn resize(&mut self, next: [usize; 4]) -> Result<(), NcStatus> {
        let old = self.capacities();
        if next[0] != old[0] {
            replace(&mut self.commands, next[0], &mut self.base)?;
        }
        if next[1] != old[1] {
            replace(&mut self.bindings.vertices, next[1], &mut self.base)?;
        }
        if next[2] != old[2] {
            replace(&mut self.bindings.textures, next[2], &mut self.base)?;
        }
        if next[3] != old[3] {
            replace(&mut self.bindings.uniforms, next[3], &mut self.base)?;
        }
        Ok(())
    }

    /// Compact before sharing the charge or allowing a separate operation to
    /// consume its headroom. An allocator may still supply excess capacity.
    pub(super) fn compact(&mut self) -> Result<(), NcStatus> {
        self.resize(self.lengths())
    }

    /// A logical query charges its operation independently of the shared block.
    /// Avoid consuming the room needed to compact a pending sparse array.
    pub(super) fn reserve_scope(&mut self) -> Result<(), NcStatus> {
        let strides = strides::<B>();
        let sizes = self.capacities();
        let used = self.lengths();
        if (0..4).any(|i| sizes[i] > used[i] && sizes[i] * strides[i] + size_of::<crate::gpu::query::Operation>() > self.base.available()) {
            self.compact()?;
        }
        Ok(())
    }

    /// Keep space to compact the largest sparse array. The byte ceiling is
    /// 64 MiB, so even doubling all four capacities fits a 32-bit usize.
    pub(super) fn reserve_command(&mut self, bindings: [usize; 3], empty: bool) -> Result<(), NcStatus> {
        let extra = [1, bindings[0], bindings[1], bindings[2]];
        let limits = self.capacities();
        let lengths = self.lengths();
        let needed = std::array::from_fn(|i| lengths[i] + extra[i]);
        let bytes = strides::<B>();
        let fits = |n: &[usize; 4]| (0..4).all(|i| n[i] <= limits[i]);
        if !empty && fits(&needed) {
            return Ok(());
        }
        let available = self.base.available();
        if empty {
            // Validate the same hypothetical draw even when no bindings escape.
            let cost: usize = (0..4).map(|i| extra[i] * bytes[i]).sum();
            if cost > available {
                self.compact()?;
            }
            return if cost <= self.base.available() { Ok(()) } else { Err(NC_E_OUT_OF_RANGE) };
        }
        let mut growth = 0;
        let mut headroom = 0;
        let mut next = limits;
        for i in 0..4 {
            if needed[i] > limits[i] {
                next[i] = needed[i].max(2 * limits[i]);
                growth += next[i] * bytes[i];
            }
            if next[i] > needed[i] {
                headroom = headroom.max(next[i] * bytes[i]);
            }
        }
        // Conservative: allow even all replacements plus one compaction at
        // once. If this would deny admission, remove slack and grow tightly.
        if growth + headroom > available {
            self.compact()?;
            return self.resize(needed);
        }
        self.resize(next)
    }

    /// Sum only actual records for replay. Spare capacity is paid once by the
    /// shared physical charge, independent of the number of occurrences.
    pub(super) fn replay_bytes(&self) -> Result<usize, NcStatus> {
        let lengths = self.lengths();
        let capacities = self.capacities();
        let bytes = strides::<B>();
        let spare: usize = (0..4).map(|i| (capacities[i] - lengths[i]) * bytes[i]).sum();
        (self.base.bytes() - spare)
            .checked_add(size_of_val(self.scopes.operations.as_slice()))
            .ok_or(NC_E_OUT_OF_RANGE)
    }
}
