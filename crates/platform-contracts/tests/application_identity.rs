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
        "7f8695c1c0117a1c1bbfe7e5a4eb1396a47a7e9ada7004621c3207a7a6cbbdc8",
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
        "799815c3df0302555aaa74ed68756e41a87d769f162bd132e3dfe444489857ef",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "cb8e02e18bdc74190255127c2e1037967190f22bfd124726d7beaec2f3f9ecf9",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "343844a3c851fe1833e6f63440fa81b49e3f4ee317c8c5fe4d7f8e1f25c5ccea",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "ab183067cf286b2de6c5035345fe982b3898ab7f7c891aea7cd987a73ecf34ed",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "079b4675a9a01e239a148263e2549d7f8b3ea2f2ee76601ad13cf42c77bfdeda",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "86efdff1ee1acb1d8ee773b7873d1069bde23de4a0791f01ed8001ba3e319227",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "ea05d97063f7eac2f535bcccbfdb54998e9115cd331f0891ceb189021a74be39",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "7a681a550c34d247952d3e160833779417bd35b3d6d19a9c67267aeb2ab89593",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "908a76c2bbf060fb083d2314091e95c1dcc9ca7c7c760c717d16d6dd2e959f00",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "0cab363040028f8f07779d09b15ff4fa8fe4a43cc10280d541d2a7e285b31467",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "9f8cbc6868aa11dad5e7ce5080b0c21487dbd4d5ca4e4ad502b3956a96b3dab9",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "9103643d1793d70fab108ca3291d0de37a900bfe5ab44c28c9108a53e259cff8",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "45309c8b6195b88d2085814f2ba505d927790cc8ffc58d35a1bc0186bc937161",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "835eb66850047ffe7015c21887fda66043cbb819135a386e791387f50f801246",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "f0c18f239a3b7dfa8b7748df8ce2f0be7aea6a8952cef1de00b2834996992f67",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "c232a2a6109cb4f6bcbedd7472ada8d64d6e649113b7470c765e8a07687abd34",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "55125ed6eab915bfa3826918791c385e4962fd0db97b6212d5825f9adc40c4c8",
    );
}
