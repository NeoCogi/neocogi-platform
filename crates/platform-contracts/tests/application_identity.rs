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
        "12d6df1e08501af2daf21e291a318b3a3c37af2ccc3c087bb38b41a4e91d769f",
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
        "df1b7c5c90c19355f45a4095b0ba34781edde0a2c64b76284799d484614dbb1a",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "90ad9eab500cc104efde616ed31c3386136540446d7e8edbbc2497a599efefa5",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "c4fd2852836d7b4b44f76bfe412392c644cef13012a9c9bd038d5cc4c0567258",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "7f983848c907ffba4237dab5c4f6965aca318b56bc5b576d0891bbec5ad75a71",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "e6717d78a10ce08eb2ff9ad66992dad6a24d79bd95178677017709a46a245082",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "fc9326b04a90b7f13de6c7b5bf7b284bb296ab643e632f5fec2846847fadfe18",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "fb3331ab0bedf384ec958ef6c45b5771b24c94c5ca453f4ac52fdbac520cf559",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "2105f50348082a049664448a7f27c7fd082329f0fab799bb0ad7f93a55c9ee92",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "3f7104f276a1a06ba348423987e7d5317ac8e1b556ef47e20c870f57861d41b3",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "5fc0eaf8facfd61816f8056a020c7c5fa92b475abec8244c11878b41f23de1e2",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "bc5f649f8584981182049ae0703a10a4a02ca5b0778c10c8b26f993670400450",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "6f58c0abee45b66b57f075e8da8aa2213019aee4e108bd0a1b2d7a9ca8414c17",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "19c36c51dea05aa1d9995d9c00520315acf9c6601acc5b38791d2d95190b6f93",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "94a885953336f24c0d1bd082ab8edb9d9f65a79e533b5f8d0cad20a11188a990",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "5d1b18b45fbdaffbedaab0f5b7d312e9e9546af677df64ada195d203dad657bc",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "480e2d2c7acf3ce2c53c2c770935e5876bc671af9bb73de58a310cd4a4935a02",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "a5bf86348217374fdc5da0b675a15a514deaca17fcc5f25b4e0f2702928744bc",
    );
}
