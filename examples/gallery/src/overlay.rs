//! The sidebar and controls share one unit quad and one streamed instance
//! buffer. Each rectangle is either a shape or a horizontal run of glyph ink.
use super::*;
use controls::Action;
use neocogi_platform_contracts::render::source::PipelineDesc;

const PAINT: &str = r#"(module
    (texture logo fragment 0)
    (struct Painted (clip vec4 (builtin position)) (ink vec4 (location 0)) (uv vec2 (location 1)))
    (vertex vs ((q vec2 (location 0)) (bounds vec4 (location 1)) (tint vec4 (location 2))) (returns Painted)
        (return (Painted (vec4 (+ (. bounds xy) (* q (. bounds zw))) 0.0 1.0) tint q)))
    (fragment fs ((ink vec4 (location 0)) (uv vec2 (location 1))) (returns vec4 (location 0))
        (if (< (. ink w) 0.5) (then (return (sample-level logo uv 0.0))))
        (return ink)))"#;
const MAX_RECTS: usize = 8192;
const PANEL: u32 = 0x101623;
const RAISED: u32 = 0x1d2838;
const FAINT: u32 = 0x2d3d50;
const INK: u32 = 0xe6f3ff;
const MUTED: u32 = 0x91a7ba;
const LIME: u32 = 0xc3f871;
const TEAL: u32 = 0x54ded2;

