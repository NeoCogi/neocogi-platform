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
        "800621cca3206d23bd0f323cd2c36d642e67947f82789d0c3d47574de02f467a",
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
        "0a60bcb246f200369aa1256e28ab62f89f6cbe9ccd30a8a7ecabfa4a35b2db2c",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "dd95834da0bc83c4f98493e5c8d206ca5cfa4da66e4f727e9a3818cab9bd6a04",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "2edefaa1083f72ecde6a92d67dd3cc6d9c47e707ab516213e4785f9439e6bbd2",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "3a39957c0468b816edec2234e1a798b91f561eff4d221af892f550c760b6ed07",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "1be36ec0da9426924c74497ddc3b088050e41e99440ed52c4478829909976193",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "3f437b8644b8b47566598016d6b31bc5df0dafc360518e87fd7844632df4ddd0",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "3e8b2de2c3425a682fc896877428b0e24f348abce2041cffabc80cc1b6403a82",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "20bff15dab12d25aa4ac178491cd13a8366b699114d0ea089cec6cfffc480143",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "7eb36acbc09deb2a6cd9ebbefd1f9cac62197eb0bf29851fbfb99e961d987d1c",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "c720632456df64ec3d1c35ed1ee3544b216de7f6256891d7ab6bb048a0460b81",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "b3a0b2c9753438a092a591054802dbcb4e38b341129b217912d9a8d4c9ca72ad",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "3a3facc4e7ef7afa000aafd3ed6060cdcc8e9619765a7d1e0419d1538c4f19d7",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "bd9fe1a068ceaf7f420dde4cc18c47ad2ab659950e2b52f3dad21a1978204427",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "5f4bfadd628eefb303bbced11eb3c211a4e5f9249bdf01fd007f500898e95c4b",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "e815631dcec0bbf40d8fcbb0f2c8cb2e0c4529b3439ac25e5dabbe587445f26a",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "40686d95de21745c5558b5272d646e6345d58e6bb25a7d1435ee52e42699027a",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "e02849fa46345f1509c95fbde3e7e437218d2cf5bcdef35cd573ddd514794e30",
    );
}
