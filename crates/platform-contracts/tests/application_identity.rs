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
        "10e0c3e32c89a1d7c4eaf324ad162a5214afc5bb756a2504a89d19a479cfa599",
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
        "077bb3ccb7dabb6c1f13f393850d217bbb8e7a1f8b3d2e5a08b1b0dc4530f68a",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "549e0412c9124f48af35e808d3b640f8ee6ff0d55cf09b115bc809f6039397d4",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "afb1cc851fd041b5cd75ecc20a30a5beee6211965fb1c22e3ff4ff4a92719a54",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "fc792fb898a266aef05cae960718cad7aef7a4d0d901ee076c4679b629d244d2",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "03a1af9e8cf3e73af43482a4c8af9dc26c4ad5f41af3b7ad736c944ac6660d37",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "db1180fb0b811a232c07097534cbe1d2c71f61ed3d6c2eae2cda63d751cbf018",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "56c966dedd3269c7e57a35246cd0300bb65750ff69ffa7ce875d19f03c727231",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "883822d8cc375c1701edcc674a4372f1f1e34045b758f36822663d1d5f5c6cc9",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "bc99df397ebe6379bbd09890e03d3bb305432ac950f041b5fe55063531cbd853",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "b5518e7bd4dedd5328a12fb241bb8d0078ff23abb458b9f41fcdb8ebdb828acc",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "42ba15bae7a5736000709594d7095b3772c0f8a497181eb5f0779a73c2e2dbd9",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "b95c1c678adddb6b02bd8019246a6bdc1d200667799473930ecfd0ab9c1a1593",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "cf791d26aa5c0cf012983ba0e683549a00aa559d6e66f4d9f56e85471d1b344e",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "83cd1fa73311e00007bbed31689b144dc69b38ce37a4b57f48c4893c98478057",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "3922e47fa311b61a6d748a27a162533074fa868e6cb565d6359729f8d43a9cc9",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "8d20efee9236b40c7563f25fa8da2136a15ae55eecbb8adfe8fe328c809653bd",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "0cacd2e2a8f83888f4c826a947c9118867523c88c4ca42276ac8bb5326c1a37e",
    );
}
