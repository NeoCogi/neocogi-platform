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
        "189d44b1a62477ef52a0d1283adf2c045c41d40742810eaa99d4777f507cdb30",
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
        "2ebcc160f9c0d3b2f2eac38baaa05047148e5871b8afb009fdc1515a41e9a170",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "671cf447efc11da35618bf0f781bf462229bbd1297024e57dddab72f6cda660e",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "34a213cbda1e0f02e11d6e8b0db5ae089bc734a5d9dfcfe4d9dd09d6f1976b94",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "bb3df460ade7a148fa80cb5e6a09d3ca2b38c197cef274a3a9f24299774ec87f",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "ea2972820a1b796365167d3db02d99f5bfdbdfebeec667acf8171f6bd78b4103",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "1810c339645a40dfacf990a6ee0cd6f31bdddcffdd426af7b9d7cc72117cc817",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "e6a0260e66f80b9ddd656515d6e9608b6f0ec5d7492657d4efa3c76ba40393ae",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "f5da40ca2b7419c0643389d8c9341f2fa15d2be0582dc091baf308fdad827a4c",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "781641067e3f12f75b1c5cee8384f8bdf23e5ba30d470c63c04b0941a3fee3a4",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "c8c6693291852fd1c68facf4023d7a92b90c4ee8271a2a9a48e05ed4160a622a",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "a994c05be9c6a45d062bb9bd1484b52e265f3b7e5d9f06454a8d61c7a25c831f",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "7aad8b8222734731185a8dfcab45e38f9fe34ac44d51d378320fefd05056091c",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "754d6505576cf8ae71e463ab4d7d73808f354a3bef2f21a483a6e92baaaaed0a",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "df409a4de45531d02115d424cc09b5a107144a1d08ec28d0a51b08dc053c7e47",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "184dca80826d5125bdc9cfeadd50b92abf3c74960fc2c1c80f3ba4d86103cf65",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "5be83d7fbdd7c1e84c1beb41c71387d80047e42298aedf1c0f33a5abdd2b208d",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "60386a9d45b5e2f0b0b4fa6e40b0c628c5396b735d85b519346c4e5d17dca0f3",
    );
}
