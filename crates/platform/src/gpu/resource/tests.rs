//! Real generated COM calls exercise provenance, reentry and version lifetimes.
use super::*;
use neocogi_com_sdk::{ComArc, NcCopyFromBufferOffset};
use crate::gpu::testing::device as new_device;
type Fixture = crate::gpu::testing::TestDevice<crate::gpu::testing::Backend>;
use neocogi_com_sdk::{ComResult, ComInlineValue, NcOutputWriter};

/// Deliberate provider behavior at a foreign-source boundary.
enum ReadMode {
    /// Initialize every requested byte.
    Exact,
    /// Return success with an incomplete initialized prefix.
    Short,
    /// Return a normal provider error.
    Fail,
    /// Transfer the sole frame out of the shared source on its first failed read.
    AbandonFrame(Cell<Option<ComBox<IRenderRecordingFrameAbi>>>),
    /// Change the total header between admission and final validation.
    Changing,
    /// Drop an unrelated surface during a foreign read.
    Release(Cell<Option<ComArc<IRenderSurfaceAbi>>>),
    /// Destroy a resource owner while an update is copying outside its local gate.
    DropBuffer(Rc<RefCell<Option<ComBox<IGpuBufferAbi>>>>),
    /// Release a resource or a surface while providing a header.
    DropOnHeader(Cell<Option<ComBox<neocogi_com_sdk::IUnknown>>>),
    ReleaseOnHeader(Cell<Option<ComArc<IRenderSurfaceAbi>>>),
    /// Check that a shared surface cannot obtain a second encoder.
    Reenter(ComArc<IRenderSurfaceAbi>, Rc<Cell<Option<NcStatus>>>),
}

#[com_object(persist = false, interfaces(IGpuDataSource))]
/// Typed CPU provider; all probes use ordinary valid output storage.
struct Bytes {
    /// Producer-owned immutable input bytes.
    bytes: Vec<u8>,
    /// Which adversarial boundary this source exercises.
    mode: ReadMode,
    /// Header-call count proves changing metadata is checked.
    headers: Cell<u32>,
    /// Observe whether validation reached the bulk copy.
    reads: Rc<Cell<usize>>,
    /// Maximum requested capacity proves reads remain bounded.
    largest: Rc<Cell<usize>>,
}
impl IGpuDataSource for Bytes {
    /// Header access is intentionally independent from output prefix publication.
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
        match &self.mode {
            ReadMode::DropOnHeader(owner) => drop(owner.take()),
            ReadMode::ReleaseOnHeader(owner) => drop(owner.take()),
            _ => {}
        }
        let previous = self.headers.replace(self.headers.get() + 1);
        ComResult::Ok(self.bytes.len() as u64 + u64::from(matches!(self.mode, ReadMode::Changing) && previous > 0))
    }
    /// Provider callbacks run before initialization, while the renderer holds no resource gate.
    fn read(&self, mut output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.reads.set(self.reads.get() + 1);
            self.largest.set(self.largest.get().max(output.capacity()));
            match &self.mode {
                ReadMode::Fail => return Err(NC_E_INVALID_ARG),
                ReadMode::AbandonFrame(frame) => {
                    drop(frame.take());
                    return Err(NC_E_INVALID_ARG);
                }
                ReadMode::Release(surface) => drop(surface.take()),
                ReadMode::DropBuffer(owner) => {
                    let removed = owner.borrow_mut().take();
                    drop(removed);
                }
                ReadMode::Reenter(surface, result) => {
                    result.set(Some(surface.query::<IRenderEncoderAbi>().unwrap_err()));
                }
                ReadMode::DropOnHeader(_) | ReadMode::ReleaseOnHeader(_) | ReadMode::Exact | ReadMode::Short | ReadMode::Changing => {}
            }
            let start = usize::try_from(output.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
            let count = if matches!(self.mode, ReadMode::Short) {
                output.capacity().saturating_sub(1)
            } else {
                output.capacity()
            };
            let end = start.checked_add(count).ok_or(NC_E_OUT_OF_RANGE)?;
            output.extend_from_slice(self.bytes.get(start..end).ok_or(NC_E_OUT_OF_RANGE)?)
        })
    }
}

/// Builds a real provider plus independent observations of its bulk-read behavior.
fn source(bytes: Vec<u8>, mode: ReadMode) -> (ComArc<IGpuDataSourceAbi>, Rc<Cell<usize>>, Rc<Cell<usize>>) {
    let reads = Rc::new(Cell::new(0));
    let largest = Rc::new(Cell::new(0));
    let value = ComArc::new(Bytes {
        bytes,
        mode,
        headers: Cell::new(0),
        reads: reads.clone(),
        largest: largest.clone(),
    });
    (value, reads, largest)
}

/// An import can release its reference independently of another native image owner.
#[test]
fn image_import_shares_native_storage_without_public_com_cycles() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let core = device.core();
    let image = crate::gpu::testing::Image::ordinary(core.clone(), Size { width: 1, height: 1 }, 7);
    let other = crate::gpu::testing::Image::ordinary(crate::gpu::testing::Core::new(), Size { width: 1, height: 1 }, 8);
    assert!(matches!(device.import_native(other), Err(RENDER_E_OWNER)));
    let mut imported = device.import_native(image.clone()).unwrap();
    assert!(imported.query_ref::<ITextureAbi>().is_err());
    assert!(imported.query_ref::<IRenderHostAbi>().is_err());
    let snapshot = device.texture_snapshot(imported.as_com_ref()).unwrap();
    assert!(snapshot.pixels().is_none());
    assert!(imported.query_ref::<IGpuBufferAbi>().is_err());
    assert!(Rc::ptr_eq(snapshot.imported_image().unwrap(), &image));
    assert_eq!(
        crate::gpu::testing::write_pixels(&mut device, imported.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[0; 4]),
        Err(RENDER_E_PERMISSION)
    );
    let native = snapshot.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    assert!(Rc::ptr_eq(&native, &image));

    drop((imported, snapshot));

    assert_eq!(native.origin(), Some(7));
}

/// Complete buffer descriptor for a supplied byte payload.
fn buffer(device: &mut Fixture, bytes: &[u8]) -> ComBox<IGpuBufferAbi> {
    let (source, _, _) = source(bytes.to_vec(), ReadMode::Exact);
    device
        .create_buffer(
            GpuBufferDesc {
                byte_len: bytes.len() as u64,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap()
}

/// Large byte payloads avoid semantic-vertex codec limits and use bounded output chunks.
#[test]
fn exclusive_buffer_creation_reads_bounded_chunks_and_exposes_no_renderer() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let bytes: Vec<_> = (0..SOURCE_CHUNK * 2 + 20).map(|n| n as u8).collect();
    let (source, reads, largest) = source(bytes.clone(), ReadMode::Exact);
    let owner = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: bytes.len() as u64,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    assert_eq!(reads.get(), 3);
    assert_eq!(largest.get(), SOURCE_CHUNK);
    assert!(owner.query_ref::<IRenderDeviceAbi>().is_err());
    assert!(owner.query_ref::<IRenderSurfaceAbi>().is_err());
    assert!(surface.query::<IRenderHostAbi>().is_err());
    assert_eq!(device.buffer_snapshot(owner.as_com_ref()).unwrap().bytes.as_slice(), bytes);
}

/// No public owner promotion occurs; captured A/B versions determine actual byte retirement.
#[test]
fn weak_expiry_does_not_invalidate_snapshots_of_retained_versions() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let mut owner = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let first = crate::gpu::testing::upload_page(&mut device, owner.as_com_mut(), &[1, 2, 3, 4]).unwrap();
    let weak = device.resources().observe(owner.as_com_ref()).unwrap();
    let before = device.page_snapshot(first.as_com_ref()).unwrap();
    let second = crate::gpu::testing::upload_page(&mut device, owner.as_com_mut(), &[9; 4]).unwrap();
    let after = device.page_snapshot(second.as_com_ref()).unwrap();
    drop((first, second));
    assert!(!Rc::ptr_eq(&before, &after));

    drop(owner);
    assert!(weak.strong_count() == 0);
    assert_eq!(before.bytes().as_slice(), &[1, 2, 3, 4]);
    assert_eq!(after.bytes().as_slice(), &[9; 4]);

    drop(before);

    drop(after);
}

