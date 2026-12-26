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
        "940ccd8c03adedaaa9bf26a45e2ec538a6e8d8778990843179de190e8212e651",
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
        "8ebeacf6ecb473af438bc7c4149e9d66a172af1afc36a3bdf2f741013965d15d",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "0a88a086056573c2aa3b710818e9edc545dc5fc4b3bd1b1e0ad53ec61a095bfa",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "a696ed32bb35abad2b0837982766ea34595274cf743ca9d6383134e7aa090be2",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "10eaf327771dafdb4ee3adab2e1e76c674483c392dfb1f916e3662f490d6b433",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "581e9b0584593b6f576f41d1957212951e5df471d6d2d3663b7197eaeaabaede",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "5d5b63e03a4db9c1a90d645dffb3874de13cbb44c75185734dacb4cd6a28e728",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "33bc5e7ecc6e86db87db45ed7a91e2e323d9335423a71d5dc55f6a8f45cac4fc",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "3064e4c12f2da4e5ed7ef1c9dcd5a071902f424a08dd3ab0aa75fe3f219c7218",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "0929d37aaacfae3591f0aa2f2d8f193080b28b774b39ba103ddd23ff40dc6635",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "9c74c3e4af19c3a62736863922d51d87c8d1cc36841effa216b14ecf163e31ef",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "e5a0ccf06527ecf06c85bcfbff530d5cf5f8542e489ccffd813ade962b00f27b",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "805c6466181f00497f4ff376ccdeff2a233d78fe2dd2a82b348df553d2499d09",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "068f82f3191a1ab97b7987313fe2289bb19748da6965c798061014d8965398ce",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "4a15b178bd2afdcab5c55827c5490810a501fe259b1232917541d60eaf8479e6",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "b3ff485b2e780c34581e6954b7eeac91726ef42e1cef8986705e52614d9b0dc2",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "461c29424b44ee59de5e388859029fa4e3123539d0472126974c840b55f98d96",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "f9d6242ece48113f8fdcc5b7e5893bf3d1a491bd3b856451496a9e689ca74f29",
    );
}
