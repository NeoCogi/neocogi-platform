//! Real generated COM calls exercise quota, provenance, reentry and owner/version lifetime.
use super::*;
use crate::gpu::testing::device as new_device;
type GpuDevice = crate::gpu::GpuDevice<crate::gpu::testing::Backend>;
use neocogi_com_sdk::{ComResult, ComInlineValue, NcOutputWriter};

/// Deliberate provider behavior at a foreign-source boundary.
enum ReadMode {
    /// Initialize every requested byte.
    Exact,
    /// Return success with an incomplete initialized prefix.
    Short,
    /// Return a normal provider error.
    Fail,
    /// Change the total header between admission and final validation.
    Changing,
    /// Close the domain during a foreign read.
    Close(RefCell<ComBox<IRenderResourceGroupAbi>>),
    /// Destroy a resource owner while an update is copying outside its local gate.
    DropBuffer(Rc<RefCell<Option<ComBox<IGpuBufferAbi>>>>),
    /// Attempt factory reentry while the outer source transaction is detached.
    Reenter(ComArc<IRenderResourcesAbi>, Rc<Cell<Option<NcStatus>>>),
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
    /// Bulk-call count proves quota rejection precedes copying.
    reads: Rc<Cell<usize>>,
    /// Maximum requested capacity proves reads remain bounded.
    largest: Rc<Cell<usize>>,
}
impl IGpuDataSource for Bytes {
    /// Header access is intentionally independent from output prefix publication.
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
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
                ReadMode::Close(controller) => controller.borrow_mut().close().into_result()?,
                ReadMode::DropBuffer(owner) => {
                    let removed = owner.borrow_mut().take();
                    drop(removed);
                }
                ReadMode::Reenter(factory, result) => {
                    result.set(Some(factory.create_sampler(GpuSamplerDesc::default()).into_result().unwrap_err()));
                }
                ReadMode::Exact | ReadMode::Short | ReadMode::Changing => {}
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

/// Keeps the exclusive host controller alive while handing a shareable factory to test callers.
fn resource_group(device: &GpuDevice, limits: RenderGroupLimits) -> (ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let owner = device
        .create_group(
            limits,
            device.surface_target(neocogi_platform::render::abi::RenderSurfaceKind::Framebuffer).unwrap(),
            neocogi_platform::render::abi::RenderGroupPermissions::default(),
        )
        .unwrap();
    let factory = owner.resources().into_result().unwrap();
    (owner, factory)
}

/// Each permitted import owns its quota reservation; another native-image alias cannot retain that charge.
/// Capturing native pixels retains neither a public image COM owner nor a cycle through the group/device.
#[test]
fn permitted_image_import_shares_native_storage_without_public_com_or_group_cycles() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_client, ordinary) = resource_group(&device, RenderGroupLimits::default());
    let permitted = device
        .create_group(
            Default::default(),
            device.surface_target(neocogi_platform::render::abi::RenderSurfaceKind::Framebuffer).unwrap(),
            neocogi_platform::render::abi::RenderGroupPermissions {
                clear_color: true,
                write_color: true,
                write_resources: true,
                import_images: true,
                ..neocogi_platform::render::abi::RenderGroupPermissions::none()
            },
        )
        .unwrap();
    let factory = permitted.resources().into_result().unwrap();
    let core = device.inner.core.clone();
    let image = crate::gpu::testing::Image::ordinary(core.clone(), Size { width: 1, height: 1 }, 7);
    let other = crate::gpu::testing::Image::ordinary(crate::gpu::testing::Core::new(), Size { width: 1, height: 1 }, 8);
    assert!(matches!(device.import_texture(ordinary.as_com_ref(), image.clone()), Err(RENDER_E_PERMISSION)));
    assert!(matches!(device.import_texture(factory.as_com_ref(), other), Err(RENDER_E_OWNER)));
    let mut imported = device.import_texture(factory.as_com_ref(), image.clone()).unwrap();
    assert!(imported.query_ref::<ITextureAbi>().is_err());
    assert!(imported.query_ref::<IRenderHostAbi>().is_err());
    assert!(matches!(
        device.imported_texture_snapshot(ordinary.as_com_ref(), imported.as_com_ref()),
        Err(RENDER_E_PERMISSION)
    ));
    let snapshot = device.imported_texture_snapshot(factory.as_com_ref(), imported.as_com_ref()).unwrap();
    assert!(snapshot.pixels().is_none());
    let mut copied = NcOutputBuffer::new();
    assert_eq!(imported.read(copied.output(0, 4)), ComResult::Err(RENDER_E_PERMISSION));
    assert!(copied.is_empty(), "native-only images provide no CPU readback");
    assert!(Rc::ptr_eq(snapshot.imported_image().unwrap(), &image));
    assert_eq!(
        imported.upload(neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[0; 4])),
        ComResult::Err(RENDER_E_PERMISSION)
    );
    let native = snapshot.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    assert!(Rc::ptr_eq(&native, &image));
    let receipt = snapshot.receipt();
    drop((imported, snapshot));
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 4);
    drop(receipt);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 0);
    assert_eq!(native.origin(), Some(7), "another image owner does not retain this import's charge");
}

