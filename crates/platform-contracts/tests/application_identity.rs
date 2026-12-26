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
        "a8b2093c51246d9b235fb43ece6973de99f646d50a3a2456ad04a1e2e603d20d",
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
        "b88bf8ef1a96f2229b094c17089a6637f75fb298784e8361d10d3dbcb906ed15",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "6b23fe806a2df312b7f723c71d021ff45e92e929598df33074af1862239f4631",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "fdfc47b88e1678129dfe787edad9088e541f89e0f49bd5b4055de3e835ac62f8",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "1a609bf43b7d982fbc3cb7120518fd1b0a14c83a273d834a9632462441f28acf",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "fd212ac04f918b90f1cf39ba027c22bc4e562cfe6a4eed1930dd6e85218be84e",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "4c28b843175d492b608006a6a9b0705d9daae9b8bf88295f9d7c5cbf06b65a64",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "2a6fede1f73830091b06c8ba337578fbecaa3d57ada4abcaad87b3a419da3583",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "98134700c47410a5a73cf965fb8b67e4962030338226077f71235d4a95f757c8",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "cfe928a63086ff53fb92e5cdab09c5ed908dd50e013e2387b79c55e232d102b3",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "9c50eeb75759d616d96c01dd65bd06a635e2f561bc7779cc5474fe6f279f15fe",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "08a873d3d6cf35909cf7f29c35fdf851f3da843ae4acfae5d6b605f284d68147",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "34d921bc45bf0265cc989720da13a7d98c439be3db791ce9e5767776b300a007",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "fc3e841d543996ebce45cfa3f113dff98ef9e1a7015b1e28b32fe30ec82a213a",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "c2314d4ab54972dda093b3d1f434a64ec297b45999d4f70e6a7cf37936cd62e1",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "c72602f3a5dc35aef3b0922bfe7b5361d756e00bb569693743e6cd171d52d63b",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "7768016640b7a5ae7889679f38524560c4f48fb4c82e7b4178067591a9d8873d",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "8c3d4a1bb6294640275f1d003821a94a59e77634fc28c6493e88cce133124767",
    );
}
