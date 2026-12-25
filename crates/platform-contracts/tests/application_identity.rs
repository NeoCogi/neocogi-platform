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
        "d035c7748adb63937041a7abb437f5c270715c76b78f5daa1ed9578b8670673f",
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
        "b89838e728d671e5bdfe6723375ab2dd6f9444746a4609ce00cf36f724096c04",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "fc46efd2484d9dcbb0f8639626586905be57ade00fc071333a57de3d8724e8d9",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "879a0b552c757a719fcb69fe62aa0a7fb51c3cbeca45f4cda159e0c023a62d4a",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "908c9d6802630b3412f9367405edef49ffdd620ffc8f1c6d225f45aa446fbfad",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "331d91be680361045bb41349350c9f622417798ce4047a9a7a8b32a2835e1ee0",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "cfac1b50f25ba1ac638d1eeca493714c6047efa418d16cf36805111657e12d1e",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "c613de9f369d657d69cfc4725be25aaa1d57181cd9d2096af01833541352be2e",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "105968936a19661a28b044f21c36b3776284061f3e0270f64519d4cc6c0873fa",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "aa47e5e873b3ce16d819a16a21d9064fd6b17f03c1b8a3d3e2d352fc0c85e388",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "c84f82822ed1a6794901e11c0b158dcc17faedb26802332c1c128de589db0fd6",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "d9523e7248334a146c007f496b71be33571b7f5eb188def5cd5df3f7fd0eee98",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "fb890b2eea5e8b2f830371c001949d6ca9a40f07d5002447971156017e93e5e1",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "ff1da823b7393811ce37b3e6bb7e84c0ac498cea4cfe83feed977f156eb01d93",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "962623352fbdf8badefac256b11e1a3720c8c51e88c40df393a944b8b4e1e74f",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "a1e017ee51483a0773f63f5ce145e12853e2347322576c53dec346e6b76af904",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "1714ac7db8a581dcefb77c84722609e323d278ef79b0ce7475097ea3e4869a78",
    );
}