/// Complete buffer descriptor for a supplied byte payload.
fn buffer(factory: &ComArc<IRenderResourcesAbi>, bytes: &[u8]) -> ComBox<IGpuBufferAbi> {
    let (source, _, _) = source(bytes.to_vec(), ReadMode::Exact);
    factory
        .create_static_buffer(GpuBufferDesc::Vertex { byte_len: bytes.len() as u64 }, source.as_com_ref())
        .into_result()
        .unwrap()
}

/// Large byte payloads avoid semantic-vertex codec limits and use bounded output chunks.
#[test]
fn exclusive_buffer_creation_reads_bounded_chunks_and_exposes_no_renderer() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_owner, factory) = resource_group(&device, RenderGroupLimits::default());
    let bytes: Vec<_> = (0..SOURCE_CHUNK * 2 + 17).map(|n| n as u8).collect();
    let (source, reads, largest) = source(bytes.clone(), ReadMode::Exact);
    let owner = factory
        .create_static_buffer(GpuBufferDesc::Vertex { byte_len: bytes.len() as u64 }, source.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(reads.get(), 3);
    assert_eq!(largest.get(), SOURCE_CHUNK);
    assert!(owner.query_ref::<IRendererAbi>().is_err());
    assert!(owner.query_ref::<IRenderResourcesAbi>().is_err());
    assert!(factory.query::<IRenderResourceGroupAbi>().is_err());
    assert_eq!(
        device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap().bytes.as_slice(),
        bytes
    );
}

/// No public owner promotion occurs; captured A/B versions determine actual byte retirement.
#[test]
fn weak_expiry_does_not_invalidate_snapshots_or_refund_retained_versions() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let mut owner = factory.create_streamed_buffer(GpuBufferDesc::Vertex { byte_len: 4 }).into_result().unwrap();
    crate::gpu::testing::write_buffer(owner.as_com_mut(), 0, &[1, 2, 3, 4]).unwrap();
    let weak = observe(&device.inner.buffers, owner.as_com_ref()).unwrap();
    let before = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    crate::gpu::testing::write_buffer(owner.as_com_mut(), 0, &[9; 4]).unwrap();
    let after = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    assert!(!Rc::ptr_eq(&before, &after));
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 12);
    drop(owner);
    assert_eq!(weak.read(|_| Ok(())), Err(NC_E_DROPPED));
    assert_eq!(before.bytes().as_slice(), &[1, 2, 3, 4]);
    assert_eq!(after.bytes().as_slice(), &[9; 4]);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 8);
    drop(before);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 4);
    drop(after);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 0);
}

/// Simulate reuse deterministically without relying on an allocator to recycle an address.
/// A binding resolves its original state, even when the next lookup finds a different one.
#[test]
fn reused_registry_slot_cannot_revive_an_expired_binding() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let owner = buffer(&factory, &[1; 4]);
    let key = owner.as_raw().object as usize;
    let first = Rc::new(RefCell::new(1));
    let registry = RefCell::new(Registry::from([(key, Rc::downgrade(&first))]));
    let binding = observe(&registry, owner.as_com_ref()).unwrap();
    assert_eq!(binding.read(|value| Ok(*value)), Ok(1));
    let writer = first.borrow_mut();
    assert_eq!(binding.read(|_| Ok(())), Err(RENDER_E_BUSY));
    drop(writer);
    drop(first);
    assert!(matches!(observe(&registry, owner.as_com_ref()), Err(RENDER_E_OWNER)));

    let second = Rc::new(RefCell::new(2));
    registry.borrow_mut().insert(key, Rc::downgrade(&second));
    let replacement = observe(&registry, owner.as_com_ref()).unwrap();
    assert_eq!(replacement.read(|value| Ok(*value)), Ok(2));
    assert_eq!(binding.read(|_| Ok(())), Err(NC_E_DROPPED));
}