/// A public page owns a registration independently of its mutable allocation.
#[test]
fn page_registration_failure_does_not_consume_a_slot() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let mut buffer = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4,
                memory: GpuMemory::Upload,
                usage: GpuBufferUsage::VERTEX,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    device.resources().fail_next_reservation::<IGpuBufferPageAbi>();
    assert_eq!(device.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(NC_E_OUT_OF_MEMORY));
    let mut pages = (0..3)
        .map(|_| device.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap())
        .collect::<Vec<_>>();
    drop(buffer);
    device
        .append_buffer(pages[0].as_com_mut(), NcCopyFromBufferOffset::new(0, &[3]))
        .into_result()
        .unwrap();

    drop(pages);
}

/// Exercise failures at both reservation boundaries.
#[test]
fn failed_vertex_registration_leaves_neither_entry() {
    let mut device = Fixture::with_compiler(
        crate::gpu::testing::Core::new(),
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap()),
    );

    {
        device.fail_next_buffer_registration();
        assert!(matches!(
            device.create_buffer(
                GpuBufferDesc {
                    byte_len: 4,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Upload
                },
                neocogi_com_sdk::ComOption::None
            ),
            ComResult::Err(NC_E_OUT_OF_MEMORY)
        ));

        let tables = device.resources();
        assert_eq!(tables.occupied::<IGpuBufferAbi>(), 0);
        assert_eq!(tables.occupied::<IGpuBufferPageAbi>(), 0);
    }
}

/// Short prefixes/errors/changing headers roll back the entire unpublished candidate.
#[test]
fn failed_sources_preserve_current_buffer_and_discard_candidates() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let owner = buffer(&mut device, &[1, 2, 3, 4]);
    let before = device.buffer_snapshot(owner.as_com_ref()).unwrap();
    for mode in [ReadMode::Short, ReadMode::Fail, ReadMode::Changing] {
        let (input, _, _) = source(vec![9; 4], mode);
        assert!(
            device
                .create_buffer(
                    GpuBufferDesc {
                        byte_len: 4,
                        usage: GpuBufferUsage::VERTEX,
                        memory: GpuMemory::Device
                    },
                    neocogi_com_sdk::ComOption::Some(input.as_com_ref())
                )
                .into_result()
                .is_err()
        );
        let after = device.buffer_snapshot(owner.as_com_ref()).unwrap();
        assert!(Rc::ptr_eq(&before, &after));
    }
}

/// Identical interface shapes cannot substitute another device's registered object.
#[test]
fn different_devices_and_forged_buffers_reject() {
    #[com_object(persist = false, interfaces(IGpuBuffer), ownership = exclusive)]
    /// Valid foreign COM implementation with no renderer provenance.
    struct Forged {
        identity: DriverIdentity,
    }
    impl neocogi_platform::render::abi::IRenderDriverBound for Forged {
        fn driver_identity(&self) -> ComResult<neocogi_com_sdk::ComArc<neocogi_platform::render::abi::IRenderDriverIdentityAbi>, neocogi_com_sdk::NcStatus> {
            ComResult::Ok(self.identity.clone())
        }
    }
    impl IGpuBuffer for Forged {}
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let mut other = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let owner = buffer(&mut device, &[0; 4]);
    let forged: ComBox<IGpuBufferAbi> = ComBox::new(Forged {
        identity: device.driver_identity().into_result().unwrap(),
    });
    assert!(matches!(device.buffer_info(forged.as_com_ref()), ComResult::Err(RENDER_E_OWNER)));
    assert!(matches!(other.buffer_snapshot(owner.as_com_ref()), Err(RENDER_E_OWNER)));
    device.buffer_snapshot(owner.as_com_ref()).unwrap();
    assert!(matches!(device.buffer_snapshot(forged.as_com_ref()), Err(RENDER_E_OWNER)));
}

/// A provider error bypasses final selection. It still has to release a
/// recording abandoned by the provider before the surface returns.
#[test]
fn failed_static_read_discards_an_abandoned_frame() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();

    for shader in [false, true] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let rect = Rect { x: 0, y: 0, width: 4, height: 4 };
        let mut view = device
            .begin_view(frame.as_com_mut(), surface.as_com_ref(), RenderViewRoot { local: rect, target: rect })
            .into_result()
            .unwrap();
        device.clear_color(view.as_com_mut(), 0).into_result().unwrap();

        let (input, reads, _) = source(vec![1; 4], ReadMode::AbandonFrame(Cell::new(Some(frame))));
        if shader {
            assert_eq!(
                device
                    .create_shader(GpuShaderStage::Vertex, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
                    .err()
                    .unwrap()
                    .status,
                NC_E_INVALID_ARG
            );
        } else {
            assert!(matches!(
                device.create_buffer(
                    GpuBufferDesc {
                        byte_len: 4,
                        usage: GpuBufferUsage::VERTEX,
                        memory: GpuMemory::Device
                    },
                    neocogi_com_sdk::ComOption::Some(input.as_com_ref())
                ),
                ComResult::Err(NC_E_INVALID_ARG)
            ));
        }
        assert_eq!(reads.get(), 1);
    }
}

/// The resource reader/writer gate is never retained through a foreign read that removes its owner.
#[test]
fn owner_removal_during_static_creation_does_not_pin_another_public_value() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let owner = buffer(&mut device, &[1; 4]);
    let weak = device.resources().observe(owner.as_com_ref()).unwrap();
    let captured = device.buffer_snapshot(owner.as_com_ref()).unwrap();
    let owner = Rc::new(RefCell::new(Some(owner)));
    let (input, _, _) = source(vec![2; 4], ReadMode::DropBuffer(owner.clone()));
    let created = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(input.as_com_ref()),
        )
        .into_result()
        .unwrap();
    assert!(owner.borrow().is_none());
    assert!(weak.strong_count() == 0);
    assert_eq!(captured.bytes.as_slice(), [1; 4]);

    drop(created);
}

/// CPU input methods cannot borrow native/device preparation state recursively.
#[test]
fn resources_cannot_expose_an_encoder_and_the_outer_copy_remains_valid() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let status = Rc::new(Cell::new(None));
    let (input, _, _) = source(vec![7; 4], ReadMode::Reenter(surface.clone(), status.clone()));
    let owner = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(input.as_com_ref()),
        )
        .into_result()
        .unwrap();
    assert_eq!(status.get(), Some(neocogi_com_sdk::NC_E_NOINTERFACE));
    assert_eq!(device.buffer_snapshot(owner.as_com_ref()).unwrap().bytes.as_slice(), [7; 4]);
}

/// Rectangle composition crosses pixel rows without changing other dynamic texels.
#[test]
fn texture_upload_preserves_pixels_outside_the_admitted_dynamic_patch() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let mut owner = device
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 256, height: 256 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    assert!(owner.query_ref::<ITextureAbi>().is_err());
    crate::gpu::testing::write_pixels(
        &mut device,
        owner.as_com_mut(),
        Rect { x: 0, y: 0, width: 256, height: 256 },
        &vec![7; 256 * 256 * 4],
    )
    .unwrap();
    let patch: Vec<_> = (0..201 * 201 * 4).map(|n| n as u8).collect();
    crate::gpu::testing::write_pixels(&mut device, owner.as_com_mut(), Rect { x: 5, y: 7, width: 201, height: 201 }, &patch).unwrap();
    let snapshot = device.texture_snapshot(owner.as_com_ref()).unwrap();
    let mut expected = vec![7; 256 * 256 * 4];
    for row in 0..201 {
        expected[((row + 7) * 256 + 5) * 4..((row + 7) * 256 + 206) * 4].copy_from_slice(&patch[row * 201 * 4..(row + 1) * 201 * 4]);
    }
    assert_eq!(snapshot.pixels().unwrap(), expected);
}

