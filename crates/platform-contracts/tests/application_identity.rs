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
        "300d26dcbbb34a07e083b871d65c8844694682518a4404ff36dab194c123c1cb",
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
        "9f4cb94f15200dc3fa6e662c18e5e3a16a7962cb599f59db4a9f34d493d9e19d",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "d2035eb549543528fd69d5d7b9e81913130f4a3c621ef47201dc3949bfc54bf6",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "d2e1b89a20d2919e0480bb9a9d45e2b1d59face02b1ba5e785c73329779a087b",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "45c6859cc55d67c1a7f7e9832aaa25d1fdbff488fbcbe4dfeac3d3decb4ff7f2",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "343b64bdb7565cf10a51ac91cc2b25b1c6a4a2e65363b6ca0cc051f9eed74629",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "1d88fba08bcb3885cf90dc84386635c5c3b114dc6c57cccdbada54e6ef38a9f2",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "11ddf43063c46a80fccd13ffcacbb6dae76a4252bdf5a070dca2e0ac97e0269e",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "55751c256ab177111b842f20f0ba7418b103b5b0be0fbbde401e28b058dd8f97",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "174dc53a4c87eba84b4f4a11189cbac82e4181aee2e8f5b7285ae55c43a999d1",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "f2a4a8d7b3ba17401dfac5e3ec501538e2313380626737438ebcf159f2b51657",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "98c26a9a03eb4595f09c277da5f7c67ce974f1d493d6d64f4aa38ba1be218567",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "fab1747ac22bb520b6041d7c44a1fe267dccfa0ba96af6a7c7f2dd4e418003cf",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "1345ca58dcc7e5361f05de8e784908d1d743db5fbeb23218e3f9ea9318db08d9",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "0e2156cca5e5f378702a5088f44b62c61b4f984821842e2889c305e4b6f2021b",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "85122220030cc4b3b699fa237ce5af0facc529b0e95c0a84db06f4690633cd8f",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "d7dca835982d29c11c07e7f35a5d78387351426592885a871bcf4f302fcb5b36",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "8b4347444a81910801ec3e43a801db04f8c6aae97d3f91365927b48f63768ec0",
    );
}
