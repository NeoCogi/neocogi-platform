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
        "153215a5d2990331a9eced8c93e21e703fa6ae958f21a63ee32b83e67e358dff",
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
        "a1150593d20f5c3da7de48b7a1d67ea31d6af6991e3ceac0c213d89e5a9ca6a5",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "86d970c4e3fbfb7b2e3fcc208aab349cee2d582a7afb663abaff11de57cbe902",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "c444c7b7c2c4800c9a350e65ad54e1b4da0b975bbd43faf6a7fe75cd17293878",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "d1441897c9460b39ad09326eec654471c40e1a58c1251fa6a598b9303871184c",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "d7d15c8a9b2f79cfd718dd72fcf595bf4b6fd08c5e8d743246d1784b46c9dfab",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "805b053c565afa29ab5f1036b0d47cd10f7fdb2ff1ccf0601b2131d4d7559643",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "daca11f0e39df6af63d041903d709703969722ffa0ea15a12571a75c37493d3a",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "d280c7cb004009b1a00f99b6ddb2e5b358253781f643fa2c0c0bd28bcc6d1b63",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "3b3852a91030b9a9ebe79058c0e26da67116d5d76613ad628c035cc1408915cf",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "3150b2b6bfaad89b7d33b277a24aae7245452ed8dd724c6a1e44b91c8ab3175a",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "79d301db957cee0d6b3ffbb627965c0d177a0f60e66f78c87cb95cddb24d7a9a",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "edbf27e426d8f863096188f6223c54a0c215593f7bf2f3e6eb333800b221c106",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "341b7be3c456ebff40f2367fd7cfd91c3e97fa27e577ea0d7e7ab65e2163283c",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "37b72d46250ceb8e860dee7580440803004c986a3939f5fb2a9eee026901b60a",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "a3363616dea5f8cbcddc3106760c7d70175b73477c85517b1f986a37588f673a",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "db9a68bd12d12b3100bc25c288bba99d8171e57bd340975c00f75c828e809fcf",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "b41b7574a680f390a493ca425c9ddf5c95b3f19e46a30954b60c8c26e3c23f31",
    );
}
