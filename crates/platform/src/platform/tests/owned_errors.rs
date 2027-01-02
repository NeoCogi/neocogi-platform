//! Real native failures keep their explanations across unrelated work and final device release.
use super::*;

/// A rejected image and a stale window retain separate diagnostics, and success
/// reports retain no device/window. Run against each selected native backend.
#[test]
#[ignore = "requires a native SDL display; Glow permits SDL_VIDEODRIVER=offscreen"]
fn native_operation_errors_and_success_reports_outlive_their_device() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut native = platform.window("owned native errors", SIZE).unwrap();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut native.device) };
    let mut application = native.publish().unwrap();
    let window = application.take_initial_window().into_result().unwrap();
    let mut device = application.device().into_result().unwrap();
    // Four million bytes fit the shared byte cap. The device's dimension
    // check rejects the width before the backend attempts an allocation.
    let failure = device.create_image(Size { width: 1_000_000, height: 1 }, InitialGpuData::None).unwrap_err();
    assert_eq!(failure.status, neocogi_com_sdk::NC_E_OUT_OF_RANGE);
    assert!(failure.message.contains("create native texture"));
    assert!(failure.message.ends_with(&failure.status.to_string()));
    let text = failure.message.clone();
    drop(device.create_image(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap());
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
    let drawable = window.surface().into_result().unwrap();
    let other = device
        .render_window(
            drawable.as_com_ref(),
            RenderInfo {
                size: Size { width: 1, height: 1 },
                ..info()
            },
            empty.as_com_ref(),
        )
        .unwrap_err();
    assert_eq!(other.status, RENDER_E_WINDOW_RETRY);
    assert!(other.message.contains("drawable size"));
    let success = device.maintain_result().into_result().unwrap();
    let later_success = device.maintain_result().into_result().unwrap();
    assert_eq!(success.as_raw().object, later_success.as_raw().object);
    drop((window, application, platform));
    assert!(!probe.is_alive(), "success reports must not retain the device");
    check_outcome(&success, "maintain").unwrap();
    check_outcome(&later_success, "maintain").unwrap();
    assert_eq!(failure.message, text);
    assert!(other.message.contains("drawable size"));
}
