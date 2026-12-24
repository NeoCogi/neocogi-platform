//! A synchronous, one-use authorization for the private backend call.
//! Raw drawable import must never be reachable through a generic safe
//! COM projection supplied with an arbitrary compiler or drawable.
use super::*;
use crate::gpu::attachment::OpenError;

/// Empty outside the single generated call. The backend consumes its
/// authorization before invoking a provider, so nested opens are independent.
/// There is one slot per selected factory, never a process-wide registry.
#[derive(Clone, Default)]
pub(in crate::platform) struct Gate(std::rc::Rc<Cell<Option<Permit>>>);

/// Neither key escapes the strong owners held by Services::open. This
/// record contains no native addresses and does not retain a compiler.
struct Permit {
    /// Exact profiled compiler for this request.
    compiler: usize,
    /// Trusted physical generation acquired by the host.
    drawable: usize,
    /// WebGL is statically linked. Keep the real DOM reference on the
    /// Wasm side instead of manufacturing an address from a JS handle.
    #[cfg(target_arch = "wasm32")]
    canvas: web_sys::HtmlCanvasElement,
    /// Native tests observe the actual driver. The static WebGL host
    /// also needs its exact context for event-time size observation.
    #[cfg(any(test, feature = "test-support", target_arch = "wasm32"))]
    observed: Rc<Cell<Weak<Device>>>,
}

/// Clear unused authorization if argument encoding or the call itself fails.
struct Pending<'a> {
    /// Authorization slot cleared even on a failed call.
    gate: &'a Gate,
}
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        drop(self.gate.0.take());
    }
}

/// This pair is always constructed from the same checked writer projection.
pub(in crate::platform) struct Services {
    /// Private factory, retained across acquisition and setup.
    backend: ComArc<IRenderBackendAbi>,
    /// Fixed before asking the host for any native resources.
    compiler: ComArc<ShaderCompilerAbi>,
    /// Shared only with this backend and the root that selected it.
    gate: Gate,
}

/// A successful transfer carries the independent rendering projections.
pub(in crate::platform) struct Opened {
    /// All required identities were verified before input registration.
    pub(in crate::platform) attached: Attached,
    /// Short-lived typed access for the static DOM adapter or native tests.
    #[cfg(any(test, feature = "test-support", target_arch = "wasm32"))]
    pub(in crate::platform) device: Rc<Device>,
}

impl Selection {
    /// Query the factory through the verified writer, keeping the compiler
    /// paired with precisely that allocation until open_result returns.
    pub(in crate::platform) fn services(&self) -> Result<Services, NcStatus> {
        let (writer, gate) = self.writer()?;
        let backend = writer.query::<IRenderBackendAbi>()?;
        if identity(&backend) != identity(&writer) {
            return Err(NC_E_INVALID_ARG);
        }
        let compiler = ComArc::try_new(CompilerObject::bind(profile().writer.target, writer)?)?;
        Ok(Services { backend, compiler, gate })
    }
}

impl Services {
    /// Consume exactly one reservation. The source and exclusive report
    /// are not retained by the endpoint.
    ///
    /// # Safety
    /// Each successful acquisition must satisfy the native contract of open.
    #[cfg(not(target_arch = "wasm32"))]
    pub(in crate::platform) unsafe fn acquire(&self, source: ComRef<'_, IDrawableSourceAbi>) -> Result<Opened, OpenError> {
        let mut report = source.acquire_result(profile().drawable).into_result()?;
        OpenError::check(&report, "acquire drawable")?;
        let drawable = report.take_drawable().into_result()?;
        drop(report);
        // SAFETY: the trusted source transferred its matching generation.
        unsafe { self.open(&drawable) }
    }

