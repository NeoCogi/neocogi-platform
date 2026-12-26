//! Retain three different pitched readbacks while rotating the same texture.
use crate::gpu::abi::*;
use neocogi_com_sdk::{ComArc, ComBox, ComOption, NcCopyFromBufferOffset, NcOutputBuffer, NC_OK};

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
pub(crate) fn issue(device: &mut ComBox<IRenderDeviceAbi>, resources: &ComArc<IRenderResourcesAbi>) -> [Revision; 3] {
    let desc = GpuTextureDesc {
        dimension: GpuTextureDimension::D2Array,
        depth_or_layers: 2,
        usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST,
        ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 2 }, GpuTextureFormat::R8Unorm, GpuBufferUpdate::Device)
    };
    let mut image = device.create_texture(resources.as_com_ref(), desc, ComOption::None).into_result().unwrap();
    let buffer = GpuBufferDesc {
        usage: GpuBufferUsage::COPY_SRC,
        byte_len: 8,
        update: GpuBufferUpdate::Streamed,
    };
    let mut src = device.create_buffer(resources.as_com_ref(), buffer, ComOption::None).into_result().unwrap();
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
    // Include the initial revision. Three unretired overwrites would
    // require a fourth slot when no fence has signalled yet.
    [None, Some(21), Some(41)].map(|first| {
        let mut expected = [0; 8];
        let copy = first.map(|x| {
            let input = [71, x, 72, x + 1, 73, x + 2, 74, x + 3];
            expected = [0, x, 0, x + 1, 0, x + 2, 0, x + 3];
            device
                .upload_buffer(src.as_com_mut(), NcCopyFromBufferOffset::new(0, &input))
                .into_result()
                .unwrap();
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