/// The font has five columns of ink, encoded most significant bit first.
fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'B' => [30, 17, 17, 30, 17, 17, 30],
        b'C' => [15, 16, 16, 16, 16, 16, 15],
        b'D' => [30, 17, 17, 17, 17, 17, 30],
        b'E' => [31, 16, 16, 30, 16, 16, 31],
        b'F' => [31, 16, 16, 30, 16, 16, 16],
        b'G' => [15, 16, 16, 23, 17, 17, 15],
        b'H' => [17, 17, 17, 31, 17, 17, 17],
        b'I' => [31, 4, 4, 4, 4, 4, 31],
        b'J' => [7, 2, 2, 2, 2, 18, 12],
        b'K' => [17, 18, 20, 24, 20, 18, 17],
        b'L' => [16, 16, 16, 16, 16, 16, 31],
        b'M' => [17, 27, 21, 21, 17, 17, 17],
        b'N' => [17, 25, 21, 21, 19, 17, 17],
        b'O' => [14, 17, 17, 17, 17, 17, 14],
        b'P' => [30, 17, 17, 30, 16, 16, 16],
        b'Q' => [14, 17, 17, 17, 21, 18, 13],
        b'R' => [30, 17, 17, 30, 20, 18, 17],
        b'S' => [15, 16, 16, 14, 1, 1, 30],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'U' => [17, 17, 17, 17, 17, 17, 14],
        b'V' => [17, 17, 17, 17, 17, 10, 4],
        b'W' => [17, 17, 17, 21, 21, 21, 10],
        b'X' => [17, 17, 10, 4, 10, 17, 17],
        b'Y' => [17, 17, 10, 4, 4, 4, 4],
        b'Z' => [31, 1, 2, 4, 8, 16, 31],
        b'0' => [14, 17, 19, 21, 25, 17, 14],
        b'1' => [4, 12, 4, 4, 4, 4, 14],
        b'2' => [14, 17, 1, 6, 8, 16, 31],
        b'3' => [30, 1, 1, 14, 1, 1, 30],
        b'4' => [2, 6, 10, 18, 31, 2, 2],
        b'5' => [31, 16, 16, 30, 1, 1, 30],
        b'6' => [14, 16, 16, 30, 17, 17, 14],
        b'7' => [31, 1, 2, 4, 8, 8, 8],
        b'8' => [14, 17, 17, 14, 17, 17, 14],
        b'9' => [14, 17, 17, 15, 1, 1, 14],
        b'+' => [0, 4, 4, 31, 4, 4, 0],
        b'/' => [1, 1, 2, 4, 8, 16, 16],
        b'-' => [0, 0, 0, 31, 0, 0, 0],
        b'.' => [0, 0, 0, 0, 0, 12, 12],
        b'%' => [25, 25, 2, 4, 8, 19, 19],
        _ => [0; 7],
    }
}
/// A compact list of position/extent in clip space and four normalized bytes.
struct Canvas {
    /// Logical dimensions for pixel snapping.
    layout: Layout,
    /// Packed instance records, 20 bytes per rectangle.
    bytes: Vec<u8>,
}
impl Canvas {
    /// Snap shared edges before converting from top-left to clip coordinates.
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let l = self.layout;
        let xform = |v: f32, n: f32| (v * l.scale).round() * 2. / (l.scale * n);
        let left = xform(x, l.width);
        let top = xform(y, l.height);
        let values = [left - 1., 1. - top, xform(x + w, l.width) - left, top - xform(y + h, l.height)];
        self.bytes.extend(values.into_iter().flat_map(f32::to_le_bytes));
        self.bytes.extend_from_slice(&(color << 8 | 255).to_be_bytes());
    }
    /// Merge adjacent pixels so the UI can be submitted as a single small draw.
    fn text(&mut self, x: f32, y: f32, size: f32, label: &str, color: u32) {
        for (i, c) in label.bytes().enumerate() {
            for (row, bits) in glyph(c.to_ascii_uppercase()).into_iter().enumerate() {
                let mut start = 0;
                for col in 0..=5 {
                    if col == 5 || bits & (16 >> col) == 0 {
                        if col > start {
                            self.rect(
                                x + ((i * 6 + start) as f32) * size,
                                y + row as f32 * size,
                                (col - start) as f32 * size,
                                size,
                                color,
                            );
                        }
                        start = col + 1;
                    }
                }
            }
        }
    }
    /// Match the exact split used by the display shader. Hide the label
    /// for a side when its panel is too narrow to show the whole name.
    fn comparison(&mut self, c: &Controls) {
        let l = self.layout;
        let x = l.stage.x as f32 / l.scale;
        let y = l.stage.y as f32 / l.scale;
        let width = l.stage.width as f32 / l.scale;
        let height = l.stage.height as f32 / l.scale;
        let split = x + width * c.split;
        if c.split > 0. && c.split < 1. {
            self.rect(split - 1.5, y, 3., height, PANEL);
            self.rect(split - 0.5, y, 1., height, INK);
            let center = y + height * 0.5;
            self.rect(split - 16., center - 12., 32., 24., PANEL);
            for i in 0..5 {
                let offset = i as f32;
                self.rect(split - 10. + offset, center - offset, 2., 2. * offset + 2., TEAL);
                self.rect(split + 8. - offset, center - offset, 2., 2. * offset + 2., LIME);
            }
        }
        let labels = if c.alternate {
            ["ALPHA BLEND", "4X SUPERSAMPLING"]
        } else {
            ["ALPHA TEST", "4X ALPHA TO COVERAGE"]
        };
        for (i, label) in labels.into_iter().enumerate() {
            let w = 26. + label.len() as f32 * 10.5;
            let (left, space, ink) = if i == 0 {
                (x + 14., split - x, TEAL)
            } else {
                (x + width - w - 14., x + width - split, LIME)
            };
            if space >= w + 28. {
                self.rect(left, y + 14., w, 34., PANEL);
                self.rect(left, y + 14., 3., 34., ink);
                self.text(left + 14., y + 25., 1.75, label, ink);
            }
        }
    }
    /// A title strip, numbered scene list, mode switch and parameter slider.
    fn paint(&mut self, c: &Controls, backend: &str, exhibit: &Exhibit, limits: GpuLimits) {
        let l = self.layout;
        let (w, h) = (l.width, l.height);
        let [technique, parameter, first, second] = c.scene.labels();
        let bg = |action| if c.hover == Some(action) { FAINT } else { RAISED };
        self.rect(0., 0., 228., h, PANEL);
        self.rect(0., 0., w, 1., FAINT);
        self.rect(0., 0., 228., 108., 0x031633);
        // All ordinary rectangles are opaque. Alpha zero selects the logo sampler.
        self.rect(0., 0., 108., 108., 0);
        *self.bytes.last_mut().unwrap() = 0;
        self.text(114., 34., 2.15, "RENDER", INK);
        self.text(114., 59., 2.15, "GALLERY", TEAL);
        for scene in Scene::ALL {
            let active = scene == c.scene;
            let y = Layout::row(scene);
            self.rect(
                16.,
                y,
                212.,
                Layout::ROW_HEIGHT,
                if active {
                    LIME
                } else if c.hover == Some(Action::Scene(scene)) {
                    RAISED
                } else {
                    PANEL
                },
            );
            let mut key = [0; 4];
            self.text(34., y + 12., 1.75, scene.shortcut().encode_utf8(&mut key), if active { PANEL } else { TEAL });
            self.text(64., y + 11., 2., scene.title(), if active { PANEL } else { INK });
            if active {
                self.rect(215., y + 13., 5., 10., PANEL);
            }
        }
        self.rect(24., h - 134., 180., 1., FAINT);
        for (i, s) in ["1-9 S A SCENE", "SPACE   PAUSE", "ENTER   MODE", "R       RESET"].iter().enumerate() {
            self.text(24., h - 110. + 22. * i as f32, 1.65, s, MUTED);
        }
        self.text(246., 17., 2.45, technique, INK);
        self.text(246., 48., 1.6, exhibit.detail(), TEAL);
        if matches!(exhibit, Exhibit::Meadow(_)) {
            self.comparison(c);
        }
        self.text(w - 220., 19., 2., backend, LIME);
        self.text(
            w - 220.,
            46.,
            1.5,
            &format!("{} ATTR / {} TEXTURES", limits.attributes, limits.textures_per_stage),
            MUTED,
        );
        let y = h - 86.;
        self.rect(244., y, 76., 62., bg(Action::Pause));
        if c.paused {
            for i in 0..6 {
                let k = i as f32;
                self.rect(274. + k * 3., y + 19. + 2. * k, 3., 24. - 4. * k, TEAL);
            }
        } else {
            for x in [274., 285.] {
                self.rect(x, y + 20., 6., 22., TEAL);
            }
        }
        self.text(345., y + 24., 1.85, parameter, INK);
        let (left, right) = l.track();
        let pos = left + (right - left) * c.value;
        self.rect(left, y + 29., right - left, 4., FAINT);
        self.rect(left, y + 29., pos - left, 4., TEAL);
        self.rect(pos - 5., y + 19., 10., 24., if c.hover == Some(Action::Adjust) { INK } else { TEAL });
        self.text(right - 34., y + 2., 1.5, &format!("{}%", (c.value * 100.).round() as u32), MUTED);
        self.rect(w - 286., y, 164., 62., bg(Action::Mode));
        let mode = if c.alternate { second } else { first };
        self.text(w - 204. - mode.len() as f32 * 6., y + 24., 2., mode, INK);
        self.rect(w - 110., y, 86., 62., bg(Action::Reset));
        self.text(w - 94., y + 25., 1.85, "RESET", MUTED);
    }
}