/// Owner/resource limits reject before foreign bulk reads, and controller clones cannot reset them.
#[test]
fn quota_admission_precedes_bulk_copy_and_retained_versions_keep_their_charge() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(
        &device,
        RenderGroupLimits {
            resources: 1,
            live_bytes: 8,
            ..Default::default()
        },
    );
    let mut owner = factory.create_dynamic_buffer(GpuBufferDesc::Vertex { byte_len: 4 }).into_result().unwrap();
    crate::gpu::testing::write_buffer(owner.as_com_mut(), 0, &[1; 4]).unwrap();
    let (input, reads, _) = source(vec![5; 4], ReadMode::Exact);
    assert!(matches!(
        factory.create_static_buffer(GpuBufferDesc::Index { byte_len: 4 }, input.as_com_ref()),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    ));
    assert_eq!(reads.get(), 0);
    let captured = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    assert_eq!(
        owner.upload(neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[5; 4])),
        ComResult::Err(RENDER_E_BUSY)
    );
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 4);
    drop(captured);
    owner.upload(neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[5; 4])).into_result().unwrap();
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 4);
}

/// Short prefixes/errors/changing headers roll back the entire unpublished candidate.
#[test]
fn failed_sources_preserve_current_buffer_and_release_candidate_charges() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let owner = buffer(&factory, &[1, 2, 3, 4]);
    let before = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    for mode in [ReadMode::Short, ReadMode::Fail, ReadMode::Changing] {
        let (input, _, _) = source(vec![9; 4], mode);
        assert!(
            factory
                .create_static_buffer(GpuBufferDesc::Vertex { byte_len: 4 }, input.as_com_ref())
                .into_result()
                .is_err()
        );
        let after = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
        assert!(Rc::ptr_eq(&before, &after));
        assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 4);
    }
}

/// Identical interface shapes cannot substitute another renderer's or domain's registered object.
#[test]
fn different_domains_devices_and_forged_buffers_reject() {
    #[com_object(persist = false, interfaces(IGpuBuffer), ownership = exclusive)]
    /// Valid foreign COM implementation with no renderer provenance.
    struct Forged;
    impl neocogi_platform::render::abi::IRenderDriverBound for Forged {
        fn driver_identity(&self) -> ComResult<neocogi_com_sdk::ComArc<neocogi_platform::render::abi::IRenderDriverIdentityAbi>, neocogi_com_sdk::NcStatus> {
            ComResult::Err(neocogi_com_sdk::NC_E_NOINTERFACE)
        }
    }
    impl IGpuBuffer for Forged {
        fn info(&self) -> ComResult<GpuBufferInfo, NcStatus> {
            panic!("forged resource called")
        }
        fn upload(&mut self, _: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
            panic!("forged resource called")
        }
        fn read(&self, _: neocogi_com_sdk::NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
            panic!("forged resource called")
        }
    }
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let other = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_a, factory) = resource_group(&device, RenderGroupLimits::default());
    let (_b, foreign_factory) = resource_group(&other, RenderGroupLimits::default());
    let (_c, domain_factory) = resource_group(&device, RenderGroupLimits::default());
    let owner = buffer(&factory, &[0; 4]);
    let forged: ComBox<IGpuBufferAbi> = ComBox::new(Forged);
    assert!(matches!(
        other.buffer_snapshot(foreign_factory.as_com_ref(), owner.as_com_ref()),
        Err(RENDER_E_OWNER)
    ));
    assert!(matches!(
        device.buffer_snapshot(domain_factory.as_com_ref(), owner.as_com_ref()),
        Err(RENDER_E_OWNER)
    ));
    assert!(matches!(device.buffer_snapshot(factory.as_com_ref(), forged.as_com_ref()), Err(RENDER_E_OWNER)));
}

/// Closing can happen inside a source callback; publication rechecks it with no borrowed account.
#[test]
fn close_during_source_read_rejects_publication_and_drop_closes_shared_factories() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let account = device.domain(factory.as_com_ref()).unwrap().account.clone();
    let (input, _, _) = source(vec![1; 4], ReadMode::Close(RefCell::new(controller)));
    assert!(matches!(
        factory.create_static_buffer(GpuBufferDesc::Vertex { byte_len: 4 }, input.as_com_ref()),
        ComResult::Err(NC_E_DROPPED)
    ));
    assert_eq!(account.live_bytes(), 0);
    let clone = factory.clone();
    drop(input);
    assert!(matches!(clone.create_sampler(GpuSamplerDesc::default()), ComResult::Err(NC_E_DROPPED)));
    // Operation ownership was restored even though the original domain closed.
    let (_next, next_factory) = resource_group(&device, RenderGroupLimits::default());
    next_factory.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
}