/// All pointer-free descriptors still reject unknown open-enum and inconsistent size values.
#[test]
fn malformed_shapes_and_overflowing_uploads_reject_before_state_changes() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let (input, reads, _) = source(vec![0; 4], ReadMode::Exact);
    for desc in [
        GpuBufferDesc {
            byte_len: 0,
            usage: GpuBufferUsage::VERTEX,
            memory: GpuMemory::Device,
        },
        GpuBufferDesc {
            byte_len: u64::from(u32::MAX) * 4,
            usage: GpuBufferUsage::VERTEX,
            memory: GpuMemory::Device,
        },
    ] {
        assert!(
            device
                .create_buffer(desc, neocogi_com_sdk::ComOption::Some(input.as_com_ref()))
                .into_result()
                .is_err()
        );
    }
    for desc in [
        GpuTextureDesc::sampled_2d(Size { width: 0, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
        GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat(255), GpuTextureUpdate::Static),
        GpuTextureDesc {
            mip_count: 2,
            ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::R32Uint, GpuTextureUpdate::Static)
        },
        GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Stencil8, GpuTextureUpdate::Static),
    ] {
        assert!(
            device
                .create_texture(desc, neocogi_com_sdk::ComOption::Some(input.as_com_ref()))
                .into_result()
                .is_err()
        );
    }
    assert_eq!(reads.get(), 0);
    let mut owner = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut page = device.acquire_upload_page(owner.as_com_mut()).into_result().unwrap();
    for (offset, bytes) in [(1, &[1; 4][..]), (u64::MAX, &[2; 2][..]), (0, &[][..])] {
        assert_eq!(
            device
                .append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(offset, bytes))
                .into_result()
                .err(),
            Some(NC_E_INVALID_ARG)
        );
    }
    assert_eq!(device.page_info(page.as_com_ref()).into_result().unwrap().initialized, 0);
}

/// Captured native owners keep the physical core alive after the execution device drops.
#[test]
fn native_backing_keeps_only_the_physical_core_alive() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let weak_device = device.lifetime();
    let core = device.core();
    let weak_core = Rc::downgrade(&core);
    let metadata = device.driver_identity().into_result().unwrap();
    let surface = device.framebuffer().unwrap();

    let owner = buffer(&mut device, &[1, 2, 3, 4]);
    let captured = device.buffer_snapshot(owner.as_com_ref()).unwrap();
    let native = captured.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    drop((captured, owner, surface, device, core));
    assert!(weak_device.upgrade().is_none());
    assert!(weak_core.upgrade().is_some());

    drop(native);
    assert!(weak_core.upgrade().is_none());

    assert!(metadata.query::<IRenderDriverIdentityAbi>().is_ok());
}

#[com_object(persist = false, interfaces(IGpuPipelineSource))]
/// Complete independently callable pipeline descriptor source.
struct PipelineSource {
    /// Exact copied header.
    info: GpuPipelineInfo,
    /// Explicit stream layouts.
    layouts: Vec<GpuVertexBufferLayout>,
    /// Explicit location footprints.
    attributes: Vec<GpuVertexAttribute>,
    /// Reflected stage resource expectations.
    bindings: Vec<GpuShaderBinding>,
}
/// Uses the output protocol rather than returning caller-owned vectors across COM.
fn copy<T: ComInlineValue>(values: &[T], mut output: NcOutputWriter<'_, T>) -> Result<(), NcStatus> {
    let start = usize::try_from(output.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
    let end = start.checked_add(output.capacity()).ok_or(NC_E_OUT_OF_RANGE)?;
    output.extend_from_slice(values.get(start..end).ok_or(NC_E_OUT_OF_RANGE)?)
}
impl IGpuPipelineSource for PipelineSource {
    /// Header is immutable across all descriptor callbacks.
    fn info(&self) -> ComResult<GpuPipelineInfo, NcStatus> {
        ComResult::Ok(self.info)
    }
    /// Copies the requested stream prefix exactly.
    fn vertex_buffers(&self, output: NcOutputWriter<'_, GpuVertexBufferLayout>) -> ComResult<(), NcStatus> {
        copy(&self.layouts, output).into()
    }
    /// Copies the requested location prefix exactly.
    fn attributes(&self, output: NcOutputWriter<'_, GpuVertexAttribute>) -> ComResult<(), NcStatus> {
        copy(&self.attributes, output).into()
    }
    /// Copies the requested binding prefix exactly.
    fn bindings(&self, output: NcOutputWriter<'_, GpuShaderBinding>) -> ComResult<(), NcStatus> {
        copy(&self.bindings, output).into()
    }
    /// This fixture declares no transform feedback.
    fn feedback_varyings(&self, _: NcOutputWriter<'_, GpuFeedbackVarying>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
}

/// Shader source used by a generic float3 position pipeline, with no scene object.
const GRAPHICS: &str = r#"(module
  (vertex vs ((position vec3 (location 0))) (returns vec4 (builtin position)) (return (vec4 position 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.2 0.4 0.8 1.0))))"#;

/// Creates an actual typed shader owner through the public encoder ABI.
fn shader(device: &mut Fixture, stage: GpuShaderStage, entry: &[u8]) -> ComBox<IGpuShaderAbi> {
    let (code, _, _) = source(GRAPHICS.as_bytes().to_vec(), ReadMode::Exact);
    device.create_shader(stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, entry)).unwrap()
}

