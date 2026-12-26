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
        "1c0f44903f4c4739d4074c5c215ff0a9bc8443ec51554a212b14e114dce95207",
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
        "06b1a82dbd4675d31215ae953c411ad5ebc60d5a91df08337550c6587c98be72",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "9c9d38114e6032d3738f9d4909b395fae1cd5e2f8d49a3a286ce6e9b359050b3",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "5d22cd7ef3f45a45988aafd842d627f86609a461e4cc3e51eaae40a064f43ca4",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "58c2b50fb4e2a7d3bd86ad5ba96b266bee1bd792cb4646950d09baf49ad67788",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "c82958d73e52fad9a5883e121d3c12678c2daa75bdd86b94e0550e248eead65c",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "37c89959247c56685a22b2a7773474c7fd24b4cfeb0436f6c55e29616c38d222",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "8347fbdd0a25679432219717f20ae06f964e0a3a4e94e443996836206e1cad92",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "65f76f8af1829a2e802498beff965eda1c5a802556f36250deb03862bf805d39",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "0681bddf9d1dc9f54e8796a3b864c79c576c8f2fd96b8e2138a01c4689c3d99e",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "0e509b3b786587d0d87e68b40379f0c828cdca7ccc181723fdd5c85aa88142e0",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "49aac3a25bc0a9abe649ab711eb8aa4ba10107aadbefbb0c47242709d0a22bf4",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "62e770ebdda79a0d3ad33d1c9a3dcf92bfc63e9b4f799ca5e4a684e92ec3b2c6",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "058361dc46522c82146a23c967c7bc14070b45e83aa56ce3388d7c5f99bd2848",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "f644556a9fa3b38169bab403700192800fdc756a7398ab5737bcac50bbaee607",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "6709cb1b5a19e3bd8291e7d7f710c9219cc44a438082163038b11095f4cf3988",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "3b5f8350206d1576cc1e2cdaf073b765a80b2b04137fc8ed1e9010b70d69311f",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "1ee6a79daa45fde581c40941158688399f2a5b413b30a013db58948b8e926581",
    );
}
