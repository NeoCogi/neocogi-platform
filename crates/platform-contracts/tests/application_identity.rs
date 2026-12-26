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
        "a7d66467326d4e6b2b6de4812de71b6ca148a0d7f0038fdeeea81d08966e72e5",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "8da27f0468b6f660061095c00724905e55fd78b333fd3c6459b30ee1567c1c45",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "04eae837a057a14df2a6c4e409f3db27e9863068121614c532b7928f115be345",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "6fe571621a90c00832de7702fd866e177b7717d1bcdbbab816edb4f65bc17484",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "7c6b39abe61e8f45ddae4a1aff26e23f9ee3ba3445a9572e777f72fc43d865c6",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "e4b20104db7762974bbb3b0d6b38fa4478d51121b2b1e7e85776a88ebe489b57",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "2c0a8b8a879e8e807d0e7e084f64f98084fa91ca18d1a262a2ee20352ad04653",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "0d3f443ea34622c3ab49b65b963b16d68899223c44537f3c62acb79d61348eed",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "d3d1dc383e5fdddcd22603622ef23ed6f3a357c3ae20b1872b25b040245bf48a",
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
        "8d6d7e3f0909d293f683c307f0e397f1bfa44bce036bd132914670d615acb07f",
    );
}