/// The native pipeline owns immutable artifacts, not shared promotions of its shader inputs.
#[test]
fn pipeline_retains_shader_artifacts_after_exclusive_shader_owners_expire() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let vertex = shader(&mut device, GpuShaderStage::Vertex, b"vs");
    let fragment = shader(&mut device, GpuShaderStage::Fragment, b"fs");
    let weak_vertex = device.resources().observe(vertex.as_com_ref()).unwrap();
    let layout: ComArc<IGpuPipelineSourceAbi> = ComArc::new(PipelineSource {
        info: GpuPipelineInfo {
            vertex_buffer_count: 1,
            attribute_count: 1,
            ..GpuPipelineInfo::default()
        },
        layouts: vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 12,
            step: GpuStepMode::Vertex,
        }],
        attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x3)],
        bindings: Vec::new(),
    });
    let pipeline = device
        .create_pipeline(surface.as_com_ref(), layout.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap();
    drop(vertex);
    drop(fragment);
    assert!(weak_vertex.strong_count() == 0);
    let captured = device.pipeline_snapshot(pipeline.as_com_ref()).unwrap();
    assert_eq!(captured.vertex.artifact.entry, "vs");
    assert_eq!(captured.fragment.artifact.entry, "fs");
    assert_eq!(captured.attributes()[0].format, GpuVertexFormat::Float32x3);
    assert!(captured.vertex.artifact.code.wgsl().unwrap().contains("@vertex"));
    let reports = [&captured.vertex, &captured.fragment].map(|stage| {
        use neocogi_com_sdk::{ComBytesExt, NC_OK};
        // The pipeline can still ask both original writers to specialize
        // after the application has released its two shader handles.
        let report = &stage.compilation.report;
        let variant = report
            .specialize_result(
                ShaderVariantRequest {
                    kind: ShaderVariantKind::Raster,
                    feedback: neocogi_com_sdk::ComOption::None,
                },
                NcCopyFromBufferOffset::new(0, &[]),
                NcCopyFromBufferOffset::new(0, &[]),
                u64::MAX,
            )
            .into_result()
            .unwrap();
        assert_eq!(variant.status().into_result(), Ok(NC_OK.code()));
        assert_eq!(
            variant.code().into_result().unwrap().to_vec().unwrap(),
            stage.artifact.code.wgsl().unwrap().as_bytes()
        );
        report.downgrade()
    });
    let core = device.core();

    let first = captured.native(0, &mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    core.fail_next();
    assert!(captured.native(1, &mut crate::gpu::testing::Preparation::new(&core)).is_err());
    assert!(Rc::ptr_eq(
        &first,
        &captured.native(0, &mut crate::gpu::testing::Preparation::new(&core)).unwrap()
    ));
    let second = captured.native(1, &mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    {
        let mut preparation = crate::gpu::testing::Preparation::new(&core);
        for id in 2..MAX_PIPELINE_VARIANTS {
            captured.native(id as u8, &mut preparation).unwrap();
        }
        let next = MAX_PIPELINE_VARIANTS as u8;
        core.fail_next();
        assert!(captured.native(next, &mut preparation).is_err());
        assert!(Rc::ptr_eq(&first, &captured.native(0, &mut preparation).unwrap()));
        captured.native(next, &mut preparation).unwrap();
        assert_eq!(captured.variants.borrow().len(), MAX_PIPELINE_VARIANTS);
        assert!(Rc::ptr_eq(&second, &captured.native(1, &mut preparation).unwrap()));
        assert!(!Rc::ptr_eq(&first, &captured.native(0, &mut preparation).unwrap()));
        assert_eq!(captured.variants.borrow().len(), MAX_PIPELINE_VARIANTS);
    }
    let weak_source = Rc::downgrade(&captured);
    drop((captured, pipeline));
    assert!(weak_source.upgrade().is_none(), "native siblings never own their source");
    assert!(
        reports.iter().all(|r| r.upgrade().unwrap().is_none()),
        "native receipts cannot keep a writer alive"
    );

    drop(first);

    drop(second);

    assert_eq!(core.created(), MAX_PIPELINE_VARIANTS + 2);
    assert_eq!(core.destroyed(), core.created());
    assert!(weak_vertex.strong_count() == 0);
}

/// Correctly typed but inconsistent descriptors cannot defer validation to a native driver.
#[test]
fn incompatible_attribute_footprints_and_shader_shapes_reject() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let vertex = shader(&mut device, GpuShaderStage::Vertex, b"vs");
    let fragment = shader(&mut device, GpuShaderStage::Fragment, b"fs");
    for (stride, format, offset) in [
        (8, GpuVertexFormat::Float32x3, 0),
        (12, GpuVertexFormat::Uint32x3, 0),
        (12, GpuVertexFormat::Float32x3, 1),
        (u32::MAX, GpuVertexFormat::Float32x3, 0),
    ] {
        let layout: ComArc<IGpuPipelineSourceAbi> = ComArc::new(PipelineSource {
            info: GpuPipelineInfo {
                vertex_buffer_count: 1,
                attribute_count: 1,
                ..GpuPipelineInfo::default()
            },
            layouts: vec![GpuVertexBufferLayout {
                slot: 0,
                stride,
                step: GpuStepMode::Vertex,
            }],
            attributes: vec![GpuVertexAttribute::stream(0, 0, offset, format)],
            bindings: Vec::new(),
        });
        assert!(
            device
                .create_pipeline(surface.as_com_ref(), layout.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result()
                .is_err()
        );
    }
}

/// A packed four-byte field must start on a word boundary, even inside the stride.
#[test]
fn packed_color_footprint_uses_webgpu_alignment() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let code = r#"(module
  (vertex vs ((color vec4 (location 0))) (returns vec4 (builtin position))
    (return (vec4 (. color xy) 0.0 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
    let (input, _, _) = source(code.as_bytes().to_vec(), ReadMode::Exact);
    let vertex = device
        .create_shader(GpuShaderStage::Vertex, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fragment = device
        .create_shader(GpuShaderStage::Fragment, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    for offset in 0..=4 {
        let layout: ComArc<IGpuPipelineSourceAbi> = ComArc::new(PipelineSource {
            info: GpuPipelineInfo {
                vertex_buffer_count: 1,
                attribute_count: 1,
                ..GpuPipelineInfo::default()
            },
            layouts: vec![GpuVertexBufferLayout {
                slot: 0,
                stride: 8,
                step: GpuStepMode::Vertex,
            }],
            attributes: vec![GpuVertexAttribute::stream(0, 0, offset, GpuVertexFormat::Unorm8x4)],
            bindings: Vec::new(),
        });
        assert_eq!(
            device
                .create_pipeline(surface.as_com_ref(), layout.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result()
                .is_ok(),
            offset.is_multiple_of(4)
        );
    }
}

/// The byte footprint and interpolation agree in every case. Only equal
/// signedness at both the attribute and the stage link is admissible.
#[test]
fn signed_locations_reject_unsigned_aliases() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    for ty in ["i32", "u32"] {
        let code = format!(
            r#"(module
          (struct Out (p vec4 (builtin position)) (n i32 (location 0)))
          (vertex vs ((n i32 (location 0))) (returns Out) (return (Out (vec4 1.0) n)))
          (fragment fs ((n {ty} (location 0))) (returns vec4 (location 0)) (return (vec4 (f32 n)))))"#
        );
        let source = crate::gpu::source::Bytes::source(code.into_bytes());
        let vs = device
            .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let fs = device
            .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .unwrap();
        for format in [GpuVertexFormat::Sint32, GpuVertexFormat::Uint32] {
            let desc = crate::gpu::source::PipelineDesc {
                vertex_buffers: vec![GpuVertexBufferLayout {
                    slot: 0,
                    stride: 4,
                    step: GpuStepMode::Vertex,
                }],
                attributes: vec![GpuVertexAttribute::stream(0, 0, 0, format)],
                ..Default::default()
            }
            .source()
            .unwrap();
            let result = device
                .create_pipeline(surface.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                .into_result();
            assert_eq!(
                result.err(),
                if format == GpuVertexFormat::Sint32 && ty == "i32" {
                    None
                } else {
                    Some(NC_E_INVALID_ARG)
                }
            );
        }
    }
}

/// Equal varying shapes with conflicting interpolation reject before any native driver linking.
#[test]
fn independent_shader_stages_require_matching_interpolation() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let flat = "(interpolate flat)";
    let center = "(interpolate perspective center)";
    let centroid = "(interpolate perspective centroid)";
    for (vertex_interpolation, fragment_interpolation, expected) in [
        ("", "", true),
        ("", center, true),
        (center, "", true),
        (centroid, centroid, true),
        (flat, flat, true),
        (flat, "", false),
        ("", centroid, false),
        (centroid, center, false),
        (flat, centroid, false),
    ] {
        let code = format!(
            r#"(module
  (struct V (p vec4 (builtin position)) (color vec4 (location 0) {vertex_interpolation}))
  (vertex vs () (returns V) (return (V (vec4 0.0 0.0 0.5 1.0) (vec4 1.0))))
  (fragment fs ((color vec4 (location 0) {fragment_interpolation})) (returns vec4 (location 0)) (return color)))"#
        );
        let input = crate::gpu::source::Bytes::source(code.into_bytes());
        let vertex = device
            .create_shader(GpuShaderStage::Vertex, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let fragment = device
            .create_shader(GpuShaderStage::Fragment, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .unwrap();
        let desc = crate::gpu::source::PipelineDesc::default().source().unwrap();
        assert_eq!(
            device
                .create_pipeline(surface.as_com_ref(), desc.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result()
                .is_ok(),
            expected
        );
    }
}

/// Ownership, not an allocated numeric ID, separates versions and their native backings.
#[test]
fn owned_versions_stay_distinct_across_drivers_updates_and_owner_release() {
    let mut retained = Vec::new();
    let mut native = Vec::new();
    let mut metadata = Vec::new();
    for pixel in [17, 233] {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));

        let core = device.core();
        metadata.push(device.driver_identity().into_result().unwrap());
        let mut texture = device
            .create_texture(
                GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Streamed),
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[pixel; 4]).unwrap();
        let before = device.texture_snapshot(texture.as_com_ref()).unwrap();
        crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[pixel + 1; 4]).unwrap();
        let after = device.texture_snapshot(texture.as_com_ref()).unwrap();
        let a = before.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
        let b = after.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
        assert!(!Rc::ptr_eq(&a, &b));
        assert!(Rc::ptr_eq(&a, &before.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap()));
        let other = crate::gpu::testing::Core::new();
        assert!(before.native(&mut crate::gpu::testing::Preparation::new(&other)).is_err());
        assert_eq!(other.created(), 0);
        drop(texture);
        assert_eq!(before.pixels().unwrap(), [pixel; 4]);
        assert_eq!(after.pixels().unwrap(), [pixel + 1; 4]);
        retained.extend([before, after]);
        native.extend([a, b]);
    }
    assert_ne!(metadata[0].as_raw().object, metadata[1].as_raw().object);
    assert_eq!(retained.len(), 4);
    assert_eq!(native.len(), 4);
}

/// Native failure never publishes a stale Ready slot; native loss rejects reuse of an earlier success.
#[test]
fn resource_owned_slots_retry_failures_and_check_health_on_reuse() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let owner = buffer(&mut device, &[1, 2, 3, 4]);
    let source = device.buffer_snapshot(owner.as_com_ref()).unwrap();
    let core = device.core();
    core.fail_next();
    assert!(source.native(&mut crate::gpu::testing::Preparation::new(&core)).is_err());
    assert_eq!(core.created(), 0);
    let first = source.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    assert!(Rc::ptr_eq(&first, &source.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap()));
    assert_eq!(core.created(), 1);
    core.lose();
    assert!(source.native(&mut crate::gpu::testing::Preparation::new(&core)).is_err());
    assert_eq!(core.created(), 1);
    let mut bytes = [0; 4];
    source.bytes().read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [1, 2, 3, 4]);
}

/// Invalid update tags fail before a data provider can be called.
#[test]
fn shape_wire_tags_and_static_lengths_are_checked_before_publication() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let (input, reads, _) = source(vec![1; 4], ReadMode::Exact);
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
        memory: GpuMemory(255),
    };
    let result = device.create_buffer(desc, neocogi_com_sdk::ComOption::Some(input.as_com_ref())).into_result();
    assert!(matches!(result, Err(neocogi_com_sdk::NC_E_INVALID_TAG)));
    assert_eq!(reads.get(), 0);
    for len in [0, 3, 5] {
        let (input, reads, _) = source(vec![4; len], ReadMode::Exact);
        let source = neocogi_com_sdk::ComOption::Some(input.as_com_ref());
        let texture = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
        assert!(matches!(
            device.create_buffer(GpuBufferDesc { memory: GpuMemory::Device, ..desc }, source),
            ComResult::Err(NC_E_INVALID_ARG)
        ));
        assert!(matches!(device.create_texture(texture, source), ComResult::Err(NC_E_INVALID_ARG)));
        assert_eq!(reads.get(), 0);
    }
}