/// The resource reader/writer gate is never retained through a foreign read that removes its owner.
#[test]
fn owner_removal_during_static_creation_does_not_pin_another_public_value() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let owner = buffer(&factory, &[1; 4]);
    let weak = observe(&device.inner.buffers, owner.as_com_ref()).unwrap();
    let captured = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    let owner = Rc::new(RefCell::new(Some(owner)));
    let (input, _, _) = source(vec![2; 4], ReadMode::DropBuffer(owner.clone()));
    let created = factory
        .create_static_buffer(GpuBufferDesc::Vertex { byte_len: 4 }, input.as_com_ref())
        .into_result()
        .unwrap();
    assert!(owner.borrow().is_none());
    assert_eq!(weak.read(|_| Ok(())), Err(NC_E_DROPPED));
    assert_eq!(captured.bytes.as_slice(), [1; 4]);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 8);
    drop(created);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 4);
}

/// CPU input methods cannot borrow native/device preparation state recursively.
#[test]
fn factory_reentry_returns_busy_and_the_outer_copy_remains_valid() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let status = Rc::new(Cell::new(None));
    let (input, _, _) = source(vec![7; 4], ReadMode::Reenter(factory.clone(), status.clone()));
    let owner = factory
        .create_static_buffer(GpuBufferDesc::Vertex { byte_len: 4 }, input.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(status.get(), Some(RENDER_E_BUSY));
    assert_eq!(
        device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap().bytes.as_slice(),
        [7; 4]
    );
}

/// Rectangle composition crosses pixel rows without changing other dynamic texels.
#[test]
fn texture_upload_preserves_pixels_outside_the_admitted_dynamic_patch() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let mut owner = factory
        .create_dynamic_buffer(GpuBufferDesc::Texture {
            size: Size { width: 256, height: 256 },
            format: GpuTextureFormat::Rgba8Unorm,
            mip_count: 1,
        })
        .into_result()
        .unwrap();
    assert!(owner.query_ref::<ITextureAbi>().is_err());
    crate::gpu::testing::write_pixels(owner.as_com_mut(), Rect { x: 0, y: 0, width: 256, height: 256 }, &vec![7; 256 * 256 * 4]).unwrap();
    let patch: Vec<_> = (0..201 * 201 * 4).map(|n| n as u8).collect();
    crate::gpu::testing::write_pixels(owner.as_com_mut(), Rect { x: 5, y: 7, width: 201, height: 201 }, &patch).unwrap();
    let snapshot = device.texture_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    let mut expected = vec![7; 256 * 256 * 4];
    for row in 0..201 {
        expected[((row + 7) * 256 + 5) * 4..((row + 7) * 256 + 206) * 4].copy_from_slice(&patch[row * 201 * 4..(row + 1) * 201 * 4]);
    }
    assert_eq!(snapshot.pixels().unwrap().as_slice(), expected);
}

/// All pointer-free descriptors still reject unknown open-enum and inconsistent size values.
#[test]
fn malformed_shapes_and_overflowing_uploads_reject_before_state_changes() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let (input, reads, _) = source(vec![0; 4], ReadMode::Exact);
    for desc in [
        GpuBufferDesc::Vertex { byte_len: 0 },
        GpuBufferDesc::Vertex { byte_len: u64::MAX },
        GpuBufferDesc::Texture {
            size: Size { width: 0, height: 1 },
            format: GpuTextureFormat::Rgba8Unorm,
            mip_count: 1,
        },
        GpuBufferDesc::Texture {
            size: Size { width: 1, height: 1 },
            format: GpuTextureFormat(255),
            mip_count: 1,
        },
    ] {
        assert!(factory.create_static_buffer(desc, input.as_com_ref()).into_result().is_err());
    }
    assert_eq!(reads.get(), 0);
    let mut owner = factory.create_dynamic_buffer(GpuBufferDesc::Vertex { byte_len: 4 }).into_result().unwrap();
    for (offset, bytes) in [(1, &[1; 4][..]), (u64::MAX, &[2; 2][..]), (5, &[][..])] {
        assert_eq!(owner.upload(NcCopyFromBufferOffset::new(offset, bytes)), ComResult::Err(NC_E_OUT_OF_RANGE));
    }
    owner.upload(NcCopyFromBufferOffset::new(4, &[])).into_result().unwrap();
}

