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
        "4ea1034d5da3ec3efda32c7f219539b2913acce2ade59327537bd879d79449bc",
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
        "7005876c4aedab71db27fccb8a77985dbe1581d7ad4a8d0b62721e9aca2ebbe1",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "2919b1e68f9ea53d5d4e4e8767fae74ee609c93a230ab5f34f07492f5b3a28df",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "1f4530ede96dc0fdc56a97477633c6dfdd7072a73741d420d2dbeb1ca7e82f38",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "0bf109e63601d06660e48e6b0336724d7cc7bade113ff9168906ff3bfd523012",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "bc9e0fcf4fb90ed5917c2ffbc462a5075760569ca812a003490126d795753556",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "d040d3db9650552bf9709df87a5ed75e38e9678584ba0a3aa4c7fa47fa86d26b",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "3ea33dcd0e868b9215bdfebb1d8025ed1f451efa68d3e462139d6e34960ce76f",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "93d915631ab3abd9647b04a00745c0e02eae99622cac0de16ffb9f4a255c2015",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "7f336d76e26188f10d7366b4b90348ae92bda5b49aec7aba8e416b6c0b944087",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "93f0a6822f2918ad82f2b70bb5870fe1c1d164712d8d2fc18644a881c22d57c8",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "cd49d32f8a31c434c5d64cf6a2b0a6521132f690f7dace91d2329fb1031b416c",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "15c1f00d3b524fecb2a619430453a4aec7ec3061a7ce514bb6764358198beb29",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "90a700bc6e36052df92c977854d32ac16e259627b4c1d59efc5d1c0635cf17b1",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "5dfedfdca23c36a0bbdc422ad4b30cdc59652c1e104f6edb7dd2f465b22c50b1",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "339f9e6ca16bc00237d64d75c8ddf8232c55cfe95851c7893d9983d79ae943b7",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "3e9e1bd936fae856f841ec666f08dd2d6eebc51e1c0fd5cef95e95554bbdf36f",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "f26e79ae968e70110bbcfbd298af90e1828b2d9f68dce767d1f2d4e45db87432",
    );
}
