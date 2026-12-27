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
        "39a84e91507d3b1e7b21254b75d8f381a867ac313804275d380f6baa3cf3226b",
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
        "03e463a2221a612aa416c321cbece7a83760566f81a162f74c1923dc3d528a0c",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "0cb8b0a1d9223a8bef3c738f82ce9593e40b2eaf3f36b5b8ae21039ae1782ccf",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "cfbf0fa64c0985e16708f096c133665fb1756aa615d25ee091ae80d4116f5c5b",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "c1a5c49ef285d4bb3a5e70f17dc882df3cc6d6819e145ae543e67b6f706a54c8",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "f4d7346b1203c2c5ab68dc3acda6d07389f4028f54d5fc48f11304b693a1e52c",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "e5899487bd8ec5e6d5320b6308f32bc377a3d67a0897a040c2df756d595d7bc5",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "b7232c792053b5a3a76c03b15a8f19cc3898d2e66d0fefe58e6705bccf216c07",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "18598bf882b92d3cca62230d04214a71a5abb6ba069473fd9fea7d3c599132cd",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "88d4b5599e7a70f0224d009f9b383066f9742ba89dcf02b298be18dcf01a6f31",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "5e839c407e00404637de1c5017401708ed8f48b73fd1d14d8aea3a04bd25ab94",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "4b4c91b7eda6c2c02f4b4cd051699b2615eb07b6ddc69f5d4817f12f54f1f71b",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "88964361b47ed823708c629506ea7c8d1098d2bc751032653fbadad472ed8be4",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "7d3a38d96243d70886686b6674fdbd6b0df3dc8b894784b307b18a6acd6ac1ff",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "6de1c33eef5494c708343b849dbac6f2a759135e0e8cb3f3285e0d6e3a8b19e1",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "cf008dab472b8c470168b2925d7acd06e8144d0b04a39ebd0e7fb9acf0f57d9e",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "396ed1e6154368ff94156d155bcb2255a7555856305b68c8e2fe0ce8683ec5dc",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "771499d455fc8f46693f7ebd062874321c1115509750c0469e107ba048119427",
    );
}
