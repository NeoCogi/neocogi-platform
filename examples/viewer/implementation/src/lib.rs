//! Scene presentation service independent of file formats and backend selection.
#![deny(missing_docs)]
mod camera;
mod environment;
mod material;
mod scene;
mod shaders;
include!("presentation.rs");

use neocogi_com_sdk::{ComRef, INcStringAbi, NC_E_INVALID_ARG, NC_E_LOAD_FAILED, NcString, RuntimeHandle};
use neocogi_viewer_contracts::abi::{IViewer, IViewerAbi, IViewerSession, IViewerSessionAbi, ISceneAbi, IViewerVtblFor, IViewerSessionVtblFor};

/// A stateless root can prepare many independent views.
#[neocogi_com_sdk::plugin(name = "neocogi.examples.viewer")]
fn acquire_root(_runtime: RuntimeHandle) -> Result<ComArc<IViewerAbi>, NcStatus> {
    ComArc::try_new(Viewer)
}

#[com_object(persist = false, interfaces(IViewer))]
/// No window, CLI, format or scene state is shared across preparations.
struct Viewer;

impl IViewer for Viewer {
    fn prepare(&self, scene: ComRef<'_, ISceneAbi>) -> ComResult<ComBox<IViewerSessionAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let snapshot = Scene::snapshot(scene)?;
            ComBox::try_new(Session {
                state: SessionState::Ready(Box::new(snapshot)),
            })
        })
    }
}

/// Once a run starts, success and failure both release all CPU and GPU resources.
enum SessionState {
    /// Typed upload data awaiting a single presentation.
    Ready(Box<Scene>),
    /// Only the operation's diagnostic survives presentation.
    Closed(String),
}

#[com_object(persist = false, interfaces(IViewerSession), ownership = exclusive)]
/// A session serializes access to its own display loop through exclusive ownership.
struct Session {
    /// Transitions once, before making any callbacks into Platform.
    state: SessionState,
}

/// Accept a complete UTF-8 string without embedded terminators.
fn text<'a>(value: &'a NcCopyFromBufferOffset<'_, u8>, field: &'static str) -> Result<&'a str, RunError> {
    if value.offset() != 0 || value.as_slice().is_empty() || value.as_slice().contains(&0) {
        return Err(RunError {
            status: NC_E_INVALID_ARG,
            reason: format!("{field} requires nonempty UTF-8 at offset zero without embedded NUL"),
        });
    }
    std::str::from_utf8(value.as_slice()).map_err(|_| RunError {
        status: NC_E_INVALID_ARG,
        reason: format!("{field} requires nonempty UTF-8 at offset zero without embedded NUL"),
    })
}

/// First-attempt failure preserved independently of both scene and Platform.
struct RunError {
    /// Argument errors are distinct from presentation failures.
    status: NcStatus,
    /// Bounded when the one-shot result is committed.
    reason: String,
}

/// Validate every caller-controlled value before touching Platform.
fn arguments<'a>(
    title: &'a NcCopyFromBufferOffset<'_, u8>,
    environment: &'a NcCopyFromBufferOffset<'_, u8>,
    options: ViewerOptions,
) -> Result<(&'a str, &'a std::path::Path), RunError> {
    let title = text(title, "title")?;
    let environment = text(environment, "environment")?;
    if !options.exposure.is_finite() || options.exposure <= 0.0 || matches!(options.playback, Playback::Fixed(t) if !t.is_finite() || t < 0.) {
        return Err(RunError {
            status: NC_E_INVALID_ARG,
            reason: "viewer options require positive finite exposure and finite nonnegative time".into(),
        });
    }
    Ok((title, std::path::Path::new(environment)))
}

impl IViewerSession for Session {
    fn run(
        &mut self,
        platform: ComRef<'_, PlatformAbi>,
        title: NcCopyFromBufferOffset<'_, u8>,
        environment: NcCopyFromBufferOffset<'_, u8>,
        options: ViewerOptions,
    ) -> ComResult<u64, NcStatus> {
        ComResult::from_fn(|| {
            let scene = match std::mem::replace(&mut self.state, SessionState::Closed(String::new())) {
                SessionState::Ready(scene) => scene,
                closed @ SessionState::Closed(_) => {
                    self.state = closed;
                    return Err(NC_E_INVALID_ARG);
                }
            };
            let outcome = arguments(&title, &environment, options).and_then(|(title, environment)| {
                present(*scene, platform, title, environment, options).map_err(|reason| RunError { status: NC_E_LOAD_FAILED, reason })
            });
            match outcome {
                Ok(frames) => {
                    self.state = SessionState::Closed(String::new());
                    Ok(frames)
                }
                Err(error) => {
                    self.state = SessionState::Closed(neocogi_scene_contracts::failure(error.reason));
                    Err(error.status)
                }
            }
        })
    }

    fn diagnostic(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        let message = match &self.state {
            SessionState::Ready(_) => "",
            SessionState::Closed(message) => message.as_str(),
        };
        ComResult::Ok(NcString::from_utf8_str(message))
    }
}
