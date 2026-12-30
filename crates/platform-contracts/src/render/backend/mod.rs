//
// Copyright 2022-Present (c) Raja Lehtihet & Wael El Oraiby
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice,
// this list of conditions and the following disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice,
// this list of conditions and the following disclaimer in the documentation
// and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors
// may be used to endorse or promote products derived from this software without
// specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
// AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
// ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
// LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
// CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
// SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
// INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
// CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
// ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
// POSSIBILITY OF SUCH DAMAGE.
//
// -----------------------------------------------------------------------------
// Ported to rust from https://github.com/rxi/microui/ and the original license
//
// Copyright (c) 2020 rxi
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to
// deal in the Software without restriction, including without limitation the
// rights to use, copy, modify, merge, publish, distribute, sublicense, and/or
// sell copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
// FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
// IN THE SOFTWARE.
//
//! Public renderer integration types.

/// Internal renderer assembly contracts shared with trusted host adapters.
pub mod abi;

use super::texture::TextureError;
use crate::render::{
    Color,
    abi::{RENDER_E_BACKEND, RENDER_E_WINDOW_RETRY, RenderError, Size},
};
use neocogi_com_sdk::NcStatus;
use rs_math3d::Dimensioni;
use std::{error::Error, fmt};
/// Error returned when constructing frame metadata.
#[derive(Copy, Clone, Debug)]
pub enum FrameInfoError {
    /// A drawable frame must have positive width and height.
    NonPositiveDimensions(Dimensioni),
    /// The depth clear must be finite and in the unit interval.
    InvalidDepth,
    /// All color channels must be finite before native conversion.
    InvalidColor,
}

impl PartialEq for FrameInfoError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::InvalidDepth, Self::InvalidDepth) | (Self::InvalidColor, Self::InvalidColor) => true,
            (Self::InvalidDepth | Self::InvalidColor, _) | (_, Self::InvalidDepth | Self::InvalidColor) => false,
            (Self::NonPositiveDimensions(left), Self::NonPositiveDimensions(right)) => (left.width, left.height) == (right.width, right.height),
        }
    }
}

impl Eq for FrameInfoError {}

impl fmt::Display for FrameInfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidColor => f.write_str("color clear must be finite"),
            Self::InvalidDepth => f.write_str("depth clear must be finite and in [0, 1]"),
            Self::NonPositiveDimensions(dimensions) => {
                write!(f, "frame dimensions must be positive, got {}x{}", dimensions.width, dimensions.height)
            }
        }
    }
}

impl Error for FrameInfoError {}

/// Validated immutable metadata for one logical/backend frame.
#[derive(Copy, Clone)]
pub struct FrameInfo {
    dimensions: Dimensioni,
    /// Linear RGBA, converted once when the driver clears its attachment.
    clear: [f32; 4],
    /// Normalized depth initialization on a target with a depth aspect.
    clear_depth: f32,
}

impl fmt::Debug for FrameInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameInfo")
            .field("width", &self.dimensions.width)
            .field("height", &self.dimensions.height)
            .field("clear", &self.clear)
            .field("clear_depth", &self.clear_depth)
            .finish()
    }
}

impl FrameInfo {
    /// Creates frame metadata after validating a positive drawable size.
    pub fn try_new(dimensions: Dimensioni, clear: Color) -> Result<Self, FrameInfoError> {
        Self::try_new_float(dimensions, [clear.r, clear.g, clear.b, clear.a].map(|v| v as f32 / 255.))
    }

    /// Keep finite linear clear values intact for float, sRGB and packed targets.
    pub fn try_new_float(dimensions: Dimensioni, clear: [f32; 4]) -> Result<Self, FrameInfoError> {
        if !clear.iter().all(|v| v.is_finite()) {
            return Err(FrameInfoError::InvalidColor);
        }
        if dimensions.width <= 0 || dimensions.height <= 0 {
            return Err(FrameInfoError::NonPositiveDimensions(dimensions));
        }
        Ok(Self { dimensions, clear, clear_depth: 1. })
    }

    /// Choose a normalized depth clear before acquiring the target.
    pub fn with_clear_depth(self, clear_depth: f32) -> Result<Self, FrameInfoError> {
        if !(0. ..=1.).contains(&clear_depth) {
            return Err(FrameInfoError::InvalidDepth);
        }
        Ok(Self { clear_depth, ..self })
    }

