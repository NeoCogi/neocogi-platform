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
        "d5608f8ee18fe4cf3e37e964e3db29ae0a12296b5ed8b90aa97af665421c9a19",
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
        "971627916ecdd036bd74e465f4ad061c2e27632de41fe40c5bde01aa406dcccf",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "7931f18264edcb003a6a75d25daa3e5558dd600ec1146b6905b578cb04a2420f",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "2806584aab02bade97f2b0384c3b8cce5be4ca7819f7241d375c56dccb96869b",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "93bd1b62483e9be2ee91687fe8883054f66057fcfb56ae626301a5ba665f618f",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "13abdca95c26484b4395cb4fca46caa7a74ff467c9a96ca431fe25bae58a279b",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "d7a70a80496d43bd2cd34808ba8a386509131f7b17be2daa6b6136e1f9fd967f",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "8bfba3ee68f3cf76953cf3145b8cb1faf8396c0cade062da074dabb56ade0002",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "58c49d29b2fa890472d3f29726749daabff8b5c1dfc312eb653c02556baf6ad4",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "9f089b0b7e51f10b6673140a8c0f03549511142d7fd5f5fd7b88233df1b3af5b",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "ac0ef5d441dd7712957e7d12042417d521257a3bb4f4ea2100d015ac2370f9e7",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "3afd924d45a6d80652bbf6310257a8f676f750e4409cd00332b06e3dcb8beb35",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "f1aedf426bae197befc9b827c042dc5fe8dc3828b37dce536adb1b98979cf53c",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "e37b82ea947abb25d510235f1db5f4b217ad12194df1d02512bc0133e601e671",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "593069055950d6664c53003658aaf420403f418bab10ae66b68de7878fa0b0f6",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "0563e5c4bdfb0c84c8fa495c19a711a00495055c12606b457c997afa8121fe11",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "5fe146b2950424436d70bae79d989e7b3c964c4357fd68c843678dddea2f35ab",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "42775fba2eeabfe9abb4b6e12242e06d65d8409da249cfb2fb20de7d5d0febf6",
    );
}