/// Compatibility metadata is retained, distinct per device and cannot keep driver authority alive.
#[test]
fn driver_identity_is_stable_without_owning_the_driver() {
    let compiler: ComArc<neocogi_platform::render::abi::ShaderCompilerAbi> =
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap());
    let mut first = new_device(compiler.clone());
    let second = new_device(compiler);
    let weak = first.lifetime();
    let first_id = first.driver_identity().into_result().unwrap();
    let second_id = second.driver_identity().into_result().unwrap();
    let surface = first.framebuffer().unwrap();
    let resource = first
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    assert_eq!(first_id.as_raw().object, surface.driver_identity().into_result().unwrap().as_raw().object);
    assert_eq!(first_id.as_raw().object, resource.driver_identity().into_result().unwrap().as_raw().object);
    assert_ne!(first_id.as_raw().object, second_id.as_raw().object);
    assert!(first_id.query::<IRenderHostAbi>().is_err());
    assert!(first_id.query::<IRenderDeviceAbi>().is_err());
    drop((resource, surface, first));
    assert!(weak.upgrade().is_none());
    assert!(first_id.query::<IRenderDriverIdentityAbi>().is_ok());
}

/// A matching nominal interface identity still requires the exact generated contract signature.
#[test]
fn nominal_identity_requires_an_exact_contract_signature() {
    let stale = neocogi_com_sdk::NcInterfaceId {
        iid: IRenderSurfaceAbi::INTERFACE_ID.iid,
        abi_signature: IRenderEncoderAbi::INTERFACE_ID.abi_signature,
    };
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    assert_eq!(surface.supports_interface_id(&stale).unwrap_err(), neocogi_com_sdk::NC_E_ABI_VERSION);
    assert!(surface.query::<IRenderSurfaceAbi>().is_ok());
}