/// One unit quad drawn once per rectangle in painter's order.
pub(super) struct Overlay {
    /// Normalized RGBA vertex input and opaque color output.
    pipeline: Pipeline,
    /// Shared header artwork, loaded from the build-time texture.
    logo: Texture,
    /// Smooth the artwork at different pixel densities.
    linear: Sampler,
    /// Six corners reused by every primitive.
    quad: Geometry,
    /// Mapped on each new presentation.
    instances: Buffer,
    /// Initialized records for the current presentation.
    page: Option<Page>,
    /// Number of initialized entries, never the capacity.
    count: u32,
}
impl Overlay {
    /// Compile the UI once per window.
    pub(super) fn new(device: &mut Encoder<'_>, surface: &Surface) -> Result<Self> {
        let data = gpu::floats([0., 0., 1., 0., 1., 1., 1., 1., 0., 1., 0., 0.]);
        let vertices = gpu::buffer(device, GpuBufferUsage::VERTEX, GpuMemory::Device, data.len(), Some(data))?;
        let quad = gpu::geometry(device, &vertices, 8, None, Default::default(), GpuDrawRange { first: 0, count: 6 })?;
        let instances = gpu::buffer(device, GpuBufferUsage::VERTEX, GpuMemory::Upload, 20 * MAX_RECTS, None)?;
        let desc = PipelineDesc {
            bindings: vec![GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
            }],
            vertex_buffers: vec![
                GpuVertexBufferLayout {
                    slot: 0,
                    stride: 8,
                    step: GpuStepMode::Vertex,
                },
                GpuVertexBufferLayout {
                    slot: 1,
                    stride: 20,
                    step: GpuStepMode::Instance,
                },
            ],
            attributes: vec![
                GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x2),
                GpuVertexAttribute::stream(1, 1, 0, GpuVertexFormat::Float32x4),
                gpu::rgba(2, 1, 16),
            ],
            ..Default::default()
        };
        const PIXELS: &[u8; 216 * 216 * 4] = include_bytes!(concat!(env!("OUT_DIR"), "/neocogi.rgba"));
        let desc_logo = GpuTextureDesc::sampled_2d(Size { width: 216, height: 216 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
        Ok(Self {
            logo: gpu::texture(device, desc_logo, Some(PIXELS.to_vec()))?,
            linear: gpu::sampler(
                device,
                GpuSamplerDesc {
                    min_filter: GpuFilter::Linear,
                    mag_filter: GpuFilter::Linear,
                    ..Default::default()
                },
            )?,
            quad,
            pipeline: gpu::pipeline(device, surface.as_com_ref(), PAINT, desc)?,
            instances,
            page: None,
            count: 0,
        })
    }
    /// Rebuild after input, using the exact layout used for hit testing.
    pub(super) fn prepare(
        &mut self,
        device: &mut Encoder<'_>,
        layout: Layout,
        controls: &Controls,
        backend: &str,
        exhibit: &Exhibit,
        limits: GpuLimits,
    ) -> Result<()> {
        let mut canvas = Canvas { layout, bytes: Vec::with_capacity(64000) };
        canvas.paint(controls, backend, exhibit, limits);
        self.page = Some(gpu::upload(device, &mut self.instances, &canvas.bytes)?);
        self.count = (canvas.bytes.len() / 20) as u32;
        Ok(())
    }
    /// Blend-independent UI is always the last draw in the window pass.
    pub(super) fn draw(&self, device: &mut Device, view: &mut View) -> Result<()> {
        device.bind_pipeline(view.as_com_mut(), self.pipeline.as_com_ref()).into_result()?;
        device
            .bind_texture(
                view.as_com_mut(),
                GpuShaderStage::Fragment,
                0,
                self.logo.as_com_ref(),
                Default::default(),
                self.linear.as_com_ref(),
            )
            .into_result()?;
        device
            .bind_instance_buffer(
                view.as_com_mut(),
                1,
                self.page.as_ref().ok_or(RENDER_E_STATE)?.as_com_ref(),
                GpuVertexStreamInfo {
                    offset: 0,
                    stride: 20,
                    element_count: self.count,
                },
            )
            .into_result()?;
        device.draw_geometry(view.as_com_mut(), self.quad.as_com_ref(), 0, self.count).into_result()?;
        Ok(())
    }
}