    /// Depth initialization for this pass, one by default.
    pub fn clear_depth(&self) -> f32 {
        self.clear_depth
    }

    /// Returns the drawable frame dimensions.
    pub fn dimensions(&self) -> Dimensioni {
        self.dimensions
    }

    /// Returns the frame clear color.
    pub fn clear(&self) -> [f32; 4] {
        self.clear
    }
}

/// Backend-frame acquisition, command, submission, or presentation failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrameError {
    /// Outcome category retained through the public renderer boundary.
    status: NcStatus,
    /// Backend-provided detail retained through renderer error propagation.
    message: String,
}

impl FrameError {
    /// Creates a backend-frame error from a displayable message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: RENDER_E_BACKEND,
            message: message.into(),
        }
    }

    /// Creates a recoverable window error before the driver issued this frame.
    pub fn window_retry(message: impl Into<String>) -> Self {
        Self {
            status: RENDER_E_WINDOW_RETRY,
            message: message.into(),
        }
    }

    /// Returns the operation category without consuming its owned diagnostic.
    pub fn status(&self) -> NcStatus {
        self.status
    }
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(f)
    }
}

impl Error for FrameError {}

impl From<FrameError> for RenderError {
    fn from(error: FrameError) -> Self {
        Self::new(error.status, error.message)
    }
}

impl From<RenderError> for FrameError {
    /// Carries an owned operation diagnostic across typed frame admission.
    fn from(error: RenderError) -> Self {
        Self {
            status: error.status,
            message: error.message,
        }
    }
}

impl From<String> for FrameError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for FrameError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

/// One exclusively borrowed native target. Only explicit finish submits or presents.
/// Dropping an unfinished frame abandons its CPU work without clearing or drawing.
/// Once finish starts, an error does not imply rollback of commands already issued.
pub trait RendererFrame {
    /// Immutable initialized native image returned only after successful offscreen completion.
    type Image: Clone + 'static;
    /// Consumes one frame. Window frames return None; successful offscreen frames return an image.
    /// Failed/abandoned frames never expose their unpublished target as an immutable image.
    fn finish(self) -> Result<Option<Self::Image>, FrameError>;
}

/// Concrete current-thread execution with owned image capabilities and single-use outputs.
/// Native types remain binary-local; no output target or callback is delegated through COM.
///
/// A published destination cannot be selected again through the safe Rust API:
/// ```compile_fail
/// use neocogi_platform_contracts::render::{RendererBackend,RendererFrame,FrameInfo};
/// fn reuse<B:RendererBackend>(driver:&mut B,info:FrameInfo,output:B::Output){
///     driver.texture_frame(info,output).unwrap().finish().unwrap();
///     driver.texture_frame(info,output).unwrap();
/// }
/// ```
pub trait RendererBackend: 'static {
    /// Immutable initialized native pixels; cloning shares the exact allocation, not an editable target.
    type Image: Clone + 'static;
    /// Fresh unpublished destination. It is consumed by texture_frame and has no public image getter.
    type Output: 'static;
    /// Exclusive target borrow prevents concurrent acquisition through this facade.
    type Frame<'a>: RendererFrame<Image = Self::Image>
    where
        Self: 'a;
    /// Opens a frame for the presentation target. A backend may defer image acquisition to finish.
    fn frame(&mut self, info: FrameInfo) -> Result<Self::Frame<'_>, FrameError>;
    /// Creates one unpublished destination; allocation alone does not publish undefined pixels.
    fn create_render_texture(&mut self, size: Size) -> Result<Self::Output, TextureError>;
    /// Consumes a destination exactly once. Only successful finish can return its immutable image.
    fn texture_frame(&mut self, info: FrameInfo, output: Self::Output) -> Result<Self::Frame<'_>, FrameError>;
    /// Observes completion and reclaims safe retired storage without touching a target.
    fn maintain(&mut self) -> Result<(), FrameError>;
    /// Creates immutable initialized pixels; absent input means transparent black, independently
    /// from output-target usage. Validate the actual extent/data before native allocation.
    fn create_texture(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Self::Image, TextureError>;
}