/// Captured native owners retain hardware and receipts without retaining logical admission authority.
#[test]
fn native_backing_keeps_only_narrow_core_and_accounting_alive() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let weak_device = Rc::downgrade(&device.inner);
    let core = device.inner.core.clone();
    let weak_core = Rc::downgrade(&core);
    let metadata = device.driver_identity();
    let (controller, factory) = resource_group(&device, Default::default());
    let account = device.domain(factory.as_com_ref()).unwrap().account.clone();
    let owner = buffer(&factory, &[1, 2, 3, 4]);
    let captured = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    let native = captured.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    drop((captured, owner, factory, controller, device, core));
    assert!(weak_device.upgrade().is_none());
    assert!(weak_core.upgrade().is_some());
    assert_eq!(account.live_bytes(), 4);
    drop(native);
    assert!(weak_core.upgrade().is_none());
    assert_eq!(account.live_bytes(), 0);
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
}

/// Shader source used by a generic float3 position pipeline, with no scene object.
const GRAPHICS: &str = r#"(module
  (vertex vs ((position vec3 (location 0))) (returns vec4 (builtin position)) (return (vec4 position 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.2 0.4 0.8 1.0))))"#;

/// Creates an actual typed shader owner through the public factory ABI.
fn shader(factory: &ComArc<IRenderResourcesAbi>, stage: GpuShaderStage, entry: &[u8]) -> ComBox<IGpuShaderAbi> {
    let (code, _, _) = source(GRAPHICS.as_bytes().to_vec(), ReadMode::Exact);
    factory.create_shader(stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, entry)).unwrap()
}

/// The native pipeline owns immutable artifacts, not shared promotions of its shader inputs.
#[test]
fn pipeline_retains_shader_artifacts_after_exclusive_shader_owners_expire() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let vertex = shader(&factory, GpuShaderStage::Vertex, b"vs");
    let fragment = shader(&factory, GpuShaderStage::Fragment, b"fs");
    let weak_vertex = observe(&device.inner.shaders, vertex.as_com_ref()).unwrap();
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
        attributes: vec![GpuVertexAttribute {
            location: 0,
            slot: 0,
            format: GpuVertexFormat::Float32x3,
            offset: 0,
        }],
        bindings: Vec::new(),
    });
    let pipeline = factory
        .create_pipeline(layout.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap();
    drop(vertex);
    drop(fragment);
    assert_eq!(weak_vertex.with(|_| Ok(())), Err(NC_E_DROPPED));
    let captured = device.pipeline_snapshot(factory.as_com_ref(), pipeline.as_com_ref()).unwrap();
    assert_eq!(captured.vertex.artifact.entry, "vs");
    assert_eq!(captured.fragment.artifact.entry, "fs");
    assert_eq!(captured.attributes[0].format, GpuVertexFormat::Float32x3);
    assert!(captured.vertex.artifact.code.wgsl().unwrap().contains("@vertex"));
    let core = device.inner.core.clone();
    let account = device.domain(factory.as_com_ref()).unwrap().account.clone();
    let first = captured.native(0, &mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    core.fail_next();
    assert!(captured.native(1, &mut crate::gpu::testing::Preparation::new(&core)).is_err());
    assert!(Rc::ptr_eq(
        &first,
        &captured.native(0, &mut crate::gpu::testing::Preparation::new(&core)).unwrap()
    ));
    let second = captured.native(1, &mut crate::gpu::testing::Preparation::new(&core)).unwrap();
    let weak_source = Rc::downgrade(&captured);
    drop((captured, pipeline));
    assert!(weak_source.upgrade().is_none(), "native siblings never own their source");
    assert!(account.live_bytes() > 0);
    drop(first);
    assert!(account.live_bytes() > 0);
    drop(second);
    assert_eq!(account.live_bytes(), 0);
    assert_eq!(core.created(), 2);
    assert_eq!(core.destroyed(), 2);
    assert_eq!(weak_vertex.with(|_| Ok(())), Err(NC_E_DROPPED));
}

/// Correctly typed but inconsistent descriptors cannot defer validation to a native driver.
#[test]
fn incompatible_attribute_footprints_and_shader_shapes_reject() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let vertex = shader(&factory, GpuShaderStage::Vertex, b"vs");
    let fragment = shader(&factory, GpuShaderStage::Fragment, b"fs");
    for (stride, format, offset) in [
        (8, GpuVertexFormat::Float32x3, 0),
        (12, GpuVertexFormat::Uint32x3, 0),
        (12, GpuVertexFormat::Float32x3, 1),
        (256, GpuVertexFormat::Float32x3, 0),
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
            attributes: vec![GpuVertexAttribute { location: 0, slot: 0, format, offset }],
            bindings: Vec::new(),
        });
        assert!(
            factory
                .create_pipeline(layout.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result()
                .is_err()
        );
    }
}

