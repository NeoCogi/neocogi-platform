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
        "7c822f18c0664bbd8b2f5ea9e214b8fac05d96e93ad37e615bc7a73346ba8d8f",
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
        "33785ffd628bed9279b360e21f02a5526bb4aa7340cbab078f0ea2c1e515ec9f",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "71334d2c451b899bbe39b65a4fb2667f8af3e7aad84227efd9f0944d21e3adcb",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "46ec439348f56a5b4cc8f5a6dc30373d1ee7b366c609765ab579883d4f99c6fa",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "484958ce7ceade2e1afd299c2d55f25cc1745b4f1e20bf68cb9c3087e2b5612a",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "af32d65ad85a5db15bad7d3a1651438986fde189a62aaf29e8dd6382bf7cc945",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "4897293cf04816738b0088cd5f6b657765dadf8372a31e0c60ee84098d4feb3c",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "0cf83a030158e2b34386ea95861e4653b610231969d78ffd975a09a8b7ee2327",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "4c5c5b76cf3968761e46305314c24d7a1f4268f5c85009408d790f8fd8c229a6",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "8c0c8e086acc81f829e5c3ab756d9a5ec5bdc6dc73f8d9b9a9fb31674e9f481d",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "ccf53c7f59da092b2bcb950e7d6aeb24bbc0533bf5be3d440866d80de04ed306",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "ff5fb42d9cbd23c0ed836c6394cab27d754d5a7d876a04acea9bd56b4715ed8c",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "6386921c08fbf8237a3f263f3aafeb4ec6720b82b39241367f41696990b251db",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "7fd4d28a5aeac9e1cfc0f2cd2d328a2c2b0f2ea449422fbe5591f5fff08729c6",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "01b0de168d69b975e1ba1aa3f738c15ac7946d90382f1822f5fe3da68d2bce18",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "a03174a57ac478cdbb84612dd539e3e605670a0ff458c13e12bdbd191ef1cb6d",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "dcca41df031009960d77f3bb4a28aaf64c38ed5aba1b11d50e94f5573dc7a5b3",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "a96a40656b660cb738b71bfd1a52d556b746a3e6e35d2cafc8c699a87b218158",
    );
}
