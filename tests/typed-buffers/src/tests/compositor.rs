//! Independently generated compositor and widget calls exercise both borrow
//! boundaries, typed updates, atlas preparation and ordered native submission.
use super::*;
use typed_contracts::{ICompositor, ICompositorAbi, ICompositorVtblFor, IWidget, IWidgetAbi, IWidgetVtblFor};

#[com_object(persist=false, interfaces(IWidget), ownership=exclusive)]
/// Paint one layer using a typed buffer without retaining device access.
struct Widget {
    /// Typed vertex storage created by the application for this widget.
    points: Option<TypedGpuBuffer<Point, ITransientGpuBufferAbi>>,
    /// Packed color for the current layer.
    color: u32,
}
impl IWidget for Widget {
    fn paint(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>, mut view: ComMut<'_, IRenderPassAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let root = encoder.view_info(view.as_com_mut()).into_result()?.root;
            self.points = Some(TypedGpuBuffer::append(
                encoder.as_com_mut(),
                GpuBufferUsage::VERTEX,
                &[Point {
                    x: root.width as f32,
                    y: root.height as f32,
                }],
            )?);
            encoder.clear_color(view, self.color).into_result()
        })
    }
}

#[com_object(persist=false,interfaces(ICompositor),ownership=exclusive)]
/// A layer compositor receives separate setup and paint calls.
struct Compositor {
    /// Only a fully prepared atlas can replace the previous one.
    atlas: Option<ComBox<IGpuTextureAbi>>,
}
impl ICompositor for Compositor {
    fn prepare(&mut self, mut host: ComMut<'_, IRenderHostAbi>, atlas: ComRef<'_, ITextureAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            host.maintain().map_err(|err| err.status)?;
            let image = host.import_texture(atlas).map_err(|err| err.status)?;
            host.prepare_texture(image.as_com_ref()).map_err(|err| err.status)?;
            self.atlas = Some(image);
            Ok(())
        })
    }
    fn paint(
        &mut self,
        encoder: ComMut<'_, IRenderEncoderAbi>,
        pass: ComMut<'_, IRenderPassAbi>,
        mut widget: ComMut<'_, IWidgetAbi>,
    ) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.atlas.as_ref().ok_or(RENDER_E_STATE)?;
            widget.paint(encoder, pass).into_result()
        })
    }
}

#[com_object(persist=false,interfaces(IWidget),ownership=exclusive)]
/// A widget cannot escape its root. Its invalid pop rejects this frame.
struct InvalidWidget {}
impl IWidget for InvalidWidget {
    fn paint(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>, view: ComMut<'_, IRenderPassAbi>) -> ComResult<(), NcStatus> {
        encoder.pop(view)
    }
}

/// Only the application owns the window. The compositor borrows a
/// frame and lends widgets a single view. Submitting both returned layers
/// in order leaves the background visible on the left.
#[test]
#[ignore = "requires SDL GLES, including SDL_VIDEODRIVER=offscreen"]
fn application_submits_layers_after_borrowed_widget_and_compositor_calls() {
    let _runtime = neocogi_com_host::initialize_runtime();
    let mut native = neocogi_platform::platform::testing::window("compositor", Size { width: 32, height: 24 }).unwrap();
    let window = &mut native.host;
    let peer = window.take_initial_window().into_result().unwrap();
    let target = peer.surface().into_result().unwrap();
    let size = window
        .device()
        .into_result()
        .unwrap()
        .synchronize_size(target.as_com_ref())
        .into_result()
        .unwrap();
    let mut compositor = ComBox::<ICompositorAbi>::new(Compositor { atlas: None });
    let atlas = window
        .device()
        .into_result()
        .unwrap()
        .create_image(Size { width: 1, height: 1 }, InitialGpuData::None)
        .unwrap();
    compositor
        .prepare(window.host().into_result().unwrap(), atlas.as_com_ref())
        .into_result()
        .unwrap();
    drop(atlas);
    // An ABI error in a nested paint returns to the frame owner. A fresh
    // recording must succeed with the same compositor, surface and window.
    {
        let mut pass = window
            .device()
            .into_result()
            .unwrap()
            .begin_pass(target.as_com_ref(), size)
            .into_result()
            .unwrap();
        let mut bad = ComBox::<IWidgetAbi>::new(InvalidWidget {});
        let rect = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let root = RenderViewRoot { local: rect, target: rect };
        window
            .host()
            .into_result()
            .unwrap()
            .set_view_root(pass.as_com_mut(), root)
            .into_result()
            .unwrap();
        let failure = compositor
            .paint(window.encoder().into_result().unwrap(), pass.as_com_mut(), bad.as_com_mut())
            .into_result()
            .err();
        assert_eq!(failure, Some(NC_E_INVALID_ARG));
        assert_eq!(
            window.device().into_result().unwrap().render_window(pass.as_com_mut(), 0).unwrap_err().status,
            NC_E_INVALID_ARG
        );
    }
    let mut pass = window
        .device()
        .into_result()
        .unwrap()
        .begin_pass(target.as_com_ref(), size)
        .into_result()
        .unwrap();
    for (x, color) in [(0, 0xff0000ff), (size.width / 2, 0xffff0000)] {
        let mut widget = ComBox::<IWidgetAbi>::new(Widget { points: None, color });
        let target = Rect {
            x,
            y: 0,
            width: size.width - x,
            height: size.height,
        };
        let root = RenderViewRoot { local: Rect { x: 0, ..target }, target };
        window
            .host()
            .into_result()
            .unwrap()
            .set_view_root(pass.as_com_mut(), root)
            .into_result()
            .unwrap();
        compositor
            .paint(window.encoder().into_result().unwrap(), pass.as_com_mut(), widget.as_com_mut())
            .into_result()
            .unwrap();
    }
    drop(compositor);
    window.device().into_result().unwrap().render_window(pass.as_com_mut(), 0xff000000).unwrap();
    let pixels = native.probe.pixels(window.device().into_result().unwrap()).unwrap();
    assert_eq!(pixels.len(), (size.width * size.height * 4) as usize);
    for row in pixels.chunks_exact(size.width as usize * 4) {
        assert_eq!(&row[..4], &[255, 0, 0, 255]);
        assert_eq!(&row[row.len() - 4..], &[0, 0, 255, 255]);
    }
}
