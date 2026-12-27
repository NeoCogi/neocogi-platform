//! Independently generated compositor and widget calls exercise both borrow
//! boundaries, typed updates, atlas preparation and ordered native submission.
use super::*;
use typed_contracts::{ICompositor, ICompositorAbi, ICompositorVtblFor, IWidget, IWidgetAbi, IWidgetVtblFor};

#[com_object(persist=false, interfaces(IWidget), ownership=exclusive)]
/// Paint one layer using a typed buffer without retaining device access.
struct Widget {
    /// Typed vertex storage created by the application for this widget.
    points: TypedGpuBuffer<Point>,
    /// Packed color for the current layer.
    color: u32,
}
impl IWidget for Widget {
    fn paint(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>, mut view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let root = encoder.view_info(view.as_com_mut()).into_result()?.root;
            self.points.upload(
                encoder.as_com_mut(),
                0,
                &[Point {
                    x: root.width as f32,
                    y: root.height as f32,
                }],
            )?;
            encoder.clear_color(view.as_com_mut(), self.color).into_result()?;
            encoder.end_view(view).into_result()
        })
    }
}

#[com_object(persist=false,interfaces(ICompositor),ownership=exclusive)]
/// A layer compositor receives separate setup and paint calls.
struct Compositor {
    /// The application keeps the group's exclusive controller.
    resources: ComArc<IRenderResourcesAbi>,
    /// Only a fully prepared atlas can replace the previous one.
    atlas: Option<ComBox<IGpuTextureAbi>>,
}
impl ICompositor for Compositor {
    fn prepare(&mut self, mut host: ComMut<'_, IRenderHostAbi>, atlas: ComRef<'_, ITextureAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            host.maintain().map_err(|err| err.status)?;
            let image = host.import_texture(self.resources.as_com_ref(), atlas).map_err(|err| err.status)?;
            host.prepare_texture(self.resources.as_com_ref(), image.as_com_ref())
                .map_err(|err| err.status)?;
            self.atlas = Some(image);
            Ok(())
        })
    }
    fn paint(
        &mut self,
        mut encoder: ComMut<'_, IRenderEncoderAbi>,
        mut frame: ComMut<'_, IRenderRecordingFrameAbi>,
        root: RenderViewRoot,
        mut widget: ComMut<'_, IWidgetAbi>,
    ) -> ComResult<ComBox<IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.atlas.as_ref().ok_or(RENDER_E_STATE)?;
            let mut view = encoder.begin_view(frame.as_com_mut(), root, self.resources.as_com_ref()).into_result()?;
            widget.paint(encoder.as_com_mut(), view.as_com_mut()).into_result()?;
            encoder.take_block(frame).into_result()
        })
    }
}

#[com_object(persist = false, interfaces(IRenderStream))]
/// Owned by the application for exactly one synchronous submission.
struct Layers {
    /// Whole background followed by the right half.
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
}
impl IRenderStream for Layers {
    fn view(&self, invocation: u64, block: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if invocation != 1 {
            return ComResult::Err(RENDER_E_STATE);
        }
        self.blocks.get(block as usize).map(|b| b.as_com_ref()).ok_or(NC_E_INVALID_ARG).into()
    }
}

#[com_object(persist=false,interfaces(IWidget),ownership=exclusive)]
/// A widget cannot escape its root. Its invalid pop rejects this frame.
struct InvalidWidget {}
impl IWidget for InvalidWidget {
    fn paint(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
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
    let window = &mut native.window;
    let size = window.device().into_result().unwrap().synchronize_size().into_result().unwrap();
    let target = window
        .device()
        .into_result()
        .unwrap()
        .create_surface(RenderSurfaceDesc::Framebuffer)
        .into_result()
        .unwrap();
    let group = window
        .device()
        .into_result()
        .unwrap()
        .create_group(
            Default::default(),
            target.as_com_ref(),
            RenderGroupPermissions {
                write_resources: true,
                import_images: true,
                color_slots: 1,
                clear_color: true,
                ..RenderGroupPermissions::none()
            },
        )
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    let mut compositor = ComBox::<ICompositorAbi>::new(Compositor {
        resources: resources.clone(),
        atlas: None,
    });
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
    // recording must succeed with the same compositor, group and window.
    {
        let mut frame = window.device().into_result().unwrap().begin_frame().into_result().unwrap();
        let mut bad = ComBox::<IWidgetAbi>::new(InvalidWidget {});
        let rect = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let root = RenderViewRoot { local: rect, target: rect };
        let failure = compositor
            .paint(window.encoder().into_result().unwrap(), frame.as_com_mut(), root, bad.as_com_mut())
            .into_result()
            .err();
        assert_eq!(failure, Some(NC_E_INVALID_ARG));
        assert_eq!(
            window.device().into_result().unwrap().view_state(frame.as_com_mut()).into_result().unwrap(),
            RenderViewState::Rejected
        );
        window.device().into_result().unwrap().abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
    let factory = TypedGpuBufferFactory::new(resources);
    let mut frame = window.device().into_result().unwrap().begin_frame().into_result().unwrap();
    let mut encoder = window.encoder().into_result().unwrap();
    let mut blocks = Vec::new();
    for (x, color) in [(0, 0xff0000ff), (size.width / 2, 0xffff0000)] {
        let points = factory
            .create_dynamic(encoder.as_com_mut(), TypedGpuBufferDesc::Vertex { element_count: 1 })
            .unwrap();
        let mut widget = ComBox::<IWidgetAbi>::new(Widget { points, color });
        let target = Rect {
            x,
            y: 0,
            width: size.width - x,
            height: size.height,
        };
        let root = RenderViewRoot { local: Rect { x: 0, ..target }, target };
        blocks.push(
            compositor
                .paint(encoder.as_com_mut(), frame.as_com_mut(), root, widget.as_com_mut())
                .into_result()
                .unwrap(),
        );
    }
    encoder.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop((compositor, frame));
    let stream = ComArc::<IRenderStreamAbi>::new(Layers { blocks });
    window
        .device()
        .into_result()
        .unwrap()
        .render_window(
            RenderInfo {
                size,
                clear: 0xff000000,
                invocation: 1,
                block_count: 2,
            },
            stream.as_com_ref(),
        )
        .unwrap();
    let pixels = native.probe.pixels(window.device().into_result().unwrap()).unwrap();
    assert_eq!(pixels.len(), (size.width * size.height * 4) as usize);
    for row in pixels.chunks_exact(size.width as usize * 4) {
        assert_eq!(&row[..4], &[255, 0, 0, 255]);
        assert_eq!(&row[row.len() - 4..], &[0, 0, 255, 255]);
    }
}