/// Even byte-normalized four-channel formats require portable four-byte attribute alignment.
#[test]
fn packed_color_footprint_uses_webgpu_alignment() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let code = r#"(module
  (vertex vs ((color vec4 (location 0))) (returns vec4 (builtin position))
    (return (vec4 (. color xy) 0.0 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
    let (input, _, _) = source(code.as_bytes().to_vec(), ReadMode::Exact);
    let vertex = factory
        .create_shader(GpuShaderStage::Vertex, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fragment = factory
        .create_shader(GpuShaderStage::Fragment, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    for offset in [0, 1] {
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
            attributes: vec![GpuVertexAttribute {
                location: 0,
                slot: 0,
                format: GpuVertexFormat::Unorm8x4,
                offset,
            }],
            bindings: Vec::new(),
        });
        assert_eq!(
            factory
                .create_pipeline(layout.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result()
                .is_ok(),
            offset == 0
        );
    }
}

/// Equal varying shapes with conflicting interpolation reject before any native driver linking.
#[test]
fn independent_shader_stages_require_matching_interpolation() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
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
        let vertex = factory
            .create_shader(GpuShaderStage::Vertex, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let fragment = factory
            .create_shader(GpuShaderStage::Fragment, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .unwrap();
        let desc = crate::gpu::source::PipelineDesc::default().source().unwrap();
        assert_eq!(
            factory
                .create_pipeline(desc.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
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
        let device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let (_owner, factory) = resource_group(&device, Default::default());
        let core = device.inner.core.clone();
        metadata.push(device.driver_identity());
        let mut texture = factory
            .create_streamed_buffer(GpuBufferDesc::Texture {
                size: Size { width: 1, height: 1 },
                format: GpuTextureFormat::Rgba8Unorm,
                mip_count: 1,
            })
            .into_result()
            .unwrap();
        crate::gpu::testing::write_pixels(texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[pixel; 4]).unwrap();
        let before = device.texture_snapshot(factory.as_com_ref(), texture.as_com_ref()).unwrap();
        crate::gpu::testing::write_pixels(texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[pixel + 1; 4]).unwrap();
        let after = device.texture_snapshot(factory.as_com_ref(), texture.as_com_ref()).unwrap();
        let a = before.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
        let b = after.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap();
        assert!(!Rc::ptr_eq(&a, &b));
        assert!(Rc::ptr_eq(&a, &before.native(&mut crate::gpu::testing::Preparation::new(&core)).unwrap()));
        let other = crate::gpu::testing::Core::new();
        assert!(before.native(&mut crate::gpu::testing::Preparation::new(&other)).is_err());
        assert_eq!(other.created(), 0);
        drop(texture);
        assert_eq!(before.pixels().unwrap().as_slice(), [pixel; 4]);
        assert_eq!(after.pixels().unwrap().as_slice(), [pixel + 1; 4]);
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
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_owner, factory) = resource_group(&device, Default::default());
    let owner = buffer(&factory, &[1, 2, 3, 4]);
    let source = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    let core = device.inner.core.clone();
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

/// Size-only creation initializes fixed capacity; uploads preserve captured contents.
#[test]
fn size_only_storage_is_initialized_and_dynamic_uploads_wait_for_captures() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let mut owner = factory.create_dynamic_buffer(GpuBufferDesc::Index { byte_len: 4 }).into_result().unwrap();
    let before = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    assert_eq!(before.bytes().as_slice(), &[0; 4]);
    assert_eq!(owner.upload(NcCopyFromBufferOffset::new(1, &[9, 8])), ComResult::Err(RENDER_E_BUSY));
    assert_eq!(before.bytes().as_slice(), &[0; 4]);
    drop(before);
    owner.upload(NcCopyFromBufferOffset::new(1, &[9, 8])).into_result().unwrap();
    let after = device.buffer_snapshot(factory.as_com_ref(), owner.as_com_ref()).unwrap();
    assert_eq!(after.bytes().as_slice(), &[0, 9, 8, 0]);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 4);
}

/// Optional-tag rejection uses valid aligned initialized wire, not arbitrary foreign pointers.
#[test]
fn shape_wire_tags_and_static_lengths_are_checked_before_publication() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, Default::default());
    let (input, reads, _) = source(vec![1; 4], ReadMode::Exact);
    let mut wire = neocogi_com_sdk::encode_inline(&GpuBufferDesc::Vertex { byte_len: 4 }).unwrap();
    wire.tag = 255;
    let raw = factory.as_raw();
    let mut output = std::mem::MaybeUninit::uninit();
    // SAFETY: This is complete initialized descriptor wire and live interface/output
    // storage. Only its discriminant is invalid; no arbitrary pointer is fabricated.
    unsafe { ((*raw.vtable).create_static_buffer)(raw.object, wire, input.as_raw(), output.as_mut_ptr()) };
    // SAFETY: The generated method initialized one active arm. Take its result
    // exactly once so even an unexpected success releases the transferred box.
    let result = unsafe { output.assume_init().take() };
    assert_eq!(result.unwrap_err(), neocogi_com_sdk::NC_E_INVALID_TAG);
    assert_eq!(reads.get(), 0);
    for len in [0, 3, 5] {
        let (input, reads, _) = source(vec![4; len], ReadMode::Exact);
        for desc in [
            GpuBufferDesc::Vertex { byte_len: 4 },
            GpuBufferDesc::Texture {
                size: Size { width: 1, height: 1 },
                format: GpuTextureFormat::Rgba8Unorm,
                mip_count: 1,
            },
        ] {
            assert!(matches!(
                factory.create_static_buffer(desc, input.as_com_ref()),
                ComResult::Err(NC_E_INVALID_ARG)
            ));
        }
        assert_eq!(reads.get(), 0);
        assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 0);
    }
}

/// Compatibility metadata is retained, distinct per device and cannot keep driver authority alive.
#[test]
fn driver_identity_is_stable_without_owning_the_driver() {
    let compiler: ComArc<neocogi_platform::render::abi::ShaderCompilerAbi> =
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap());
    let first = new_device(compiler.clone());
    let second = new_device(compiler);
    let weak = Rc::downgrade(&first.inner);
    let first_id = first.driver_identity();
    let second_id = second.driver_identity();
    let (_owner, factory) = resource_group(&first, RenderGroupLimits::default());
    let resource = factory.create_dynamic_buffer(GpuBufferDesc::Vertex { byte_len: 4 }).into_result().unwrap();
    assert_eq!(first_id.as_raw().object, factory.driver_identity().into_result().unwrap().as_raw().object);
    assert_eq!(first_id.as_raw().object, resource.driver_identity().into_result().unwrap().as_raw().object);
    assert_ne!(first_id.as_raw().object, second_id.as_raw().object);
    assert!(first_id.query::<IRenderHostAbi>().is_err());
    assert!(first_id.query::<IRendererAbi>().is_err());
    drop((resource, factory, _owner, first));
    assert!(weak.upgrade().is_none());
    assert!(first_id.query::<IRenderDriverIdentityAbi>().is_ok());
}

