//! Real generated ABI exercise for an application-defined typed wrapper.
extern crate self as fixture_typed_buffers;

#[cfg(test)]
mod tests {
    #[cfg(not(target_arch = "wasm32"))]
    mod compositor;

    use neocogi_com_sdk::*;
    use neocogi_platform::render::{
        abi::*,
        geometry::{create_geometry, GpuGeometryDesc, GpuIndexDesc, GpuIndexData},
        buffer::{GpuBufferView, GpuElement, TypedGpuBuffer, TypedGpuBufferDesc},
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
        inner: TypedGpuBuffer<Point>,
    }
    impl IPoints for Points {}
    impl IRenderDriverBound for Points {
        fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
            self.inner.as_gpu_buffer().driver_identity()
        }
    }
    impl TypedBufferContract for Points {
        fn element_count(&self) -> ComResult<u64, NcStatus> {
            ComResult::Ok(self.inner.element_count())
        }
        fn element_stride(&self) -> ComResult<u64, NcStatus> {
            ComResult::Ok(8)
        }
        fn underlying_buffer(&self) -> ComResult<ComRef<'_, IGpuBufferAbi>, NcStatus> {
            ComResult::Ok(self.inner.as_gpu_buffer())
        }
        fn acquire_upload_page(&mut self, encoder: ComMut<'_, IRenderEncoderAbi>) -> ComResult<ComBox<IGpuBufferPageAbi>, NcStatus> {
            self.inner.acquire(encoder).map(|p| p.into_page()).into()
        }
        fn append_elements(
            &mut self,
            encoder: ComMut<'_, IRenderEncoderAbi>,
            page: ComMut<'_, IGpuBufferPageAbi>,
            data: NcCopyFromBufferOffset<'_, Point>,
        ) -> ComResult<GpuBufferRange, NcStatus> {
            if data.offset() != 0 {
                return ComResult::Err(NC_E_INVALID_ARG);
            }
            self.inner.append_elements(encoder, page, data.as_slice()).into()
        }
        fn read_elements(
            &self,
            encoder: ComMut<'_, IRenderEncoderAbi>,
            page: ComRef<'_, IGpuBufferPageAbi>,
            range: GpuBufferRange,
            mut output: NcOutputWriter<'_, Point>,
        ) -> ComResult<(), NcStatus> {
            ComResult::from_fn(|| {
                if output.offset() != 0 || output.capacity() as u64 > self.inner.element_count() {
                    return Err(NC_E_INVALID_ARG);
                }
                let mut values = vec![Point { x: 0., y: 0. }; output.capacity()];
                self.inner.read(encoder, GpuBufferView { page, range }, &mut values)?;
                output.extend_from_slice(&values)
            })
        }
    }

    /// Generic inheritance preserves copied transfers and the independently registered original identity.
    #[test]
    fn application_specialization_transfers_real_storage_and_exposes_its_driver_owner() {
        let mut gpu = neocogi_platform::gpu::testing::device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let buffer = TypedGpuBuffer::<Point>::create_upload(gpu.encoder(), TypedGpuBufferDesc::Vertex { element_count: 4 }).unwrap();
        let original = buffer.as_gpu_buffer().as_raw().object as usize;
        let mut wrapper = neocogi_com_sdk::ComBox::<IPointsAbi>::new(Points { inner: buffer });
        assert_ne!(wrapper.as_raw().object as usize, original);
        assert!(wrapper.query_ref::<IGpuBufferAbi>().is_err());
        let underlying = wrapper.underlying_buffer().into_result().unwrap();
        assert_eq!(underlying.as_raw().object as usize, original);
        assert_eq!(wrapper.element_count().into_result().unwrap(), 4);
        assert_eq!(wrapper.element_stride().into_result().unwrap(), 8);
        let mut page = wrapper.acquire_upload_page(gpu.encoder()).into_result().unwrap();
        let mut other = TypedGpuBuffer::<Point>::create_upload(gpu.encoder(), TypedGpuBufferDesc::Vertex { element_count: 4 }).unwrap();
        let mut wrong = other.acquire(gpu.encoder()).unwrap().into_page();
        let points = [Point { x: 3., y: 5. }; 3];
        assert_eq!(
            wrapper
                .append_elements(gpu.encoder(), wrong.as_com_mut(), NcCopyFromBufferOffset::new(0, &points))
                .into_result()
                .err(),
            Some(RENDER_E_OWNER)
        );
        drop((other, wrong));
        assert_eq!(
            wrapper
                .append_elements(gpu.encoder(), page.as_com_mut(), NcCopyFromBufferOffset::new(1, &points))
                .into_result()
                .err(),
            Some(NC_E_INVALID_ARG)
        );
        let range = wrapper
            .append_elements(gpu.encoder(), page.as_com_mut(), NcCopyFromBufferOffset::new(0, &points))
            .into_result()
            .unwrap();
        let next = wrapper
            .append_elements(gpu.encoder(), page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[Point { x: 3., y: 7. }]))
            .into_result()
            .unwrap();
        assert_eq!((range.offset, range.byte_len, next.offset, next.byte_len), (0, 24, 24, 8));
        assert_eq!(
            wrapper
                .append_elements(gpu.encoder(), page.as_com_mut(), NcCopyFromBufferOffset::new(0, &points))
                .into_result()
                .err(),
            Some(NC_E_OUT_OF_RANGE)
        );
        let view = GpuBufferView { page: page.as_com_ref(), range };
        assert_eq!(view.vertex_stream(8, 8, 3).err(), Some(NC_E_OUT_OF_RANGE));
        let mesh = create_geometry(
            &mut gpu.encoder(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(view.vertex_stream(0, 8, 3).unwrap())],
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U16(&[0, 1, 2]),
                    sets_per_page: 0,
                }),
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        )
        .unwrap();
        let mut output = NcOutputBuffer::new();
        for (range, offset, n) in [(range, 1, 3), (range, 0, 1), (GpuBufferRange { offset: 1, byte_len: 8 }, 0, 1)] {
            assert_eq!(
                wrapper
                    .read_elements(gpu.encoder(), page.as_com_ref(), range, output.output(offset, n))
                    .into_result(),
                Err(NC_E_INVALID_ARG)
            );
            assert!(output.is_empty());
        }
        wrapper
            .read_elements(gpu.encoder(), page.as_com_ref(), next, output.output(0, 1))
            .into_result()
            .unwrap();
        assert_eq!((output.as_slice()[0].x, output.as_slice()[0].y), (3., 7.));
        drop((wrapper, page));
        assert!(gpu.live_bytes().unwrap() >= 32 + 6);
        drop(mesh);
        assert_eq!(gpu.live_bytes().unwrap(), 0);
    }

    /// A raw prefix can put the vertex cursor between two u64 boundaries.
    /// Reject the misaligned append before consuming the remaining tail.
    #[test]
    fn typed_alignment_after_raw_prefix() {
        let mut gpu = neocogi_platform::gpu::testing::device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let layout = TypedGpuBufferDesc::Vertex { element_count: 2 };
        let mut buffer = TypedGpuBuffer::<u64>::create_upload(gpu.encoder(), layout).unwrap();
        let mut page = buffer.acquire(gpu.encoder()).unwrap().into_page();
        let raw = NcCopyFromBufferOffset::new(0, &[0u8; 4]);
        gpu.append_buffer(page.as_com_mut(), raw).into_result().unwrap();
        if std::mem::align_of::<u64>() > 4 {
            assert_eq!(buffer.append_elements(gpu.encoder(), page.as_com_mut(), &[7]).err(), Some(NC_E_INVALID_ARG));
            assert_eq!(gpu.page_info(page.as_com_ref()).into_result().unwrap().initialized, 4);
        }
        gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0; 4]))
            .into_result()
            .unwrap();
        let range = buffer.append_elements(gpu.encoder(), page.as_com_mut(), &[7]).unwrap();
        assert_eq!(range.offset, 8);
        let mut out = [0u64];
        buffer.read(gpu.encoder(), GpuBufferView { page: page.as_com_ref(), range }, &mut out).unwrap();
        assert_eq!(out, [7]);
    }

    /// Successive draws can select 100 distinct matrices from one fixed page.
    #[test]
    fn hundred_uniform_ranges_preserve_earlier_bytes() {
        let mut gpu = neocogi_platform::gpu::testing::device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let mut buffer = TypedGpuBuffer::<[u32; 16]>::create_upload(gpu.encoder(), TypedGpuBufferDesc::Uniform { element_count: 100 }).unwrap();
        assert_eq!(buffer.info().byte_len, 25_408);
        let mut page = buffer.acquire(gpu.encoder()).unwrap();
        for i in 0..100u32 {
            let range = page.append(gpu.encoder(), &[[i; 16]]).unwrap();
            assert_eq!((range.offset, range.byte_len), (u64::from(i) * 256, 64));
        }
        assert_eq!(page.append(gpu.encoder(), &[[100; 16]]).err(), Some(NC_E_OUT_OF_RANGE));
        page.seal(gpu.encoder()).unwrap();
        for i in 0..100u32 {
            let view = page.view(GpuBufferRange { offset: u64::from(i) * 256, byte_len: 64 });
            assert_eq!(gpu.page_info(view.page).into_result().unwrap().initialized, 25_408);
            let mut out = [[u32::MAX; 16]];
            buffer.read(gpu.encoder(), view, &mut out).unwrap();
            assert_eq!(out, [[i; 16]]);
        }
    }

    /// One upload element per independent bind. Packed appends need only the
    /// exact payload, and a new bind can start at 256 even for a 48-byte type.
    #[test]
    fn typed_uniform_padding_and_dense_values() {
        let mut gpu = neocogi_platform::gpu::testing::device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let layout = TypedGpuBufferDesc::Uniform { element_count: 2 };
        let mut buffer = TypedGpuBuffer::<[u32; 12]>::create_upload(gpu.encoder(), layout).unwrap();
        assert_eq!(buffer.info().byte_len, 304);
        let mut page = buffer.acquire(gpu.encoder()).unwrap();
        page.append(gpu.encoder(), &[[1; 12]]).unwrap();
        let last = page.append(gpu.encoder(), &[[2; 12]]).unwrap();
        let mut bytes = [[0; 12]];
        buffer.read(gpu.encoder(), page.view(last), &mut bytes).unwrap();
        assert_eq!(bytes, [[2; 12]]);
        let mut dense = buffer.acquire(gpu.encoder()).unwrap();
        let span = dense.append(gpu.encoder(), &[[0; 12]; 2]).unwrap();
        assert_eq!(span.byte_len, 96);
        assert_eq!(dense.append(gpu.encoder(), &[[0; 12]; 3]).err(), Some(NC_E_OUT_OF_RANGE));
    }
}