/// Same-slot textures and uniforms are distinct classes; only uniforms carry exact reflected sizes.
#[test]
fn typed_binding_payloads_match_reflection_and_reject_invalid_inputs() {
    use crate::gpu::source::{Bytes as Upload, PipelineDesc};
    let mut device = Fixture::new(crate::gpu::testing::Core::with_target(ShaderTarget::Wgsl)).unwrap();
    let surface = device.framebuffer().unwrap();
    let code = Upload::source(
        br#"(module
  (struct Params (color vec4))
  (uniform params Params fragment 0)
  (texture image fragment 0)
  (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.0 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (* (. params color) (sample image (vec2 0.5))))))"#
            .to_vec(),
    );
    let vertex = device
        .create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fragment = device
        .create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let uniform = GpuShaderBinding {
        stage: GpuShaderStage::Fragment,
        slot: 0,
        kind: GpuBindingKind::Uniform(16),
    };
    let texture = GpuShaderBinding {
        kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        ..uniform
    };

    let description = PipelineDesc {
        bindings: vec![uniform, texture],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = device
        .create_pipeline(surface.as_com_ref(), description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap();
    let snapshot = device.pipeline_snapshot(pipeline.as_com_ref()).unwrap();
    assert_eq!(snapshot.bindings, [uniform, texture]);
    drop((snapshot, pipeline));

    for bindings in [
        vec![],
        vec![uniform],
        vec![texture],
        vec![uniform, uniform],
        vec![texture, texture],
        vec![
            GpuShaderBinding {
                kind: GpuBindingKind::Uniform(0),
                ..uniform
            },
            texture,
        ],
        vec![
            GpuShaderBinding {
                kind: GpuBindingKind::Uniform(32),
                ..uniform
            },
            texture,
        ],
        vec![GpuShaderBinding { stage: GpuShaderStage::Vertex, ..uniform }, texture],
        vec![GpuShaderBinding { slot: 4, ..uniform }, texture],
        vec![
            uniform,
            GpuShaderBinding {
                kind: GpuBindingKind::SampledTexture(GpuSampledType {
                    dimension: GpuTextureDimension::D3,
                    ..GpuSampledType::FLOAT_2D
                }),
                ..texture
            },
        ],
        vec![
            uniform,
            GpuShaderBinding {
                kind: GpuBindingKind::SampledTexture(GpuSampledType {
                    sample: GpuSampleType::Sint,
                    ..GpuSampledType::FLOAT_2D
                }),
                ..texture
            },
        ],
        vec![uniform, texture, texture],
    ] {
        let description = PipelineDesc { bindings, ..Default::default() }.source().unwrap();
        assert_eq!(
            device
                .create_pipeline(surface.as_com_ref(), description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result()
                .err(),
            Some(NC_E_INVALID_ARG)
        );
    }
    // A rejected descriptor leaves the operation gate usable for a subsequent complete pipeline.
    drop(
        device
            .create_pipeline(surface.as_com_ref(), description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
            .into_result()
            .unwrap(),
    );
}

/// Generated WGSL can exceed the source ceiling. First measure the actual payload
/// through COM, then make only the receiver's second reservation fail.
#[test]
fn generated_wgsl_uses_the_artifact_budget_through_publication() {
    use crate::render::{
        compiler::CompilerObject,
        shader::{MAX_SHADER_ARTIFACT_BYTES, PreparedShader},
    };
    use neocogi_com_sdk::{ComBytesExt, ComStringExt, NC_OK};
    let target = ShaderTarget::Wgsl;
    let stage = GpuShaderStage::Fragment;
    let compiler: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
    for count in [1000, 3000] {
        let input = format!(
            "(module (fragment fs () (returns vec4 (location 0)) (var n i32 7) {}(return (vec4 (f32 n)))))",
            "(set n (% n 3)) ".repeat(count)
        );
        let compile = |cap: usize| {
            compiler
                .compile_result(
                    ShaderCompileRequest { stage, max_output_bytes: cap as u64 },
                    NcCopyFromBufferOffset::new(0, input.as_bytes()),
                    NcCopyFromBufferOffset::new(0, b"fs"),
                )
                .into_result()
                .unwrap()
        };
        let report = compile(MAX_SHADER_ARTIFACT_BYTES);
        assert_eq!(report.status().into_result().unwrap(), NC_OK.code());
        let len = report.code().into_result().unwrap().len().unwrap();
        assert_eq!(len > 1024 * 1024, count == 3000);
        let rows = u64::from(report.header().into_result().unwrap().program_bytes);
        assert!(rows != 0);
        let payload = (len + report.entry_point().into_result().unwrap().byte_len().unwrap()) as usize;
        assert!(input.len() < payload);
        assert!(matches!(PreparedShader::new(report, stage, target, b"fs", payload - 1), Err(NC_E_OUT_OF_RANGE)));
        assert_eq!(compile(payload - 1).status().into_result().unwrap(), NC_E_OUT_OF_RANGE.code());
        let prepared = PreparedShader::new(compile(payload), stage, target, b"fs", payload).unwrap();
        assert_eq!(prepared.copy().unwrap().byte_len(), payload);
        drop(prepared);

        let code = crate::render::source::Bytes::source(input.into_bytes());
        let mut device = Fixture::with_compiler(crate::gpu::testing::Core::new(), compiler.clone());
        let owner = device.create_shader(stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs")).unwrap();
        drop(owner);
        drop(shader(&mut device, stage, b"fs"));
    }
}

/// Whitespace leaves the program valid. Only the input size should cause rejection,
/// and the GPU must reject an oversized source before calling its bulk reader.
#[test]
fn source_limit_is_independent_of_artifact_headroom() {
    use crate::render::compiler::CompilerObject;
    use neocogi_com_sdk::NC_OK;
    let compiler: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(ShaderTarget::Wgsl).unwrap());
    let mut device = Fixture::with_compiler(crate::gpu::testing::Core::new(), compiler.clone());
    let stage = GpuShaderStage::Fragment;

    for excess in [0, 1] {
        let mut input = b"(module (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))".to_vec();
        input.resize(1024 * 1024 + excess, b' ');
        let report = compiler
            .compile_result(
                ShaderCompileRequest {
                    stage,
                    max_output_bytes: crate::render::shader::MAX_SHADER_ARTIFACT_BYTES as u64,
                },
                NcCopyFromBufferOffset::new(0, &input),
                NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .into_result()
            .unwrap();
        let expected = if excess == 0 { NC_OK } else { NC_E_INVALID_ARG };
        assert_eq!(report.status().into_result().unwrap(), expected.code());
        let (code, reads, _) = source(input, ReadMode::Exact);
        let result = device.create_shader(stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"));
        if excess == 0 {
            drop(result.unwrap());
            assert!(reads.get() > 0);
        } else {
            assert_eq!(result.unwrap_err().status, NC_E_OUT_OF_RANGE);
            assert_eq!(reads.get(), 0);
        }
    }
}

/// A resource dropped from a shader header callback must immediately free
/// its only owner slot, without any unrelated maintenance call.
#[test]
fn shader_admission_reclaims_an_owner_dropped_during_header() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();

    let old = buffer(&mut device, &[1, 2, 3, 4]);
    let (code, reads, _) = source(GRAPHICS.as_bytes().to_vec(), ReadMode::DropOnHeader(Cell::new(Some(old.query().ok().unwrap()))));
    let shader = device
        .create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    assert_eq!(reads.get(), 1);
    drop(shader);
}

/// Use the same generated source for the EGL regression.
#[cfg(all(feature = "glow", target_os = "linux"))]
pub(crate) fn release_on_header<I: ComInterface>(old: ComBox<I>) -> ComArc<IGpuDataSourceAbi> {
    source(vec![5, 6, 7, 8], ReadMode::DropOnHeader(Cell::new(Some(old.query().ok().unwrap())))).0
}

/// The scratch allocation needs the last four bytes released by byte_count.
#[test]
fn texture_upload_reclaims_an_owner_dropped_during_header() {
    let mut gpu = Fixture::new(crate::gpu::testing::Core::new()).unwrap();

    let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
    let mut image = gpu.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    let old = buffer(&mut gpu, &[1, 2, 3, 4]);
    let (input, reads, _) = source(vec![5, 6, 7, 8], ReadMode::DropOnHeader(Cell::new(Some(old.query().ok().unwrap()))));

    let region = GpuTextureRegion {
        mip: 0,
        x: 0,
        y: 0,
        z: 0,
        width: 1,
        height: 1,
        depth: 1,
    };
    gpu.upload_texture(image.as_com_mut(), region, GpuImageLayout::tightly_packed(4, 1).unwrap(), input.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(reads.get(), 1);

    let snapshot = gpu.texture_snapshot(image.as_com_ref()).unwrap();
    assert_eq!(snapshot.pixels().unwrap(), &[5, 6, 7, 8]);
}

/// Dropping the last surface reference does not interrupt a data provider.
#[test]
fn static_creation_survives_surface_release_during_header_and_bulk_reads() {
    for header in [false, true] {
        let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
        let owner = device.framebuffer().unwrap();
        let weak = Rc::downgrade(&device.resources().get(owner.as_com_ref()).unwrap().read().target);

        let mode = if header {
            ReadMode::ReleaseOnHeader(Cell::new(Some(owner)))
        } else {
            ReadMode::Release(Cell::new(Some(owner)))
        };
        let len = SOURCE_CHUNK * 2;
        let (data, reads, _) = source(vec![1; len], mode);
        let buffer = device
            .create_buffer(
                GpuBufferDesc {
                    byte_len: len as u64,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Device,
                },
                neocogi_com_sdk::ComOption::Some(data.as_com_ref()),
            )
            .into_result()
            .unwrap();
        device.maintain().unwrap();
        assert!(weak.upgrade().is_none());
        assert_eq!(reads.get(), 2);

        drop(buffer);
        device.maintain().unwrap();
    }
}

/// A descriptor callback can release an unrelated surface. A short copy must still fail.
#[test]
fn pipeline_preserves_descriptor_failure_after_surface_release() {
    #[com_object(persist = false, interfaces(IGpuPipelineSource))]
    struct Layout {
        count: Cell<u32>,
        owner: Cell<Option<ComArc<IRenderSurfaceAbi>>>,
    }
    impl IGpuPipelineSource for Layout {
        fn info(&self) -> ComResult<GpuPipelineInfo, NcStatus> {
            ComResult::Ok(GpuPipelineInfo {
                vertex_buffer_count: self.count.replace(8),
                ..Default::default()
            })
        }
        fn vertex_buffers(&self, _: NcOutputWriter<'_, GpuVertexBufferLayout>) -> ComResult<(), NcStatus> {
            drop(self.owner.take());
            ComResult::Ok(())
        }
        fn attributes(&self, _: NcOutputWriter<'_, GpuVertexAttribute>) -> ComResult<(), NcStatus> {
            ComResult::Err(NC_E_INVALID_ARG)
        }
        fn feedback_varyings(&self, _: NcOutputWriter<'_, GpuFeedbackVarying>) -> ComResult<(), NcStatus> {
            ComResult::Err(NC_E_INVALID_ARG)
        }
        fn bindings(&self, _: NcOutputWriter<'_, GpuShaderBinding>) -> ComResult<(), NcStatus> {
            ComResult::Err(NC_E_INVALID_ARG)
        }
    }
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let r = device.framebuffer().unwrap();
    let owner = r.clone();

    let vs = shader(&mut device, GpuShaderStage::Vertex, b"vs");
    let fs = shader(&mut device, GpuShaderStage::Fragment, b"fs");

    let layout: ComArc<IGpuPipelineSourceAbi> = ComArc::new(Layout {
        count: Cell::new(9),
        owner: Cell::new(Some(owner)),
    });
    // The portable limit rejects the declared count before invoking
    // the callback that releases the second reference.
    assert_eq!(
        device
            .create_pipeline(r.as_com_ref(), layout.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .err(),
        Some(NC_E_OUT_OF_RANGE)
    );

    // Eight buffers reach the callback and expose its short write.
    let err = device
        .create_pipeline(r.as_com_ref(), layout.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap_err();
    assert_eq!(err, NC_E_INVALID_ARG);
}

/// Exercise final release before and during temporary handle destruction.
#[test]
fn temporary_and_out_of_order_releases_reclaim_exactly_the_dead_entries() {
    let mut device = Fixture::with_compiler(
        crate::gpu::testing::Core::new(),
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap()),
    );

    let oldest = buffer(&mut device, &[1; 4]);
    let middle = buffer(&mut device, &[2; 4]);
    for _ in 0..16 {
        drop(buffer(&mut device, &[3; 4]));
    }
    let newest = buffer(&mut device, &[4; 4]);
    drop(oldest);
    let next = buffer(&mut device, &[5; 4]);
    assert_eq!(device.buffer_snapshot(newest.as_com_ref()).unwrap().bytes().as_slice(), &[4; 4]);
    drop((middle, next));

    assert_eq!(device.resources().occupied::<IGpuBufferAbi>(), 1);
    drop(newest);
}

/// A byte limit rejects before bulk reads. A late registration error must
/// return both reservations so the identical request can immediately retry.
#[test]
fn immutable_buffer_registration_can_retry_after_allocation_failure() {
    let mut device = Fixture::with_compiler(
        crate::gpu::testing::Core::new(),
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap()),
    );

    let (bytes, reads, _) = source(vec![8; 8], ReadMode::Exact);
    let desc = GpuBufferDesc {
        byte_len: 8,
        usage: GpuBufferUsage::VERTEX,
        memory: GpuMemory::Device,
    };
    device.fail_next_buffer_registration();
    assert_eq!(
        device
            .create_buffer(desc, neocogi_com_sdk::ComOption::Some(bytes.as_com_ref()))
            .into_result()
            .err(),
        Some(NC_E_OUT_OF_MEMORY)
    );
    assert_eq!(reads.get(), 1);

    let owner = device
        .create_buffer(desc, neocogi_com_sdk::ComOption::Some(bytes.as_com_ref()))
        .into_result()
        .unwrap();

    assert_eq!(reads.get(), 2);
    drop(owner);
}

/// Matching scalar families and contiguous locations do not make a matrix
/// interchangeable with an array of its column vectors or separate fields.
#[test]
fn pipeline_requires_the_same_aggregate_at_both_stages() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let code = crate::gpu::source::Bytes::source(
        br#"(module
      (struct V (p vec4 (builtin position)) (basis mat2x3 (location 6)))
      (vertex vs () (returns V)
        (return (V (vec4 1.0) (mat2x3 (vec3 1.0) (vec3 0.5)))))
      (fragment matrix ((m mat2x3 (location 6))) (returns vec4 (location 0))
        (return (vec4 (index m 0) 1.0)))
      (fragment sequence ((m (array vec3 2) (location 6))) (returns vec4 (location 0))
        (return (vec4 (index m 0) 1.0)))
      (fragment separate ((a vec3 (location 6)) (b vec3 (location 7))) (returns vec4 (location 0))
        (return (vec4 (+ a b) 1.0))))"#
            .to_vec(),
    );
    let vs = device
        .create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let desc = crate::gpu::source::PipelineDesc::default().source().unwrap();
    for entry in ["matrix", "sequence", "separate"] {
        let fs = device
            .create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, entry.as_bytes()))
            .unwrap();
        let pipeline = device
            .create_pipeline(surface.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result();
        if entry == "matrix" {
            assert!(pipeline.is_ok());
        } else {
            assert_eq!(pipeline.err(), Some(NC_E_INVALID_ARG));
        }
    }
}

/// Exercise the CPU storage path independently of native sampling support.
/// A pitched two-slice patch changes only active bytes of mip one. A
/// retained snapshot keeps all original bytes even for streamed storage.
#[test]
fn texture_patch_copies_active_rows_across_slices_and_preserves_captures() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    for (index, update) in [GpuTextureUpdate::Dynamic, GpuTextureUpdate::Streamed].into_iter().enumerate() {
        let desc = GpuTextureDesc {
            width: 12,
            height: 8,
            depth_or_layers: 4,
            mip_count: 3,
            format: GpuTextureFormat::Rg8Unorm,
            dimension: GpuTextureDimension::D3,
            usage: GpuTextureUsage::SAMPLED,
            update,
        };
        let len = desc.texture_bytes(MAX_IMAGE_BYTES as u64).unwrap() as usize;
        assert_eq!(len, 768 + 96 + 12);
        let (initial, _, _) = source(vec![55; len], ReadMode::Exact);
        let key = ContentKey { storage: 1 + index as u64, revision: 0 };
        let mut texture = TextureObject::<crate::gpu::testing::Backend>::create(&device.core(), key, desc, len, Some(initial.as_com_ref())).unwrap();
        let old = texture.texture().unwrap().clone();
        let region = GpuTextureRegion {
            mip: 1,
            x: 3,
            y: 1,
            z: 0,
            width: 2,
            height: 2,
            depth: 2,
        };
        let layout = GpuImageLayout { offset: 1, row_bytes: 7, slice_bytes: 15 };
        let input = (0..27u8).collect::<Vec<_>>();
        let (data, reads, _) = source(input.clone(), ReadMode::Exact);
        let patch = TextureUpload::read(desc, region, layout, data.as_com_ref(), || Ok(())).unwrap();
        texture.upload(patch).unwrap();
        assert_eq!(reads.get(), 1);
        let mut expected = vec![if update == GpuTextureUpdate::Dynamic { 55 } else { 0 }; len];
        for (dst, src) in [(786, 1), (798, 8), (834, 16), (846, 23)] {
            expected[dst..dst + 4].copy_from_slice(&input[src..src + 4]);
        }
        assert_eq!(texture.texture().unwrap().pixels().unwrap(), expected);
        assert_eq!(old.pixels().unwrap(), vec![55; len]);
    }
}

/// Logical sampler completeness is independent of native image support.
/// Enumerate every format and all filter combinations before a backend
/// can substitute a widened or emulated storage encoding.
#[test]
fn sampled_types_and_filters_follow_logical_storage() {
    use GpuTextureClass as Class;
    use neocogi_com_sdk::ComOption;
    for tag in 0..=GpuTextureFormat::Stencil8.0 {
        let format = GpuTextureFormat(tag);
        let info = format.info().unwrap();
        let desc = GpuTextureDesc::sampled_2d(Size { width: 4, height: 4 }, format, GpuTextureUpdate::Static);
        for compare in [false, true] {
            for min_filter in [GpuFilter::Nearest, GpuFilter::Linear] {
                for mag_filter in [GpuFilter::Nearest, GpuFilter::Linear] {
                    for mipmap_filter in [GpuMipmapFilter::None, GpuMipmapFilter::Nearest, GpuMipmapFilter::Linear] {
                        let sampler = GpuSamplerDesc {
                            min_filter,
                            mag_filter,
                            mipmap_filter,
                            compare: if compare { ComOption::Some(GpuCompare::Less) } else { ComOption::None },
                            ..Default::default()
                        };
                        let nearest = min_filter == GpuFilter::Nearest && mag_filter == GpuFilter::Nearest && mipmap_filter != GpuMipmapFilter::Linear;
                        let expected = match info.class {
                            Class::Float if !compare && (nearest || info.filterable) => Some(GpuSampleType::Float),
                            Class::Sint if !compare && nearest => Some(GpuSampleType::Sint),
                            Class::Uint if !compare && nearest => Some(GpuSampleType::Uint),
                            Class::Depth | Class::DepthStencil if compare => Some(GpuSampleType::Shadow),
                            Class::Depth | Class::DepthStencil if nearest => Some(GpuSampleType::Depth),
                            _ => None,
                        };
                        let actual = sampled_type(desc, desc.view(), sampler);
                        assert_eq!(
                            actual,
                            expected
                                .map(|sample| GpuSampledType { dimension: desc.dimension, sample })
                                .ok_or(NC_E_INVALID_ARG),
                            "{format:?} {sampler:?}"
                        );
                        let view = GpuTextureView {
                            swizzle: [GpuSwizzle::One; 4],
                            ..desc.view()
                        };
                        let swizzled = sampled_type(desc, view, sampler);
                        if matches!(info.class, Class::Depth | Class::DepthStencil) {
                            assert_eq!(swizzled, Err(NC_E_INVALID_ARG));
                        } else {
                            assert_eq!(swizzled, actual);
                        }
                    }
                }
            }
        }
    }
}

/// Preserve raw bytes and the first texel of the next mip during RGB expansion.
#[test]
fn rgb_expansion_uses_exact_slots_and_preserves_canonical_mips() {
    let data = [13, 27, 49, 201, 55, 88, 255, 0, 128];
    for update in [GpuTextureUpdate::Static, GpuTextureUpdate::Dynamic, GpuTextureUpdate::Streamed] {
        let desc = GpuTextureDesc {
            mip_count: 2,
            ..GpuTextureDesc::sampled_2d(Size { width: 2, height: 1 }, GpuTextureFormat::Rgb8Srgb, update)
        };
        {
            let mut device = Fixture::with_compiler(
                crate::gpu::testing::Core::new(),
                ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap()),
            );

            let (input, reads, _) = source(data.to_vec(), ReadMode::Exact);
            let key = ContentKey { storage: 1, revision: 0 };
            let object = TextureObject::<crate::gpu::testing::Backend>::create(&device.core(), key, desc, data.len(), Some(input.as_com_ref()));
            let texture = object.unwrap();
            assert_eq!(reads.get(), 1);

            let old = texture.texture().unwrap().clone();
            drop(texture);

            let (physical, pixels) = old.upload_pixels().unwrap();
            assert_eq!(physical.format, GpuTextureFormat::Rgba8Srgb);
            assert_eq!(pixels.as_ref(), [13, 27, 49, 255, 201, 55, 88, 255, 255, 0, 128, 255]);
            assert_eq!(old.pixels().unwrap(), data);
            drop(pixels);
            drop(old);
        }
    }
    // Canonical RGB8 fits, but widening the last texel to RGBA can exceed GLsizei.
    for (width, ok) in [(32767, true), (32768, false)] {
        let desc = GpuTextureDesc::sampled_2d(Size { width, height: 16384 }, GpuTextureFormat::Rgb8Unorm, GpuTextureUpdate::Static);
        assert!(desc.texture_bytes(MAX_IMAGE_BYTES as u64).is_ok());
        assert_eq!(texture_bytes(desc, true).is_ok(), ok);
        if !ok {
            let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
            let surface = device.framebuffer().unwrap();
            let weak = surface.downgrade();
            let (input, reads, _) = source(Vec::new(), ReadMode::ReleaseOnHeader(Cell::new(Some(surface))));
            let result = device.create_texture(desc, Some(input.as_com_ref()).into());
            assert_eq!(result.into_result().err(), Some(NC_E_OUT_OF_RANGE));
            assert_eq!(reads.get(), 0);
            assert!(weak.upgrade().unwrap().is_some());
        }
    }
}