    /// Authorize exactly one synchronous open. Never hold a mutable
    /// borrow across the vtable call or while inspecting the outcome.
    ///
    /// # Safety
    /// The supplied drawable is a dedicated, trusted generation with
    /// owner-thread lifetime, valid native pairs or a complete GLES
    /// dispatch. The static canvas must be the drawable's own element.
    pub(in crate::platform) unsafe fn open(
        &self,
        drawable: &ComArc<IDrawableAbi>,
        #[cfg(target_arch = "wasm32")] canvas: &web_sys::HtmlCanvasElement,
    ) -> Result<Opened, OpenError> {
        #[cfg(any(test, feature = "test-support", target_arch = "wasm32"))]
        let observed: Rc<Cell<Weak<Device>>> = Rc::default();
        let permit = Permit {
            compiler: identity(&self.compiler),
            drawable: identity(drawable),
            #[cfg(target_arch = "wasm32")]
            canvas: canvas.clone(),
            #[cfg(any(test, feature = "test-support", target_arch = "wasm32"))]
            observed: observed.clone(),
        };
        self.gate.0.set(Some(permit));
        let pending = Pending { gate: &self.gate };
        let report = self
            .backend
            .open_result(SharedBorrow::from_arc(drawable), SharedBorrow::from_arc(&self.compiler))
            .into_result();
        drop(pending);
        let mut report = report?;
        OpenError::check(&report, "open renderer")?;
        let endpoint = report.take_endpoint().into_result()?;
        let attached = Attached::bind(endpoint)?;
        Ok(Opened {
            attached,
            #[cfg(any(test, feature = "test-support", target_arch = "wasm32"))]
            device: observed.take().upgrade().ok_or(RENDER_E_EXPIRED)?,
        })
    }
}

impl Gate {
    /// Reject independent calls and substituted slots before touching
    /// native memory. A failed initial pixel size or retain call has no report.
    pub(super) fn open(
        &self,
        drawable: SharedBorrow<'_, IDrawableAbi>,
        compiler: SharedBorrow<'_, ShaderCompilerAbi>,
    ) -> Result<ComBox<IRenderEndpointResultAbi>, NcStatus> {
        let permit = self.0.take().ok_or(NC_E_INVALID_ARG)?;
        if permit.compiler != compiler.allocation_key().as_ptr() as usize || permit.drawable != drawable.allocation_key().as_ptr() as usize {
            return Err(NC_E_INVALID_ARG);
        }
        let compiler = compiler.try_retain()?;
        let drawable = drawable.try_retain()?;
        #[cfg(not(target_arch = "wasm32"))]
        let actual = drawable.pixel_size().into_result()?;
        #[cfg(not(target_arch = "wasm32"))]
        // SAFETY: the one-shot permit checked both retained arguments,
        // whose live owners span the entire private call.
        let gpu = unsafe { endpoint::execute::Gpu::open(drawable, profile().drawable, actual) };
        #[cfg(target_arch = "wasm32")]
        let gpu = endpoint::execute::Gpu::from_canvas(permit.canvas, Some(drawable)).map_err(OpenError::from);
        let gpu = match gpu {
            Ok(gpu) => gpu,
            Err(error) => return render_endpoint_result(Err(error.report()?)),
        };
        let device = endpoint::assemble(gpu, profile().writer.target, compiler)?;
        #[cfg(any(test, feature = "test-support", target_arch = "wasm32"))]
        permit.observed.set(Rc::downgrade(&device));
        render_endpoint_result(Ok(endpoint::export(device)?))
    }
}