/// A matching nominal interface identity still requires the exact generated contract signature.
#[test]
fn nominal_identity_requires_an_exact_contract_signature() {
    let stale = neocogi_com_sdk::NcInterfaceId {
        iid: IRenderResourcesAbi::INTERFACE_ID.iid,
        abi_signature: ITextureFactoryAbi::INTERFACE_ID.abi_signature,
    };
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_owner, factory) = resource_group(&device, RenderGroupLimits::default());
    assert_eq!(factory.supports_interface_id(&stale).unwrap_err(), neocogi_com_sdk::NC_E_ABI_VERSION);
    assert!(factory.query::<IRenderResourcesAbi>().is_ok());
}

/// Same-slot textures and uniforms are distinct classes; only uniforms carry exact reflected sizes.
#[test]
fn typed_binding_payloads_match_reflection_and_fail_without_leaking_quota() {
    use crate::gpu::source::{Bytes as Upload, PipelineDesc};
    let device = GpuDevice::new(crate::gpu::testing::Core::with_target(ShaderTarget::Wgsl)).unwrap();
    let (_controller, factory) = resource_group(&device, Default::default());
    let code = Upload::source(
        br#"(module
  (struct Params (color vec4))
  (uniform params Params fragment 0)
  (texture image fragment 0)
  (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.0 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (* (. params color) (sample image (vec2 0.5))))))"#
            .to_vec(),
    );
    let vertex = factory
        .create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fragment = factory
        .create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let uniform = GpuShaderBinding {
        stage: GpuShaderStage::Fragment,
        slot: 0,
        kind: GpuBindingKind::Uniform(16),
    };
    let texture = GpuShaderBinding {
        kind: GpuBindingKind::SampledTexture,
        ..uniform
    };
    let baseline = device.live_bytes(factory.as_com_ref()).unwrap();
    let description = PipelineDesc {
        bindings: vec![uniform, texture],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = factory
        .create_pipeline(description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap();
    let snapshot = device.pipeline_snapshot(factory.as_com_ref(), pipeline.as_com_ref()).unwrap();
    assert_eq!(snapshot.bindings, [uniform, texture]);
    drop((snapshot, pipeline));
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), baseline);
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
        vec![uniform, texture, texture],
    ] {
        let description = PipelineDesc { bindings, ..Default::default() }.source().unwrap();
        assert_eq!(
            factory
                .create_pipeline(description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result()
                .err(),
            Some(NC_E_INVALID_ARG)
        );
        assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), baseline);
    }
    // A rejected descriptor leaves the operation gate usable for a subsequent complete pipeline.
    drop(
        factory
            .create_pipeline(description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
            .into_result()
            .unwrap(),
    );
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), baseline);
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
    let device = new_device(compiler.clone());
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
        let payload = (len + report.entry_point().into_result().unwrap().byte_len().unwrap()) as usize;
        assert!(input.len() < payload);
        assert!(matches!(PreparedShader::new(report, stage, target, b"fs", payload - 1), Err(NC_E_OUT_OF_RANGE)));
        assert_eq!(compile(payload - 1).status().into_result().unwrap(), NC_E_OUT_OF_RANGE.code());
        let prepared = PreparedShader::new(compile(payload), stage, target, b"fs", payload).unwrap();
        assert_eq!(prepared.copy().unwrap().byte_len(), payload);
        drop(prepared);

        let code = crate::render::source::Bytes::source(input.into_bytes());
        for enough in [false, true] {
            let limit = (2 * payload) as u64 - u64::from(!enough);
            let (_controller, factory) = resource_group(&device, RenderGroupLimits { live_bytes: limit, ..Default::default() });
            let result = factory.create_shader(stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"));
            if enough {
                let owner = result.unwrap();
                assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), payload as u64);
                drop(owner);
            } else {
                assert_eq!(result.unwrap_err().status, NC_E_OUT_OF_RANGE);
            }
            assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 0);
            drop(shader(&factory, stage, b"fs"));
            assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 0);
        }
    }
}

