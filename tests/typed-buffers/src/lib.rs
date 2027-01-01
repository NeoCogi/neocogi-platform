//! Real generated ABI exercise for an application-defined typed wrapper.
extern crate self as fixture_typed_buffers;

#[cfg(test)]
mod tests {
    #[cfg(not(target_arch = "wasm32"))]
    mod compositor;

    use neocogi_com_sdk::*;
    use neocogi_platform::render::{
        abi::*,
        buffer::{GpuElement, TypedGpuBuffer, TypedGpuBufferDesc},
    };

    /// Independently generated application definitions import the driver's existing Rust ABI.
    #[allow(dead_code)]
    pub(crate) mod typed_contracts {
        include!(env!("IDL_TYPED_BUFFER_CONTRACTS"));
    }
    use typed_contracts::{IPoints, IPointsAbi, IPointsVtblFor, Point};
    include!(env!("IDL_TYPED_BUFFER_TRAIT"));

    // SAFETY: Two initialized f32 fields have no padding, ownership or restricted bits;
    // this application's explicit pipeline uses their corresponding eight-byte layout.
    unsafe impl GpuElement for Point {}

    #[com_object(persist = false, interfaces(IPoints), ownership = exclusive)]
    /// The wrapper owns the original authenticated driver object and no native backend state.
    struct Points {
        /// Exact buffer created through the encoder.
        inner: TypedGpuBuffer<Point, ITransientGpuBufferAbi>,
    }
    impl IPoints for Points {}
    impl IRenderDriverBound for Points {
        fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
            ComResult::from_fn(|| self.inner.as_input()?.driver_identity().into_result())
        }
    }
    impl TypedBufferContract for Points {
        fn element_count(&self) -> ComResult<u64, NcStatus> {
            ComResult::Ok(self.inner.element_count())
        }
        fn element_stride(&self) -> ComResult<u64, NcStatus> {
            ComResult::Ok(self.inner.element_stride())
        }
        fn underlying_buffer(&self) -> ComResult<ComRef<'_, IGpuBufferAbi>, NcStatus> {
            self.inner.as_input().into()
        }
    }

    #[test]
    fn application_specialization_lends_only_its_authenticated_input() {
        let mut gpu = neocogi_platform::gpu::testing::device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let points = [Point { x: 3., y: 7. }; 4];
        let buffer = TypedGpuBuffer::append(gpu.encoder(), GpuBufferUsage::VERTEX, &points).unwrap();
        let original = buffer.as_input().unwrap().as_raw().object;
        let wrapper = ComBox::<IPointsAbi>::new(Points { inner: buffer });
        assert_ne!(wrapper.as_raw().object, original);
        assert!(wrapper.query_ref::<IGpuBufferAbi>().is_err());
        assert!(wrapper.query_ref::<IWritableGpuBufferAbi>().is_err());
        let underlying = wrapper.underlying_buffer().into_result().unwrap();
        assert_eq!(underlying.as_raw().object, original);
        assert_eq!(wrapper.element_count().into_result().unwrap(), 4);
        assert_eq!(wrapper.element_stride().into_result().unwrap(), 8);
        assert_eq!(underlying.desc().into_result().unwrap().byte_len, 32);
        assert_eq!(underlying.desc().into_result().unwrap().usage, GpuBufferUsage::VERTEX);
    }

    #[test]
    fn uniform_arrays_are_dense_and_existing_owners_must_match() {
        let mut gpu = neocogi_platform::gpu::testing::device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let layout = TypedGpuBufferDesc::Uniform { element_count: 2 };
        let values = [[1u32; 12], [2; 12]];
        let initialized = TypedGpuBuffer::create_immutable(gpu.encoder(), layout, &values).unwrap();
        let transient = TypedGpuBuffer::append(gpu.encoder(), GpuBufferUsage::UNIFORM, &values).unwrap();
        assert_eq!(initialized.desc().byte_len, 96);
        assert_eq!(transient.desc().byte_len, 96);
        assert_eq!(initialized.element_stride(), 48);
        let wrong = GpuBufferDesc { byte_len: 48, ..*initialized.desc() };
        assert!(TypedGpuBuffer::<[u32; 12], IImmutableGpuBufferAbi>::wrap(initialized.into_gpu_buffer(), wrong).is_err());
        assert!(TypedGpuBuffer::create_immutable(gpu.encoder(), layout, &values[..1]).is_err());
        assert!(TypedGpuBuffer::<u8, _>::append(gpu.encoder(), GpuBufferUsage::NONE, &[]).is_err());
        let limits = gpu.encoder().capabilities().into_result().unwrap().limits().into_result().unwrap();
        assert!(TypedGpuBufferDesc::Vertex { element_count: u64::MAX }.resolve::<u64>(&limits).is_err());
    }

    /// Only a real driver can verify the contents after native issue.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "requires SDL GLES, including SDL_VIDEODRIVER=offscreen"]
    fn typed_copies_and_odd_reads_preserve_native_bytes() {
        let _runtime = neocogi_com_host::initialize_runtime();
        let mut native = neocogi_platform::platform::testing::window("typed copies", Size { width: 32, height: 24 }).unwrap();
        let window = &mut native.window;
        let points = [Point { x: 3., y: 7. }; 4];
        let buffer = TypedGpuBuffer::append(window.encoder().into_result().unwrap(), GpuBufferUsage::VERTEX, &points).unwrap();
        let wrapper = ComBox::<IPointsAbi>::new(Points { inner: buffer });
        let underlying = wrapper.underlying_buffer().into_result().unwrap();
        let mut dst = TypedGpuBuffer::<Point, _>::create_writable(window.encoder().into_result().unwrap(), TypedGpuBufferDesc::Vertex { element_count: 4 }).unwrap();
        let copy = window.transfer().into_result().unwrap().copy_buffer_result(underlying, dst.as_destination(), GpuBufferCopy { src_offset: 0, dst_offset: 0, byte_len: 32 }).into_result().unwrap();
        drop(wrapper);
        assert_eq!(window.completion().into_result().unwrap().wait(copy.as_com_ref(), 5_000_000_000).into_result().unwrap(), GpuCompletion::Complete);
        let read = window.transfer().into_result().unwrap().read_writable_buffer_result(dst.as_source(), GpuBufferRange { offset: 0, byte_len: 32 }).into_result().unwrap();
        assert_eq!(window.completion().into_result().unwrap().wait(read.as_com_ref(), 5_000_000_000).into_result().unwrap(), GpuCompletion::Complete);
        let mut bytes = NcOutputBuffer::new();
        window.completion().into_result().unwrap().readback(read.as_com_ref(), bytes.output(0, 32)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), [3f32.to_le_bytes(), 7f32.to_le_bytes()].concat().repeat(4));

        let layout = TypedGpuBufferDesc::Uniform { element_count: 2 };
        let values = [[1u32; 12], [2; 12]];
        let initialized = TypedGpuBuffer::create_immutable(window.encoder().into_result().unwrap(), layout, &values).unwrap();
        let read = window.transfer().into_result().unwrap().read_immutable_buffer_result(initialized.as_source(), GpuBufferRange { offset: 47, byte_len: 3 }).into_result().unwrap();
        assert_eq!(window.completion().into_result().unwrap().wait(read.as_com_ref(), 5_000_000_000).into_result().unwrap(), GpuCompletion::Complete);
        let mut out = NcOutputBuffer::new();
        window.completion().into_result().unwrap().readback(read.as_com_ref(), out.output(0, 3)).into_result().unwrap();
        assert_eq!(out.as_slice(), &[0, 2, 0]);
    }
}
