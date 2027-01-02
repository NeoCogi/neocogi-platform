//! Immediate mesh destruction can select GL inside any provider callback.
use super::*;

/// Idle allocations need no later device entry, even when a scene is unloaded at once.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn dropping_idle_meshes_selects_each_allocation_on_release() {
    let _session = native_session();
    let (mut device, _, counts) = fixture();

    let meshes: Vec<_> = (0..12).map(|_| indexed_mesh(&mut device).unwrap()).collect();
    let selections = counts.selections.get();
    drop(meshes);
    // One native index allocation per mesh.
    assert_eq!(counts.selections.get(), selections + 12);
}

/// Each mesh releases its own index allocation. A failed inner selection
/// stays latched even after a successful outer provider call.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn nested_geometry_release_is_immediate_and_loss_is_sticky() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, _, counts) = fixture();

        let a = indexed_mesh(&mut device).unwrap();
        let b = Rc::new(Cell::new(Some(indexed_mesh(&mut device).unwrap())));
        let weak = Rc::downgrade(&b);
        let selected = Rc::downgrade(&counts);
        counts.select.arm(1, move || {
            next_selection(&selected.upgrade().unwrap(), fail);
            drop(weak.upgrade().unwrap().take());
        });
        drop(a);
        assert!(b.take().is_none());
        check_retirement(&mut device, &counts, fail);
    }
}

/// An escaped index allocation must not select a reissued EGL generation.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn indexed_mesh_pins_the_original_drawable_until_release() {
    let _session = native_session();
    let root = PlatformObject::new();
    let DrawableRequest::Gles3 { depth_bits } = requirements(&root).unwrap() else {
        panic!("GLES required")
    };
    let counts = Rc::<Counts>::default();
    let source = source(Pbuffer::new(counts.clone(), depth_bits)).unwrap();
    // SAFETY: the provider owns the pbuffer, context and dispatch for the
    // lifetime of each generation and is only used on this thread.
    let mut device = unsafe { attach_graphics(&root, source.as_com_ref()) }.unwrap().take_device().into_result().unwrap();
    let mesh = indexed_mesh(&mut device).unwrap();
    drop(device);
    let acquire = || source.acquire_result(binding::profile().drawable).into_result().unwrap();
    assert_eq!(acquire().take_drawable().into_result().err(), Some(PLATFORM_E_BUSY));
    assert!(!counts.closed.get());
    let before = counts.selections.get();
    drop(mesh);
    assert!(counts.selections.get() > before);
    let acquired = acquire().take_drawable().into_result().unwrap();
    drop((acquired, source));
    assert!(counts.closed.get());
}

/// Retargeting commits before releasing the old native stream. A callback
/// can drop an unrelated frame, lose the device, or do both.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn retarget_settles_the_displaced_stream_after_installation() {
    let _session = native_session();
    for (abandon, fail) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mut page = || {
            let data = Bytes::source(vec![0; 40]);
            let buffer = device.create_immutable_buffer(GpuBufferDesc { byte_len: 40, usage: GpuBufferUsage::VERTEX }, data.as_com_ref()).into_result().unwrap();
            buffer.upcast::<IGpuBufferAbi>()
        };
        let old = page();
        let new = page();
        let mut mesh = create_geometry(
            &mut device.query_mut().unwrap(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream { buffer: old.as_com_ref(), offset: 0, stride: 12, element_count: 3 })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        ).unwrap();
        drop(old);
        device.maintain().unwrap();
        let (frame, _view) = recorded_view(&mut device, &owner, None);
        let pending = probe.local(device.as_com_mut()).unwrap().audit_publications().0;
        assert!(pending);
        let mut survivor = Some(frame);
        let dropped = if abandon { survivor.take() } else { None };
        let selected = Rc::downgrade(&counts);
        counts.select.arm(2, move || {
            drop(dropped);
            selected.upgrade().unwrap().fail_select.set(fail);
        });
        let span = GpuVertexStreamInfo { offset: 4, stride: 12, element_count: 3 };
        let result = device.set_geometry_stream(mesh.as_com_mut(), 0, new.as_com_ref(), span);
        assert_eq!(result.into_result().err(), fail.then_some(RENDER_E_BACKEND));
        let local = probe.local(device.as_com_mut()).unwrap();
        assert_eq!(local.audit_publications().0, !abandon);
        assert_eq!(local.audit_stream(mesh.as_com_ref()), span);
        drop(survivor);
        check_retirement(&mut device, &counts, fail);
    }
}

/// The first replacement can destroy an idle native index buffer immediately.
/// A provider callback sees the committed set and can abandon a recording.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn replacing_indices_settles_provider_callbacks_after_the_edit() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mut mesh = indexed_mesh(&mut device).unwrap();
        let (frame, _view) = recorded_view(&mut device, &owner, None);
        let selected = Rc::downgrade(&counts);
        counts.select.arm(2, move || {
            drop(frame);
            selected.upgrade().unwrap().fail_select.set(fail);
        });
        let result = device.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2, 1, 0]));
        assert_eq!(result.into_result().err(), fail.then_some(RENDER_E_BACKEND));
        let local = probe.local(device.as_com_mut()).unwrap();
        assert!(!local.audit_publications().0);
        assert_eq!(&local.audit_indices(mesh.as_com_ref()).1[..6], &[2, 0, 1, 0, 0, 0]);
    }
}