/// Native generation tests call the real backend vtable, including
/// invalid argument combinations that safe clients cannot construct.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use neocogi_com_sdk::NC_E_DROPPED;

    /// No native projection. Only rejection or getter failure is legal.
    #[com_object(persist = false, interfaces(IDrawable))]
    struct Stub {
        /// Count attempted reads, including those returning a transport error.
        calls: Rc<Cell<usize>>,
        /// A suspended size or failed getter.
        size: Result<Size, NcStatus>,
    }
    impl IDrawable for Stub {
        fn pixel_size(&self) -> ComResult<Size, NcStatus> {
            self.calls.set(self.calls.get() + 1);
            self.size.into()
        }
    }

    /// Cross the generated boundary with a suspended or unreadable target.
    #[test]
    fn substitutions_consume_permission_before_any_drawable_calls() {
        let services = Selection::Direct.services().unwrap();
        let foreign = Selection::Direct.compiler().unwrap();
        let calls = Rc::new(Cell::new(0));
        let stub = |size| ComArc::new(Stub { calls: calls.clone(), size });
        let first: ComArc<IDrawableAbi> = stub(Ok(Size { width: 0, height: 12 }));
        let other = stub(Err(NC_E_DROPPED));
        let open = |drawable: &ComArc<IDrawableAbi>, compiler: &ComArc<ShaderCompilerAbi>| {
            services
                .backend
                .open_result(SharedBorrow::from_arc(drawable), SharedBorrow::from_arc(compiler))
                .into_result()
        };
        let arm = |drawable: &ComArc<IDrawableAbi>| {
            services.gate.0.set(Some(Permit {
                drawable: identity(drawable),
                compiler: identity(&services.compiler),
                observed: Rc::default(),
            }))
        };
        let compiler = &services.compiler;
        assert_eq!(open(&first, compiler).err(), Some(NC_E_INVALID_ARG));
        for (d, c) in [(&other, compiler), (&first, &foreign)] {
            arm(&first);
            assert_eq!(open(d, c).err(), Some(NC_E_INVALID_ARG));
            assert_eq!(open(&first, compiler).err(), Some(NC_E_INVALID_ARG));
        }
        assert_eq!(calls.get(), 0);
        arm(&other);
        assert_eq!(open(&other, compiler).err(), Some(NC_E_DROPPED));
        arm(&first);
        let mut report = open(&first, compiler).unwrap();
        for _ in 0..2 {
            assert_eq!(report.status().into_result().unwrap(), PLATFORM_E_BACKEND.code());
            assert_eq!(report.take_endpoint().into_result().err(), Some(PLATFORM_E_BACKEND));
        }
        assert_eq!(calls.get(), 2);
    }

    /// Both consuming and abandoning a success release the exact device
    /// after its last projection, independently of the root and compiler.
    #[test]
    #[ignore = "requires a native renderer"]
    fn ready_endpoint_has_one_owner_and_registered_activation_opens() {
        let _session = crate::platform::tests::native_session();
        let size = Size { width: 48, height: 48 };
        let root = activate().unwrap();
        let first = root.create_window(NcCopyFromBufferOffset::new(0, b"registered"), size).unwrap();
        drop(root);
        assert!(first.size().into_result().unwrap().width > 0);
        drop(first);
        let sdl = sdl2::init().unwrap();
        let video = sdl.video().unwrap();
        for take in [true, false] {
            let window = window::sdl::create(&video, "endpoint", size, profile().drawable).unwrap();
            #[cfg(feature = "glow")]
            let drawable = window::sdl::gles::drawable(&window).unwrap();
            #[cfg(not(feature = "glow"))]
            let drawable = window::sdl::native::drawable(&window).unwrap();
            let services = Selection::Direct.services().unwrap();
            let observed: Rc<Cell<Weak<Device>>> = Rc::default();
            services.gate.0.set(Some(Permit {
                compiler: identity(&services.compiler),
                drawable: identity(&drawable),
                observed: observed.clone(),
            }));
            let mut report = services
                .backend
                .open_result(SharedBorrow::from_arc(&drawable), SharedBorrow::from_arc(&services.compiler))
                .into_result()
                .unwrap();
            drop((services, drawable, window));
            let device = observed.take();
            assert!(device.upgrade().is_some());
            if take {
                let endpoint = report.take_endpoint().into_result().unwrap();
                assert_eq!(report.take_endpoint().into_result().err(), Some(RENDER_E_STATE));
                drop(report);
                assert!(device.upgrade().is_some());
                drop(endpoint);
            } else {
                drop(report);
            }
            assert!(device.upgrade().is_none());
        }
    }
}
