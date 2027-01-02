//! Construction-proven drawing targets for recording and submission.
//!
//! A target records identity and attachment capabilities, not a native framebuffer.
//! Framebuffer views are realized by their enclosing window frame. Image surfaces
//! allocate a fresh unpublished color destination for each independent submission.
use crate::gpu::{abi::*, native::NativeResources};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG};
use std::rc::Rc;
use neocogi_com_sdk::ComOption;

/// Logical attachment layout, independent of the selected images and dimensions.
/// Presentation stays distinct even when its native format happens to be RGBA8.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PipelineTarget {
    /// One normalized color, public depth and no public stencil.
    Window,
    /// The selected aspects of an image pass. Empty slots preserve shader locations.
    Offscreen {
        /// Exact texture format at each active output.
        colors: [Option<GpuTextureFormat>; 4],
        /// Depth and stencil may select different aspects of a packed format.
        depth: Option<GpuTextureFormat>,
        /// Only an explicitly selected stencil aspect is visible.
        stencil: Option<GpuTextureFormat>,
        /// Common raster sample count.
        samples: u32,
    },
}

impl PipelineTarget {
    /// Copy validated texture formats. Native presentation encodings are window-only.
    fn explicit(info: &GpuTargetInfo) -> Result<Self, NcStatus> {
        fn format(value: ComOption<GpuTargetFormat>) -> Result<Option<GpuTextureFormat>, NcStatus> {
            match value {
                ComOption::None => Ok(None),
                ComOption::Some(GpuTargetFormat::Texture(f)) => Ok(Some(f)),
                _ => Err(NC_E_INVALID_ARG),
            }
        }
        let mut colors = [None; 4];
        for (out, source) in colors.iter_mut().zip(info.colors) {
            *out = format(source)?;
        }
        Ok(Self::Offscreen {
            colors,
            depth: format(info.depth)?,
            stencil: format(info.stencil)?,
            samples: info.samples,
        })
    }

    /// Logical multisample state for pipeline validation.
    pub(crate) fn samples(self) -> u32 {
        match self {
            Self::Window => 1,
            Self::Offscreen { samples, .. } => samples,
        }
    }

    /// A depth sample in a shader alone does not require this local aspect.
    pub(crate) fn has_depth(self) -> bool {
        !matches!(self, Self::Offscreen { depth: None, .. })
    }

    /// Private stencil bits of a window are never available to drawing.
    pub(crate) fn has_stencil(self) -> bool {
        matches!(self, Self::Offscreen { stencil: Some(_), .. })
    }

    /// Active locations including any holes below the highest color.
    pub(crate) fn color_mask(self) -> u8 {
        match self {
            Self::Window => 1,
            Self::Offscreen { colors, .. } => colors.iter().enumerate().fold(0, |mask, (i, f)| mask | (u8::from(f.is_some()) << i)),
        }
    }

    /// Shader output type checking uses the logical format, even for masked writes.
    pub(crate) fn color_format(self, slot: u32) -> Result<GpuTextureFormat, NcStatus> {
        match self {
            Self::Window if slot == 0 => Ok(GpuTextureFormat::Rgba8Unorm),
            Self::Offscreen { colors, .. } => colors.get(slot as usize).copied().flatten().ok_or(NC_E_INVALID_ARG),
            _ => Err(NC_E_INVALID_ARG),
        }
    }
}

/// Immutable identity for the surface selected for recording.
/// Fields are private so a caller cannot change target identity or device ownership.
/// Sharing this `Rc` selects the same image target; equal descriptors select nothing.
/// Recorded blocks retain this metadata after the public surface is released, without keeping
/// its renderer, completed-image slot or canonical COM registration alive.
pub(crate) struct SurfaceTarget<B: NativeResources> {
    /// Native device/context lifetime, without retaining a renderer facade or window interface.
    pub(crate) core: Rc<B::Core>,
    /// Framebuffer view or independently submitted image, validated before publication.
    kind: RenderSurfaceKind,
    /// Sealed blocks and public views may survive a window. Neither keeps
    /// its input registration, drawable authorization or swapchain alive.
    pub(crate) window: std::rc::Weak<crate::gpu::endpoint::WindowState>,
    /// Single-color format when no storage selection is attached.
    /// Presentation and convenience images expose a normalized RGBA target.
    single_color: GpuTextureFormat,
    /// Selected storage only. The device retains mutable contents separately.
    pub(crate) selection: Option<crate::gpu::resource::attachment::Target<B>>,
}

impl<B: NativeResources> SurfaceTarget<B> {
    /// Every recording selects one exact destination, including a window
    /// with the same size and format as another window on this device.
    pub(crate) fn check(self: &Rc<Self>, actual: &Rc<Self>) -> Result<(), NcStatus> {
        if Rc::ptr_eq(self, actual) { Ok(()) } else { Err(RENDER_E_OWNER) }
    }

    /// Creates trusted target metadata; native attachment allocation belongs to frame execution.
    /// Rejects unknown wire-enum values before publishing an identity.
    pub(crate) fn new(core: Rc<B::Core>, kind: RenderSurfaceKind) -> Result<Rc<Self>, NcStatus> {
        match kind {
            RenderSurfaceKind::Framebuffer | RenderSurfaceKind::Image => Ok(Rc::new(Self {
                core,
                kind,
                window: Default::default(),
                selection: None,
                single_color: GpuTextureFormat::Rgba8Unorm,
            })),
            _ => Err(NC_E_INVALID_ARG),
        }
    }

