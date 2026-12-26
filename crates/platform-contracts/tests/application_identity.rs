//! Device ownership contracts with NCIDL 0.5.0-alpha.1.
//! Regenerating both caller and provider alone would hide coordinated ABI drift.
use neocogi_com_sdk::{ComInterface, NcGuid};
use neocogi_platform_contracts::{
    audio,
    render::{abi, platform, backend::abi as backend, platform::assembly},
};

/// Compare canonical UUID bytes and the full signature with the original bindings.
fn check(id: NcGuid, digest: &[u8; 32], uuid: &str, expected: &str) {
    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        let mut text = String::new();
        for b in bytes {
            write!(text, "{b:02x}").unwrap();
        }
        text
    }
    assert_eq!(hex(&id.to_uuid_bytes()), uuid);
    assert_eq!(hex(digest), expected);
}

/// Both signatures and identities are required for successful QueryInterface.
fn interface<T: ComInterface>(uuid: &str, expected: &str) {
    let id = T::INTERFACE_ID;
    // SAFETY: these generated implementations reference immutable static signature bytes.
    check(id.iid, unsafe { id.abi_signature.as_digest() }.unwrap(), uuid, expected);
}

/// Pin both ends of each device transfer and the unchanged audio contracts.
#[test]
fn existing_application_contracts() {
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "d10ed9df0cb296ad2b78c898e44c21fbcdca9d4e9e7e103053cfb45ea8f3a4c7",
    );
    check(
        audio::MODULE_ID,
        &audio::ABI_FINGERPRINT,
        "585e67671fe55f4a93fbbe623e40986b",
        "9a86fede2c6d83568b5c06fd861b64e5bf7ebc34f0f0a69b0a7ea7a0b8dc59b5",
    );
    check(
        platform::MODULE_ID,
        &platform::ABI_FINGERPRINT,
        "92a49c6ccdb35ecb9bcefebb67718804",
        "bf19972b9cf40fbad6fd1acd0054c6c84d282283316260d2be4b3c1b61a3c52b",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "1730dbbd8e6486e73bcceb3c6e3d61891783074e7aca3bf130fbbdaf24c81f10",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "c4fa531b9ad36102aafabd673182a1b8f56d5175cf952ddfa439400d8d4c60ab",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "8b6d10491f102c5250d5ba9cca082b17c3401925caa180afa4045f083f7a94f5",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "eced83991cf8cdc59e079f54930e1c69753e78ddcffad13f9b2684a1d9cc995e",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "d1148c3622b9102db506215da8810137d4f76fe05e878dfab5763677d0b3096a",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "1aad0dd50f3af4699e9f8aa3f315840404fc549c7f40970511915e6354d6fb8c",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "01a83acc5775b69a18ef9d5443fbda048d04a3628c9dfb1760dc0834e143c521",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "42d6c42b6a339bec05feb9bdaa560a887141897c57b0f543b9e2dc3ee331f1b6",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "4f2d1fdf4a64f539af398bf3360032508348758d4643f17a76819805feede8d2",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "0671bedff6ebabd2748d3ef8108502433ce21d20825cc10b691bedbc896802d7",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "7e3b4454187f48b0a95de3ac7f1ba3094b0a0fa6bf0157feac66fe9fae151ebe",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "e310214e67e72c7739a1cfd6aa520902a18da048c52cd6eb1affe7f9e4b0813f",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "99877a06c6e7afda428c5641c038078b098662589626d9999b33593307b18bac",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "b699d28bc2073b62aba6c03021b51faf17edfcb9e84611e9283f9a7a4dab0699",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "5b86ed7db79db968819dc67a92280bec27ecef7ed6043165176a423144714149",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "85eba48f6e23858b7aa1b3541c701c6bcf34d8949e8d57830ee97b31a3454c12",
    );
}
