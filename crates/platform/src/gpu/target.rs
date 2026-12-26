//! Construction-proven drawing targets shared by independently owned resource groups.
//!
//! A target records identity and attachment capabilities, not a native framebuffer.
//! Framebuffer views are realized by their enclosing window frame. Image surfaces
//! allocate a fresh unpublished color destination for each independent submission.
use crate::gpu::{abi::*, native::NativeResources};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG};
use std::rc::Rc;

/// Immutable identity for the surface selected when a resource group is created.
/// Fields are private so a caller cannot change target identity or device ownership.
/// Sharing this `Rc` selects the same image target; equal descriptors select nothing.
/// Groups retain this metadata after the public surface is released, without keeping
/// its renderer, completed-image slot or canonical COM registration alive.
pub struct SurfaceTarget<B: NativeResources> {
    /// Native device/context lifetime, without retaining a renderer facade or window interface.
    pub(crate) core: Rc<B::Core>,
    /// Framebuffer view or independently submitted image, validated before publication.
    kind: RenderSurfaceKind,
    /// Single-color format when no storage selection is attached.
    /// Presentation and convenience images expose a normalized RGBA target.
    #[cfg(feature = "extended-rendering")]
    single_color: GpuTextureFormat,
    /// Selected storage only. The device retains mutable contents separately.
    #[cfg(feature = "extended-rendering")]
    pub(crate) selection: Option<crate::gpu::resource::attachment::Target>,
}

/// Target requirement for already authenticated blocks on a single device.
pub(crate) enum SubmissionTarget<'a, B: NativeResources> {
    /// Any view of the same device's window framebuffer joins its enclosing frame.
    Framebuffer,
    /// An independent image render requires the exact construction identity.
    Exact(&'a Rc<SurfaceTarget<B>>),
}

impl<B: NativeResources> SubmissionTarget<'_, B> {
    /// Checks immutable target compatibility. Callers separately handle domain closure.
    pub(crate) fn check(&self, actual: &Rc<SurfaceTarget<B>>) -> Result<(), NcStatus> {
        let matches = match self {
            Self::Framebuffer => actual.kind() == RenderSurfaceKind::Framebuffer,
            Self::Exact(expected) => Rc::ptr_eq(actual, expected),
        };
        if matches { Ok(()) } else { Err(RENDER_E_OWNER) }
    }
}

impl<B: NativeResources> SurfaceTarget<B> {
    /// Creates trusted target metadata; native attachment allocation belongs to frame execution.
    /// Rejects unknown wire-enum values before publishing an identity.
    pub(crate) fn new(core: Rc<B::Core>, kind: RenderSurfaceKind) -> Result<Rc<Self>, NcStatus> {
        match kind {
            RenderSurfaceKind::Framebuffer | RenderSurfaceKind::Image => Ok(Rc::new(Self {
                core,
                kind,
                #[cfg(feature = "extended-rendering")]
                selection: None,
                #[cfg(feature = "extended-rendering")]
                single_color: GpuTextureFormat::Rgba8Unorm,
            })),
            _ => Err(NC_E_INVALID_ARG),
        }
    }

    /// Private recording target for a host copy into one prevalidated
    /// output location. This identity never crosses the public surface ABI.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn blit(core: Rc<B::Core>, single_color: GpuTextureFormat) -> Rc<Self> {
        Rc::new(Self {
            core,
            kind: RenderSurfaceKind::Image,
            selection: None,
            single_color,
        })
    }

    /// Only a verified attachment set can introduce a Target surface.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn explicit(core: Rc<B::Core>, selection: crate::gpu::resource::attachment::Target) -> Rc<Self> {
        Rc::new(Self {
            core,
            kind: RenderSurfaceKind::Target,
            selection: Some(selection),
            single_color: GpuTextureFormat::Rgba8Unorm,
        })
    }

    /// Returns the validated kind without granting native target mutation or presentation authority.
    pub fn kind(&self) -> RenderSurfaceKind {
        self.kind
    }

    /// Reports an attachment capability, independent of a group's permission to use it.
    /// Explicit targets have depth only when the host selected a depth plane.
    pub fn has_depth(&self) -> bool {
        #[cfg(feature = "extended-rendering")]
        if let Some(target) = &self.selection {
            return matches!(target.info.depth, neocogi_com_sdk::ComOption::Some(_));
        }
        self.kind == RenderSurfaceKind::Framebuffer
    }

    /// Explicit MSAA is opt-in. Window and ordinary image groups expose
    /// only the single-sample pipeline state.
    pub(crate) fn samples(&self) -> u32 {
        #[cfg(feature = "extended-rendering")]
        if let Some(selected) = &self.selection {
            return selected.info.samples;
        }
        1
    }

    /// Only explicit targets can grant access to stencil. Window depth
    /// formats can contain private stencil storage.
    pub(crate) fn has_stencil(&self) -> bool {
        #[cfg(feature = "extended-rendering")]
        if let Some(selected) = &self.selection {
            return matches!(selected.info.stencil, neocogi_com_sdk::ComOption::Some(_));
        }
        false
    }

    /// Return the color encoding used for shader validation and host copies.
    /// Windows and ordinary images expose one normalized four-channel output
    /// contract regardless of native presentation encoding.
    #[cfg(feature = "extended-rendering")]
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

    /// Active output locations, independent of the current group permissions.
    pub(crate) fn color_mask(&self) -> u8 {
        #[cfg(feature = "extended-rendering")]
        if let Some(selected) = &self.selection {
            return selected.mask();
        }
        1
    }

    /// Rejects contradictory creation settings with `NC_E_INVALID_ARG` before group allocation.
    /// Only imported depth samples may be read without a local depth attachment.
    /// These checks grant no operations: immutable permission fields still gate recording/pipelines.
    pub(crate) fn validate(&self, permissions: RenderGroupPermissions) -> Result<(), NcStatus> {
        if permissions.color_slots & !self.color_mask() != 0
            || (!self.has_stencil() && (permissions.read_stencil || permissions.write_stencil || permissions.clear_stencil))
        {
            return Err(NC_E_INVALID_ARG);
        }
        if permissions.initialize_depth && !permissions.clear_depth {
            return Err(NC_E_INVALID_ARG);
        }
        let sample_depth = cfg!(feature = "extended-rendering") && permissions.import_images;
        if !self.has_depth()
            && ((permissions.read_depth && !sample_depth) || permissions.write_depth || permissions.clear_depth || permissions.initialize_depth)
        {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(())
    }
}
