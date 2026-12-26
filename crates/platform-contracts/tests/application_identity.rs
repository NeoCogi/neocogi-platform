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
        "7b4b3140f10d52df20960703371b824aa5a38336e3d61fe666649029e3556013",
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
        "cb481f255ac175dade2d5148de5c17d5eff9acdecdb45f77ddc80edefd3d4bae",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "cbb0d85d2f486bb655d8543b0214d2c8ced34b5b6c5f559e7f35c20ac83fcb21",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "92118c7c7a5154627e9fd15bd31a43ef1034095179c8a4744e4b376dbc24effb",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "edf2a3d4cddddf8553eac2034e490da65365a999243db1ca0adafc6e07bf68d8",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "ea7269326bdabcde17a582a57ced1163546a940e13644a9b93f25dd7c14369b2",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "5951b1be14dfa38b87d927989669577a46ed9dbc90a700c5057c39365e324195",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "b791c208b788b4f5d085a16582d80dfee1be38ce135d1e99ef31596e85343360",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "c92c505bf7235ba095b46eb4b454addbaa3d631741ab63a7944110211c053fa2",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "ccf3f35ab8b81c7ae0ec5f412ff2fb7d004e1c7da63e0ab4d634ad3eeceac0ee",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "728a540a4db9d3d75587baf447e088068297392fadac4633c8ac06afe4fff207",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "977b76283c4ccf3ea4323cd230676e2beb4f1fc8fc75a456dad5b20052c12af0",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "28ad41736a4297a99fb44a09a8424e17adccf89dbd13c90357bb5dbfab417455",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "cee20a614f0f8ec406d275885b05aa35005de53b558b698098b94c089ccc832d",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "93286dbd1a1e3c99eed7acabbf6d98773bfe9bbccd26deb716e57844dec5fb29",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "2fcb34d7ff1b21a1d709576bf996e12f2ae5b57b97cfa0a3f653d0f5df23b9e1",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "7d1bc8fec8360839ab02498cfbd85d6949165f57e6c343edcde247319dbe28ae",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "c8e449cf496b06d8127d46036c2919b80dac2a6704f5ef5bab2fd8c26a22e63c",
    );
}
