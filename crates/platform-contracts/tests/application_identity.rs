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
        "d7bca5338c5101dcf927d5071b5f00d1007b3d8f600bdd3b5b176291c24a95c6",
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
        "570164165bcd7da99ce2d561101f6c871218e91805090666009397c728744246",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "7d25faa96f977f009a1ed020b39251ef055550daefe6b5075fff84a92c77bec8",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "3c89e53e27fa0f3e8d5299a07908b4f41ce6956dbade4c6ac5e77079312d6321",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "178029d8a014254a23009d19a97c9df0e4907fa66809f879ef9329e0924366f2",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "f4d447745569ccd6d8ee2256195d98f25b84071e739997da5fd6615d47312c0d",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "aa5f7e5ff88608665e3a415b7040209c146a4f1ba1adc3846b8cd4ff477e288b",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "2d089bcbe9a8b1ef8684718b7a55064e662a0e0eea8782d01610f099eae5e088",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "7c979dfbb4795ad32c6da7e2b7336996d8d11bf31cd46cf46c3c433437715280",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "20785f2d2a7249abeb19a01ca4923045d43747adadd30c648307c1744a591a77",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "56eedffdc3f40109821fa885542f295c817d6cb2a58d160eace613ec17349e1d",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "1503adb8f8b6f3f782119b92c17fe3c6db315a727be961e12717b019aa105d77",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "c38c12b1b262940c1ec4365636fc38128a4aff025fca97699b73e09b328eee2b",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "c0cdaec9c397beaa0fb8848af1a814cd3cd08bf788acacf0b9389b5627281e9a",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "f69cf5b8d9958bbc214043f81350d58cc6497761fbfda7f6a5dc17328c49a535",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "2660585a1d7cd3f6302ea954af9b5683db98a77427462c25b07396bfdd095063",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "b7bb254847e67b0b15c089a4da00132cd0ca8ff3fda49d65edf4cd7e7d355567",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "8b6f8f3be3d569d5fced0b724956eb02ec3f76ed4fd3602a688fc2144af9d0da",
    );
}