/// A 12x12 image has 9, 4, 1 and 1 blocks in successive mips.
/// In the 6x6 mip, a 2x6 patch at x=4 consumes two full blocks.
/// Reject partial interior blocks before reading the source and keep
/// both row padding and the previously captured image out of the write.
#[test]
fn compressed_edge_patches_use_block_rows_and_keep_prior_captures() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();

    for format in (0..=GpuTextureFormat::Stencil8.0)
        .map(GpuTextureFormat)
        .filter(|f| f.info().unwrap().compressed())
    {
        for update in [GpuTextureUpdate::Dynamic, GpuTextureUpdate::Streamed] {
            let desc = GpuTextureDesc {
                mip_count: 4,
                ..GpuTextureDesc::sampled_2d(Size { width: 12, height: 12 }, format, update)
            };
            let n = usize::from(format.info().unwrap().bytes);
            let old = vec![91; 15 * n];
            let (init, _, _) = source(old.clone(), ReadMode::Exact);
            let mut image = device.create_texture(desc, Some(init.as_com_ref()).into()).into_result().unwrap();
            let previous = device.texture_snapshot(image.as_com_ref()).unwrap();
            let region = GpuTextureRegion {
                mip: 1,
                x: 4,
                y: 0,
                z: 0,
                width: 2,
                height: 6,
                depth: 1,
            };
            let layout = GpuImageLayout {
                offset: 1,
                row_bytes: n as u64 + 3,
                slice_bytes: 2 * n as u64 + 6,
            };
            let mut data = vec![219; 2 * n + 4];
            data[1..1 + n].fill(121);
            data[4 + n..].fill(175);
            let (patch, reads, _) = source(data, ReadMode::Exact);
            for invalid in [
                GpuTextureRegion { x: 0, ..region },
                GpuTextureRegion { x: 2, ..region },
                GpuTextureRegion { height: 5, ..region },
            ] {
                assert_eq!(
                    device.upload_texture(image.as_com_mut(), invalid, layout, patch.as_com_ref()).into_result(),
                    Err(NC_E_OUT_OF_RANGE)
                );
            }
            assert_eq!(reads.get(), 0);
            device
                .upload_texture(image.as_com_mut(), region, layout, patch.as_com_ref())
                .into_result()
                .unwrap();
            assert_eq!(reads.get(), 1);
            let current = device.texture_snapshot(image.as_com_ref()).unwrap();
            let mut expected = if update == GpuTextureUpdate::Dynamic { old.clone() } else { vec![0; 15 * n] };
            expected[10 * n..11 * n].fill(121);
            expected[12 * n..13 * n].fill(175);
            assert_eq!(current.pixels().unwrap(), expected);
            assert_eq!(previous.pixels().unwrap(), old);
            assert_eq!(current.key.revision, 1);
        }
    }
}

