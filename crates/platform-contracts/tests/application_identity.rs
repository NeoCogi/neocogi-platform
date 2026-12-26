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
        "fc58d306dcbafaeced7da70cff9a97b05511babb1b351842682a9cbfdf2f685a",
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
        "d7e83842f590c8d601da02d1389c525081dbdba0478f463930c01cf0f817d646",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "a17337f97baff26cf4ed1100913b95e1fb9038b89e94d4af28d0536fc506ef4e",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "d7a82295a7e40656793249e06429167f744e4ec51c0923c7c414c68881e5ea11",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "4a8fe2a11bd5ee65e9ae41dd00530d5e60ea561b43d0af813d4d255273f82318",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "df9dc51dafaf9ef48614a2eb9c996f5857f6ac02b38e124ad8d1fe6fd0de6301",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "8bd1ca6ee0c56f3533a9af4a281ccd98b5c463aa5987011a4e170fe19b0af8bc",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "fd5dda40cea6b60dcf29552be2c01124c4330d3fde6ebd916fb877723402ca31",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "ac5c1bb2b598ebd4bd72002cd2459ef131698530cc4aae39790fcb3f53f571ff",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "ed0518d9bcccb0474eb4d568da60bbb1a50a6fc2d0bbbf78cf21fd540c38f1e2",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "e64dbc3607174a2e8e336b1e26764dd7bbf3338e2c79524dc55ef70a6177ac8a",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "92f3b83038ad3339273877c71aef8fc6dc0d2fc018984c1b8696cbbdb2604394",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "081bed8540cf7f0682c87154e25273db5cb6b13822450963a862980631ec9a6a",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "f4f94931014cb0a2328ea8fc1c0641a2c6c465276610b291c6556f461306b2ff",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "4d963417e9885352562474a72a28d77eee29fce1af09b9e95a55535b6223bc88",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "727751e746cb9239572653d6ab72eb09e8c5a6508b1d4a5847a38f726caa7039",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "670bec8f6616beadb436246780118cd4df56e5cb1e74bd28b9971dc78c73f0af",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "7517a7cbb189c8bda3228e49e39592054908f4c237cb9ef08d6152c487399c6c",
    );
}
