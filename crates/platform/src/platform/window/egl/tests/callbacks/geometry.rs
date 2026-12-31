//! Mesh destruction releases its indices without entering the GL provider.
use super::*;

/// A batch of idle private index buffers requires just one extra selection.
/// An indexed mesh dropped by that selection belongs to the next batch.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn idle_index_buffers_share_one_selection_and_nested_release_waits() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let charges = probe.local(device.as_com_mut()).unwrap().observe_charges();
        let before = charges();
        let start = counts.selections.get();
        device.maintain().unwrap();
        let idle = counts.selections.get() - start;
        let nested = indexed_mesh(&mut device).unwrap();
        let one = charges();
        assert_eq!(one.0, before.0 + 1);
        assert!(one.1 > before.1);
        let meshes: Vec<_> = (0..12).map(|_| indexed_mesh(&mut device).unwrap()).collect();
        let all = charges();
        let selected = Rc::downgrade(&counts);
        counts.select.arm(idle + 1, move || {
            drop(nested);
            selected.upgrade().unwrap().fail_select.set(fail);
        });
        let start = counts.selections.get();
        drop(meshes);
        assert_eq!(counts.selections.get(), start);
        let queued = charges();
        assert_eq!(queued.0, one.0);
        assert!(one.1 < queued.1 && queued.1 < all.1);
        assert_eq!(device.maintain().err().map(|e| e.status), fail.then_some(RENDER_E_BACKEND));
        assert_eq!(counts.selections.get() - start, idle + 1);
        let (owners, bytes) = charges();
        assert_eq!(owners, before.0);
        assert_eq!(queued.1 - one.1, 12 * (bytes - before.1));
        check_retirement(&mut device, &counts, fail);
        if !fail {
            assert_eq!(charges(), before);
        }
        drop(device);
        assert_eq!(charges(), before);
    }
}

/// Retain only the indexed shell across shutdown. Reacquire the same
/// drawable before the old handle is finally dropped.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn indexed_shell_is_inert_before_drawable_reacquisition() {
    let _session = native_session();
    let root = PlatformObject::new();
    let DrawableRequest::Gles3 { depth_bits } = requirements(&root).unwrap() else {
        panic!("GLES required")
    };
    let counts = Rc::<Counts>::default();
    let source = source(Pbuffer::new(counts.clone(), depth_bits)).unwrap();
    // SAFETY: the provider owns the pbuffer, context and dispatch for the
    // lifetime of each generation and is only used on this thread.
    let mut device = unsafe { attach_graphics(&root, source.as_com_ref(), Default::default()) }.unwrap().take_device().into_result().unwrap();
    let mesh = indexed_mesh(&mut device).unwrap();
    drop(device);
    let mut next = source.acquire_result(binding::profile().drawable).into_result().unwrap();
    let acquired = next.take_drawable().into_result().unwrap();
    let before = counts.selections.get();
    drop(mesh);
    assert_eq!(counts.selections.get(), before);
    drop((acquired, next, source));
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
            let buffer = device.create_buffer(
                GpuBufferDesc { byte_len: 40, usage: GpuBufferUsage::VERTEX, memory: GpuMemory::Device },
                neocogi_com_sdk::ComOption::Some(data.as_com_ref()),
            ).into_result().unwrap();
            device.current_buffer_page(buffer.as_com_ref()).into_result().unwrap()
        };
        let old = page();
        let new = page();
        let mut mesh = create_geometry(
            &mut device.query_mut().unwrap(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream { page: old.as_com_ref(), offset: 0, stride: 12, element_count: 3 })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        ).unwrap();
        drop(old);
        device.maintain().unwrap();
        let (frame, _view) = charged_view(&mut device, &owner, None);
        let pending = probe.local(device.as_com_mut()).unwrap().audit_publications().0;
        assert!(pending > 0);
        let mut survivor = Some(frame);
        let dropped = if abandon { survivor.take() } else { None };
        let selected = Rc::downgrade(&counts);
        counts.select.arm(2, move || {
            drop(dropped);
            selected.upgrade().unwrap().fail_select.set(fail);
        });
        let span = GpuVertexStreamInfo { offset: 4, stride: 12, element_count: 3 };
        let result = device.set_geometry_stream(mesh.as_com_mut(), 0, new.as_com_ref(), span);
        result.into_result().unwrap();
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, pending);
        check_deferred(&mut device, &counts, fail);
        let local = probe.local(device.as_com_mut()).unwrap();
        assert_eq!(local.audit_publications().0, if abandon { 0 } else { pending });
        assert_eq!(local.audit_stream(mesh.as_com_ref()), span);
        drop(survivor);
    }
}
