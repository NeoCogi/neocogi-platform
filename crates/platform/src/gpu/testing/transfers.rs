//! Retain three different pitched readbacks while rotating the same texture.
use crate::gpu::abi::*;
use neocogi_com_sdk::{ComBox, ComOption, NcOutputBuffer, NC_OK};

/// Queue positions for one revision. The handles outlive their resources.
pub(crate) struct Revision {
    /// Upload with holes in its source buffer, absent for initial zeros.
    pub(crate) copy: Option<ComBox<IGpuSubmissionAbi>>,
    /// An independent receipt for a pitched read of this exact texture.
    pub(crate) read: ComBox<IGpuSubmissionAbi>,
    /// Active texels interspersed with the zero prefix and padding.
    expected: [u8; 8],
}

impl Revision {
    /// Prefix and intermediate padding must be zeros regardless of the
    /// sentinel bytes in the upload or the current texture contents.
    pub(crate) fn check(&self, device: &mut ComBox<IRenderDeviceAbi>) {
        let mut out = NcOutputBuffer::new();
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .readback(self.read.as_com_ref(), out.output(0, 8))
            .into_result()
            .unwrap();
        assert_eq!(out.as_slice(), self.expected);
    }
}

/// Three unpolled transfers through the same two-layer array. No CPU
/// mapping of the device texture can supply the expected result.
pub(crate) fn issue(device: &mut ComBox<IRenderDeviceAbi>) -> [Revision; 3] {
    let desc = GpuTextureDesc {
        dimension: GpuTextureDimension::D2Array,
        depth_or_layers: 2,
        usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST,
        ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 2 }, GpuTextureFormat::R8Unorm, GpuTextureUpdate::Device)
    };
    let mut image = device.create_texture(desc, ComOption::None).into_result().unwrap();
    let region = GpuTextureRegion {
        mip: 0,
        x: 0,
        y: 0,
        z: 0,
        width: 1,
        height: 2,
        depth: 2,
    };
    let layout = GpuImageLayout { offset: 1, row_bytes: 2, slice_bytes: 4 };
    // Retain the original and both subsequent revisions until all reads are queued.
    [None, Some(21), Some(41)].map(|first| {
        let mut expected = [0; 8];
        let copy = first.map(|x| {
            let input = [71, x, 72, x + 1, 73, x + 2, 74, x + 3];
            expected = [0, x, 0, x + 1, 0, x + 2, 0, x + 3];
            let src = super::upload(device, GpuBufferUsage::NONE, &input).unwrap();
            let copy = device
                .query_mut::<IRenderTransferAbi>()
                .unwrap()
                .copy_buffer_to_texture_result(src.as_com_ref(), layout, image.as_com_mut(), region)
                .into_result()
                .unwrap();
            assert_eq!(copy.status().into_result(), Ok(NC_OK.code()));
            copy
        });
        let read = device
            .query_mut::<IRenderTransferAbi>()
            .unwrap()
            .read_texture_result(image.as_com_ref(), region, layout)
            .into_result()
            .unwrap();
        assert_eq!(read.status().into_result(), Ok(NC_OK.code()));
        Revision { copy, read, expected }
    })
}

/// Issue all operations consecutively, including a round trip through an
/// array layer. Retain only independent reads, in reverse observation order.
pub(crate) fn rectangles(device: &mut IRenderDeviceWrapper) -> impl FnOnce(&mut IRenderTransferWrapper) -> Vec<(ComBox<IGpuSubmissionAbi>, Vec<u8>)> + use<> {
    let size = Size { width: 4, height: 2 };
    let desc = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST | GpuTextureUsage::SAMPLED,
        ..GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Device)
    };
    let data = (1u8..=32).collect::<Vec<_>>();
    let input = crate::gpu::source::Bytes::source(data.clone());
    let src = device.create_texture(GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::SAMPLED, update: GpuTextureUpdate::Static, ..desc
    }, ComOption::Some(input.as_com_ref())).into_result().unwrap();
    let mut dst = device.create_texture(desc, ComOption::None).into_result().unwrap();
    let mut array = device.create_texture(GpuTextureDesc {
        dimension: GpuTextureDimension::D2Array, depth_or_layers: 2, ..desc
    }, ComOption::None).into_result().unwrap();
    let whole = GpuTextureRegion { x: 0, y: 0, z: 0, mip: 0, width: 4, height: 2, depth: 1 };
    let left = GpuTextureRegion { width: 2, ..whole };
    let right = GpuTextureRegion { x: 2, ..left };
    let layer = GpuTextureRegion { z: 1, ..whole };
    let tight = GpuImageLayout::tightly_packed(16, 2).unwrap();
    let padded = GpuImageLayout { offset: 3, row_bytes: 19, slice_bytes: 38 };
    move |queue| {
        let zero = queue.read_texture_result(dst.as_com_ref(), whole, tight).into_result().unwrap();
        let first = queue.copy_texture_result(src.as_com_ref(), dst.as_com_mut(), GpuTextureCopy { src: right, dst: left }).into_result().unwrap();
        let old = queue.read_texture_result(dst.as_com_ref(), whole, padded).into_result().unwrap();
        let second = queue.copy_within_texture_result(dst.as_com_mut(), GpuTextureCopy { src: left, dst: right }).into_result().unwrap();
        let export = queue.copy_texture_result(dst.as_com_ref(), array.as_com_mut(), GpuTextureCopy { src: whole, dst: layer }).into_result().unwrap();
        let import = queue.copy_texture_result(array.as_com_ref(), dst.as_com_mut(), GpuTextureCopy { src: layer, dst: whole }).into_result().unwrap();
        for work in [first, second, export, import] {
            assert!(work.accepted().into_result().unwrap());
            assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
        }
        let current = queue.read_texture_result(dst.as_com_ref(), whole, tight).into_result().unwrap();
        let mut partial = vec![0; 38];
        let mut repeated = Vec::new();
        for row in 0..2 {
            let pixels = &data[row * 16 + 8..row * 16 + 16];
            partial[3 + row * 19..11 + row * 19].copy_from_slice(pixels);
            repeated.extend_from_slice(pixels);
            repeated.extend_from_slice(pixels);
        }
        vec![(current, repeated), (old, partial), (zero, vec![0; 32])]
    }
}
