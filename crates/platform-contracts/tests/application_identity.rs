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
        "6ccd6a72ebbdb2d0a2753cc986ecb86c03e162f5640ee8dc2c5f3e90256ea7a8",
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
        "94ee22c35f4821834ed9eba2da858c327d973b03c9a020322610cecc08cc5337",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "9fc555f311b6e550c0944bce73009a8cce4ff8c4ae8c895b36a0725f6720a1f1",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "7b746d454e901545e733813955806b4f1f2d35fdb97760456261459b976b0803",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "ce7bc96852ade36f28bbb062b6491272456168bce8401e7b7787add0c50d480b",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "1420afd2dbb5e0c644a7ccb4eb8b5db8d208c79d08000f58a36c214405c1956b",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "d805c1cd8493784de8a3d0c09c3c52938376fb62f4ffbdf927bfc0e2cdbe21f9",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "62a354fc34877523cb3cda82ac0fefe21c21d9df77e086aacc09fb79e3078759",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "1bf227d69623e3fbf68c856aa37f96cb58a5b07cda6fca6ccc7057be1babfe55",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "7e35b8c4b076eee26c0684b61f009abd0d0f1cbdde23679faeba8cbd866affa5",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "a8169b1592f4f323a6d1f9aa92f9c17005a769f514b9b5fcb075196821691aec",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "0deca47ae8a97c55c61aaf1cffe8ec924e9c7577226804eb7109ac8fa094ab9c",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "2b66f2c0a749954a07562dcceba5b13076cb0b2840ab39f514da60ae64ae98b5",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "80c8e3a9809b00df7df1c3f210700600c1cf858846c185b31644e3cc648ec55e",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "f25d77526d312accebcd3969a2482cd98e515055c2bfee704b9b8a0b96cf97e1",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "dcde4d9bee225da0044b46cc6da3f51de7f528f6c4fd866b801589a20f8203c0",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "6e963ee766881b215514428bf4395dccfb0c5a673f39c43c81983d4d69289313",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "5bbb92ba6d1dffec493d266d81462d13b2600b6f01beedf6a0d27adcbc49060d",
    );
}
