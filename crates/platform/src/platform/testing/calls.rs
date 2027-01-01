//! Typed interception of real native GL initialization calls, in unit tests only.
use std::{cell::Cell, ffi::c_void};
/// Exact system ABI supplied by SDL for glBufferData.
type BufferData = unsafe extern "system" fn(u32, isize, *const c_void, u32);
/// Exact GL byte-copy ABI, including pointer-sized signed offsets.
#[cfg(test)]
type CopyBuffer = unsafe extern "system" fn(u32, u32, isize, isize, isize);
/// Actual map of an upload interval, distinct from allocation or readback.
#[cfg(test)]
type MapBufferRange = unsafe extern "system" fn(u32, isize, isize, u32) -> *mut c_void;
/// Exact system ABI supplied by SDL for glTexStorage2D.
type ImageData = unsafe extern "system" fn(u32, i32, u32, i32, i32);
/// Exact system ABI supplied by SDL for glLinkProgram.
type LinkProgram = unsafe extern "system" fn(u32);

/// Native calls rather than logical resource versions; never compiled into deployed providers.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Calls {
    /// Count actual native write maps and direct buffer payloads.
    #[cfg(test)]
    pub(crate) writes: u64,
    /// Copies between native stores, independent of host uploads.
    #[cfg(test)]
    pub(crate) copies: u64,
    /// Actual immutable buffer initialization calls.
    buffers: u64,
    /// Full stores matching the three captured vec4 positions in the reservation test.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    vertex_stores_48: u64,
    /// Actual image initialization/allocation calls, including the UI atlas.
    images: u64,
    /// Actual complete program links.
    links: u64,
}
#[cfg(all(test, feature = "glow", target_os = "linux"))]
impl Calls {
    /// Include both empty allocations and initialization with a payload.
    pub(crate) fn vertex_stores_48(&self) -> u64 {
        self.vertex_stores_48
    }
}
thread_local! {
    /// Typed dispatch pointers follow SDL's current-thread context affinity.
    #[cfg(test)]
    static COPY: Cell<Option<CopyBuffer>> = const { Cell::new(None) };
    #[cfg(test)]
    static MAP:Cell<Option<MapBufferRange>>=const {Cell::new(None)};
    static BUFFER: Cell<Option<BufferData>> = const { Cell::new(None) };
    static IMAGE: Cell<Option<ImageData>> = const { Cell::new(None) };
    static LINK: Cell<Option<LinkProgram>> = const { Cell::new(None) };
    /// Tests serialize complete native context lifetimes; no cross-thread native state is shared.
    static COUNTS: Cell<Calls> = Cell::new(Calls::default());
}
/// Read and reset counts at the setup/cold/warm boundaries.
pub(crate) fn take() -> Calls {
    COUNTS.with(|value| value.replace(Calls::default()))
}
/// Forward the native call without changing any argument or caller memory obligation.
unsafe extern "system" fn buffer(target: u32, size: isize, data: *const c_void, usage: u32) {
    COUNTS.with(|cell| {
        let mut value = cell.get();
        value.buffers += 1;
        #[cfg(test)]
        if !data.is_null() {
            value.writes += 1;
        }
        #[cfg(all(test, feature = "glow", target_os = "linux"))]
        if target == glow::ARRAY_BUFFER && size == 48 {
            value.vertex_stores_48 += 1;
        }
        cell.set(value);
    });
    // SAFETY: The loader installs the exact typed function for the live owning context.
    unsafe { BUFFER.with(|function| function.get().unwrap()(target, size, data, usage)) };
}
/// Count actual copy commands even if they later report an error.
#[cfg(test)]
unsafe extern "system" fn copy(src: u32, dst: u32, offset: isize, target: isize, len: isize) {
    COUNTS.update(|mut value| {
        value.copies += 1;
        value
    });
    // SAFETY: forward every argument unchanged to this context's GL procedure.
    unsafe { COPY.with(|f| f.get().unwrap()(src, dst, offset, target, len)) }
}
/// The first attempted map counts even if the driver refuses it.
#[cfg(test)]
unsafe extern "system" fn map(target: u32, offset: isize, len: isize, flags: u32) -> *mut c_void {
    if flags & glow::MAP_WRITE_BIT != 0 {
        COUNTS.with(|cell| {
            let mut value = cell.get();
            value.writes += 1;
            cell.set(value);
        });
    }
    // SAFETY: forward unchanged to the live dispatch installed by the loader.
    unsafe { MAP.with(|f| f.get().unwrap()(target, offset, len, flags)) }
}
/// Count allocation of an entire immutable 2D chain once, independent of uploads.
unsafe extern "system" fn image(target: u32, levels: i32, internal: u32, width: i32, height: i32) {
    COUNTS.with(|cell| {
        let mut value = cell.get();
        value.images += 1;
        cell.set(value);
    });
    // SAFETY: SDL provided glTexStorage2D for this exact current context.
    unsafe { IMAGE.with(|function| function.get().unwrap()(target, levels, internal, width, height)) };
}
/// Count actual native linkage separately from logical pipeline construction.
unsafe extern "system" fn link(program: u32) {
    COUNTS.with(|cell| {
        let mut value = cell.get();
        value.links += 1;
        cell.set(value);
    });
    // SAFETY: SDL provided glLinkProgram for this exact current context.
    unsafe { LINK.with(|function| function.get().unwrap()(program)) };
}
/// Interpose the three production upload/link seams with their exact typed signatures.
pub(crate) fn load(name: &str, pointer: *const c_void) -> *const c_void {
    if pointer.is_null() {
        return pointer;
    }
    // SAFETY: Each matched name specifies exactly the function ABI represented by its alias.
    unsafe {
        match name {
            #[cfg(test)]
            "glCopyBufferSubData" => {
                COPY.with(|value| value.set(Some(std::mem::transmute::<*const c_void, CopyBuffer>(pointer))));
                copy as *const c_void
            }
            #[cfg(test)]
            "glMapBufferRange" => {
                MAP.with(|value| value.set(Some(std::mem::transmute::<*const c_void, MapBufferRange>(pointer))));
                map as *const c_void
            }
            "glBufferData" => {
                BUFFER.with(|value| value.set(Some(std::mem::transmute::<*const c_void, BufferData>(pointer))));
                buffer as *const c_void
            }
            "glTexStorage2D" => {
                IMAGE.with(|value| value.set(Some(std::mem::transmute::<*const c_void, ImageData>(pointer))));
                image as *const c_void
            }
            "glLinkProgram" => {
                LINK.with(|value| value.set(Some(std::mem::transmute::<*const c_void, LinkProgram>(pointer))));
                link as *const c_void
            }
            _ => pointer,
        }
    }
}
