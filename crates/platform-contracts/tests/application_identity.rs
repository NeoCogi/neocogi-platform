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
        "82eb124366ecd6a19f03191742e214b08f7dbed8a84c7b086e5066b4b8569ee6",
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
        "6dcc2c9360bada2049087cfc5d1cabde14b28bd94d355d0e4ca6d2e08f7e359f",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "8f0ac6025184b65c58d6d148fb0d76c8f2b9f543f4e06abfde3d2d4597d2cb5b",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "2bf7d61348d6bcdd55eea03bd84eeb99313acaee3e1f953e85a9f54014a2b503",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "7e617cbead101584dd3dc68317970e23ea45fdeb066c8873c1a0797b36c63337",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "2f35fc1b3ea753194e068371a344b406a3c6a0fec3d49ced43a2917d39df025a",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "34c61aba650310a58bd4c5d57ce5ef0d31dd3b1e5ee52912c3ac822a5aade4fb",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "ca7840c4ecf73d756fe25434093d491d5729d3b87c7b5d781456bd4700ad374a",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "399a585c2ec4867390f63ffcad65faf88ee17c02d3bb5bf4d8af4b7737b136f3",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "d8ba655d222e645819ef740385cd40b7bfe690a99b7755a2fe318e05942b2734",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "255734fc4eb2bc12ec9ba468d01e3a2a1b5ba4dbf0586bed6a32bec2c2475952",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "df9ee08d16633c817a87493339f755037c613c559e7478e4a40b18eefd900064",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "03d2c6928022fba75e7cfe8620bb93d0d0d96140a670ddca37d00a9b781932fe",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "f33bd7bc00b737dd8262e555c624794228f9824d977889b6de324b3819e14626",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "f28bcc12f398681e958880e02b68578fdc7c5f7e3553288e704198b59771c22f",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "68ce78b598095cd969e98eb17dbd8ab1e96d0e775d94839cefcf0ba71239d2bc",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "af6a74ad78dbef90f96256263e49cf039f299b3dfb8be24e07054957fe123c41",
    );
}