/// Reject invalid depth payloads before selecting storage. Deliberately
/// put invalid bytes in both the prefix and the padding of a valid patch.
#[cfg(target_endian = "little")]
#[test]
fn depth_uploads_validate_only_active_texels_and_leave_failed_writes_unpublished() {
    use GpuTextureFormat as F;
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();

    for (format, invalid) in [
        (F::Depth24Unorm, vec![1, 2, 3, 4]),
        (F::Depth32Float, f32::NAN.to_le_bytes().to_vec()),
        (F::Depth32Float, f32::INFINITY.to_le_bytes().to_vec()),
        (F::Depth32Float, (-0.25_f32).to_le_bytes().to_vec()),
        (F::Depth32Float, 1.1_f32.to_le_bytes().to_vec()),
        (F::Depth32FloatStencil8, vec![0, 0, 0, 0, 1, 2, 0, 0]),
        (F::Depth32FloatStencil8, vec![0, 0, 0x80, 0x7f, 0, 0, 0, 0]),
    ] {
        let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 2 }, format, GpuTextureUpdate::Dynamic);
        let n = invalid.len();
        let mut bytes = vec![0; n];
        bytes.extend_from_slice(&invalid);
        let (init, _, _) = source(bytes, ReadMode::Exact);
        assert_eq!(
            device.create_texture(desc, Some(init.as_com_ref()).into()).into_result().err(),
            Some(NC_E_INVALID_ARG)
        );
        let mut image = device.create_texture(desc, None.into()).into_result().unwrap();
        let previous = device.texture_snapshot(image.as_com_ref()).unwrap();
        let mut bytes = vec![0xff; 4 + n * 2 + 4];
        bytes[4..4 + n].fill(0);
        bytes[4] = 1;
        bytes[8 + n..].copy_from_slice(&invalid);
        let pitch = n as u64 + 4;
        let layout = GpuImageLayout {
            offset: 4,
            row_bytes: pitch,
            slice_bytes: pitch * 2,
        };
        let region = GpuTextureRegion {
            mip: 0,
            x: 0,
            y: 0,
            z: 0,
            width: 1,
            height: 2,
            depth: 1,
        };
        let (bad, _, _) = source(bytes.clone(), ReadMode::Exact);
        assert_eq!(
            device.upload_texture(image.as_com_mut(), region, layout, bad.as_com_ref()).into_result(),
            Err(NC_E_INVALID_ARG)
        );
        let current = device.texture_snapshot(image.as_com_ref()).unwrap();
        assert_eq!(current.key, previous.key);
        assert_eq!(current.pixels().unwrap(), vec![0; n * 2]);
        bytes[8 + n..].fill(0);
        let (good, _, _) = source(bytes, ReadMode::Exact);
        device
            .upload_texture(image.as_com_mut(), region, layout, good.as_com_ref())
            .into_result()
            .unwrap();
        let current = device.texture_snapshot(image.as_com_ref()).unwrap();
        let mut expected = vec![0; n * 2];
        expected[0] = 1;
        assert_eq!(current.pixels().unwrap(), expected);
        assert_eq!(current.key.revision, 1);
        assert_eq!(previous.pixels().unwrap(), vec![0; n * 2]);
    }
}

/// A held reader forces each update onto the other allocation. Reuse it across revisions.
#[test]
fn dynamic_texture_alternates_two_allocations_while_the_previous_version_is_live() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let size = Size { width: 1, height: 1 };
    let rect = Rect { x: 0, y: 0, width: 1, height: 1 };
    let mut texture = device
        .create_texture(
            GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut reader = device.texture_snapshot(texture.as_com_ref()).unwrap();
    let mut addresses = [reader.pixels().unwrap().as_ptr(); 2];

    for revision in 1u32..=1_000 {
        crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), rect, &revision.to_le_bytes()).unwrap();
        let current = device.texture_snapshot(texture.as_com_ref()).unwrap();
        assert_eq!(reader.pixels().unwrap(), &(revision - 1).to_le_bytes());
        assert_eq!(current.pixels().unwrap(), &revision.to_le_bytes());
        if revision == 1 {
            addresses[1] = current.pixels().unwrap().as_ptr();
            assert_ne!(addresses[0], addresses[1]);
            assert_eq!(
                crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), rect, &[0; 4]),
                Err(RENDER_E_BUSY)
            );
        }
        assert_eq!(current.pixels().unwrap().as_ptr(), addresses[revision as usize % 2]);

        reader = current;
    }
    drop((reader, texture));
    device.maintain().unwrap();
}