    /// Each window supplies exactly one canonical framebuffer destination.
    pub(crate) fn framebuffer(core: Rc<B::Core>, owner: &Rc<crate::gpu::endpoint::WindowState>) -> Rc<Self> {
        Rc::new(Self {
            core,
            kind: RenderSurfaceKind::Framebuffer,
            window: Rc::downgrade(owner),
            selection: None,
            single_color: GpuTextureFormat::Rgba8Unorm,
        })
    }

    /// Reject an offscreen surface or a retained view of a closed window.
    pub(crate) fn drawable(&self) -> Result<Rc<crate::gpu::endpoint::WindowState>, NcStatus> {
        if self.kind != RenderSurfaceKind::Framebuffer {
            return Err(NC_E_INVALID_ARG);
        }
        self.window.upgrade().ok_or(neocogi_com_sdk::NC_E_DROPPED)
    }

    /// Private recording target for a host copy into one prevalidated
    /// output location. This identity never crosses the public surface ABI.
    pub(crate) fn blit(core: Rc<B::Core>, single_color: GpuTextureFormat) -> Rc<Self> {
        Rc::new(Self {
            core,
            kind: RenderSurfaceKind::Image,
            window: Default::default(),
            selection: None,
            single_color,
        })
    }

    /// Only a verified attachment set can introduce a Target surface.
    pub(crate) fn explicit(core: Rc<B::Core>, selection: crate::gpu::resource::attachment::Target<B>) -> Rc<Self> {
        Rc::new(Self {
            core,
            kind: RenderSurfaceKind::Target,
            window: Default::default(),
            selection: Some(selection),
            single_color: GpuTextureFormat::Rgba8Unorm,
        })
    }

    /// Returns the validated kind without granting native target mutation or presentation authority.
    pub fn kind(&self) -> RenderSurfaceKind {
        self.kind
    }

    /// Detach pipeline compatibility from this exact destination and its storage.
    pub(crate) fn pipeline_target(&self) -> Result<PipelineTarget, NcStatus> {
        if let Some(target) = &self.selection {
            return PipelineTarget::explicit(&target.info);
        }
        if self.kind == RenderSurfaceKind::Framebuffer {
            return Ok(PipelineTarget::Window);
        }
        Ok(PipelineTarget::Offscreen {
            colors: [Some(self.single_color), None, None, None],
            depth: None,
            stencil: None,
            samples: 1,
        })
    }

    /// Explicit MSAA is opt-in. Windows and ordinary images expose
    /// only the single-sample pipeline state.
    pub(crate) fn samples(&self) -> u32 {
        if let Some(selected) = &self.selection {
            return selected.info.samples;
        }
        1
    }

    /// Return the color encoding used for shader validation and host copies.
    /// Windows and ordinary images expose one normalized four-channel output
    /// contract regardless of native presentation encoding.
    pub(crate) fn color_format(&self, point: GpuAttachmentPoint) -> Result<GpuTextureFormat, NcStatus> {
        let GpuAttachmentPoint::Color(i) = point else {
            return Err(NC_E_INVALID_ARG);
        };
        match &self.selection {
            Some(selection) => match selection.info.colors.get(i as usize) {
                Some(neocogi_com_sdk::ComOption::Some(GpuTargetFormat::Texture(format))) => Ok(*format),
                _ => Err(NC_E_INVALID_ARG),
            },
            None if i == 0 => Ok(self.single_color),
            None => Err(NC_E_INVALID_ARG),
        }
    }
}

#[test]
fn compatibility_ignores_extent_but_preserves_every_attachment_and_location() {
    use crate::gpu::resource::attachment::color_info;
    let mut info = color_info(Size { width: 12, height: 7 });
    let base = PipelineTarget::explicit(&info).unwrap();
    assert!(base != PipelineTarget::Window);
    info.size.width *= 2;
    assert!(base == PipelineTarget::explicit(&info).unwrap());
    info.colors.swap(0, 2);
    let sparse = PipelineTarget::explicit(&info).unwrap();
    assert!(base != sparse);
    assert_eq!(sparse.color_mask(), 4);
    assert_eq!(sparse.color_format(0), Err(NC_E_INVALID_ARG));
    assert_eq!(sparse.color_format(2), Ok(GpuTextureFormat::Rgba8Unorm));
    info.samples = 4;
    let msaa = PipelineTarget::explicit(&info).unwrap();
    assert!(sparse != msaa);
    info.depth = ComOption::Some(GpuTargetFormat::Texture(GpuTextureFormat::Depth32FloatStencil8));
    let depth = PipelineTarget::explicit(&info).unwrap();
    assert!(depth != msaa && depth.has_depth() && !depth.has_stencil());
    info.stencil = info.depth;
    assert!(depth != PipelineTarget::explicit(&info).unwrap());
    info.colors[2] = ComOption::Some(GpuTargetFormat::Bgra8Srgb);
    assert_eq!(PipelineTarget::explicit(&info).err(), Some(NC_E_INVALID_ARG));
}
