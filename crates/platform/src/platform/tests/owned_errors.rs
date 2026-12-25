//! Real native failures keep their explanations across unrelated work and final device release.
use super::*;

/// A failed native allocation returns text from that allocation, and success
/// reports retain no device/window. Run against each selected native backend.
#[test]
#[ignore = "requires a native SDL display; Glow permits SDL_VIDEODRIVER=offscreen"]
fn native_operation_errors_and_success_reports_outlive_their_device() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let (native, mut device) = platform.window("owned native errors", SIZE).unwrap();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut device) };
    let window: ComArc<IPlatformWindowAbi> = ComArc::new(native);
    // Four million bytes fit the shared 64 MiB image cap, but the width exceeds
    // the tested native devices' maximum texture dimension. The backend supplies
    // the concrete reason, rather than a generic logical admission error.
    let failure = device.create_texture(Size { width: 1_000_000, height: 1 }, InitialGpuData::None).unwrap_err();
    assert_eq!(failure.status, RENDER_E_BACKEND);
    assert!(failure.message.contains("create native texture"));
    assert!(!failure.message.ends_with(&RENDER_E_BACKEND.to_string()));
    let text = failure.message.clone();
    drop(device.create_texture(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap());
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
    let other = device
        .render_window(
            RenderInfo {
                size: Size { width: 1, height: 1 },
                ..info()
            },
            empty.as_com_ref(),
        )
        .unwrap_err();
    assert_eq!(other.status, NC_E_INVALID_ARG);
    assert!(other.message.contains("drawable size"));
    let success = device.maintain_result().into_result().unwrap();
    let later_success = device.maintain_result().into_result().unwrap();
    assert_eq!(success.as_raw().object, later_success.as_raw().object);
    drop((device, window, platform));
    assert!(!probe.is_alive(), "success reports must not retain the device");
    check_outcome(&success, "maintain").unwrap();
    check_outcome(&later_success, "maintain").unwrap();
    assert_eq!(failure.message, text);
    assert!(other.message.contains("drawable size"));
}
