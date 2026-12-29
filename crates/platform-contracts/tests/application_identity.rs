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
        "bab4662f3d5e11d05bdad83878f989adef4e3c776d82594f1167376d742cd4b0",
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
        "921d50a149f733895f46303d81c13c3a2b6fb15e19b89e6463c42a296cad22cb",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "62440373396210c0e05204fa46f341ddde41c5233b57aa7a08f27261d5169ba7",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "05b1f0c60d7858bd25908dbe9cd2418f8ade4a2e326bc6e64c0294022fbd9813",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "b620213ef6076db8f31416bf34ddad2a3275c8e461f4a248c518b40581b4405b",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "08d47b8f4814d7a78eb162b8148a70d4f18d10130500d64f5cf0828cd40eb687",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "856b072d116986bbe310b71ac1cf2ded218b9761ad6b12187f912010fd43761e",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "092c061fc4aac4a36edd11de41da11899bd9dcb73412981ad15c72fd23a99122",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "762662ce95343f9fecba018c8f67ce1ddc3cadafd1854310c004d34e95101c1c",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "2ce08e329e1aaea02faeaabb93361a64b0cfb17e9522e883e16c111be8595ec4",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "a91f1301b83405e8e7b808e9e5411fdd84849b7a8a65c21d8f5238c5a1bd4a2a",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "e0a23aa91a5013b8e28d33bc182a483287644d0bafd005c932303428afecab2b",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "573cef35112250a38b399eb5bcd16f46cae50ed73582894d5401021287bd29ad",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "75fff17f9d46f2890890547fc62a64d75b75061d2b65a74eb65d51246e8ce824",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "1af52023a2410d6910f5626440598c7edc800373c2624507ae9980306c01468b",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "b29710d185acde7910ea204cd0082a44b95610924130eab26eca41725c56ad7d",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "31e69e3b56bd0b896ecd08da9f62390f974f88b2137ae169480e3a81b701074c",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "27553a90070bc7a57ee6b640117065849e4358128a82db4ea1ff0690d19b3ab5",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "901ea2ef64ceb217b4e94af829090325e75955564e56d2e62b7f7031ae6052d5",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "026b416d23752b1aa61924129eb057d47830d2e0f6547f1d94fe5d5411a3ee1b",
    );
}