/// Whitespace leaves the program valid. Only the input size should cause rejection,
/// and the GPU must reject an oversized source before calling its bulk reader.
#[test]
fn source_limit_is_independent_of_artifact_headroom() {
    use crate::render::compiler::CompilerObject;
    use neocogi_com_sdk::NC_OK;
    let compiler: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(ShaderTarget::Wgsl).unwrap());
    let device = new_device(compiler.clone());
    let stage = GpuShaderStage::Fragment;
    let (_controller, factory) = resource_group(
        &device,
        RenderGroupLimits {
            live_bytes: 8 * 1024 * 1024,
            ..Default::default()
        },
    );
    for excess in [0, 1] {
        let mut input = b"(module (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))".to_vec();
        input.resize(1024 * 1024 + excess, b' ');
        let report = compiler
            .compile_result(
                ShaderCompileRequest {
                    stage,
                    max_output_bytes: shader::MAX_SHADER_ARTIFACT_BYTES as u64,
                },
                NcCopyFromBufferOffset::new(0, &input),
                NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .into_result()
            .unwrap();
        let expected = if excess == 0 { NC_OK } else { NC_E_INVALID_ARG };
        assert_eq!(report.status().into_result().unwrap(), expected.code());
        let (code, reads, _) = source(input, ReadMode::Exact);
        let result = factory.create_shader(stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"));
        if excess == 0 {
            drop(result.unwrap());
            assert!(reads.get() > 0);
        } else {
            assert_eq!(result.unwrap_err().status, NC_E_OUT_OF_RANGE);
            assert_eq!(reads.get(), 0);
        }
        assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 0);
    }
}
