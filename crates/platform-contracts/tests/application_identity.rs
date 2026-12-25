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
        "c3fb23b40441fe829f81ed9e61a2932ea669f723e9be26b03a9b91fabedf4a68",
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
        "715b71ad5110334e9923c314766bf60fc68a8dcf69667a0494f0695fb8445496",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "a195cc6a9916d3dbcd097edbec4eacd4066928f71a94ccc8f6d95bfa66e7a85b",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "01f086d7157da0e407bd6874567a59f13e86f432be9cfea1a74ae68e98217830",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "b5b886b2bc2402a9a1099ed8b4e34f03a5fe4c7ac6a1b0398eeff6198cc01930",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "f6d3862c78bd26672659737bf3803591349a768a4148ac3a79eae65d0d42a122",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "269d9a977adb3d4b587ec74332dd0ada7130f619ea80428413b515d0c7a5703f",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "7f93de2edd28c34c58df134a88cc08120ef6f40d5fcfef25588da9ead021da3b",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "2b6f60063f4e7dce2460663dea8fa5f238b74e83c83f0358017943a55e26b595",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "feba49900acef7eb614b027fd15333b141cd53eaf98755b329f28e2821502ca6",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "ab7050cbcdf5a01f4d574f032ae7b254197000e4a2cbb775ac34479ade73e973",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "8060cc9e67296a88e87d2988b5930414993e645574044c6202b6680a13dad42c",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "06f10c00756ec972458f76d7b56ae3e42e3f1a568086f06c4e365f9c28f92f7d",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "54935a58102d316cc80889fca96b43bd4dd3cf92a60568aebec1797fb0cc930b",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "35a5798df8fa191bbd7e47acceeb149791a7583adb604a5f94d486f6df9137ad",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "acfca0a98e29f51c0331265beac1787624913a98fcf9729b30b5341708fceef9",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "c2456ead2aed1023ceb64d4bf7ff3258a03f1869bcf8bef2ddfea25174287877",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "8e052780557c0ebbcf2f6e536b429c60c34b9501fe222645ed1299f15f53e0f7",
    );
}
