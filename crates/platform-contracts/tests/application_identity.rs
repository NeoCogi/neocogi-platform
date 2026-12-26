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
        "ed9bbc27c3f7447e3a2c6a0cc24d7ffacb35cf51f7af0df10ca663f789c44013",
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
        "262d72249ceb5595dcd944b6d7db611b8971155bf34cbed5d2591e514370add9",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "3b5d3a85eb83cc5898f5893f9bec204223497c5804505ed55aa2e64d5efbbb63",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "4c15084c02180e5c7e805053106dcd6af69915699da4f007131de51a60206649",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "059da144aff642ced6c75bdc9b070a97012c0c1704769954e4681443da4e205b",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "acc3c434cf64b0344ad6a142a98f811ab30b2f22279268344cce3d289e918f43",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "ac9cf9389c1097bb309780b638e733ecdf1c2dfad4325b667645950fed0f828f",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "89f50f12ac2b335d1675109efadd7b7aeeb5b9886a5d723e5b666f2fdbe8ea1f",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "955459ec986b8a71d1b72aed2467fe63580b0a0edce79d19b7b69c5923da3f6e",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "ed713d94dd03b2b50dad3778ca176eef4e1ee8c6f99fe21cc1ed00179e7840fe",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "3b4cd22a4dedda5602a0b332b270d63702cd0478ca8a33f4dd23fd166667950f",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "a540b1f9ed55c2952fd316579e2b473e4c98b717b2ff70f44b61f14ac7c91eeb",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "786690e37b899d20763f01d355d27a80117331442dcbc2c210761be6d9baefd0",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "65b27655cbf876a9c8665321a082ae769770a8088a728f8d9d6baa2cb50ab391",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "1c2061a22ce38b22f97e20d8b8a79dee2d3312dade56ec6f03e9705150841d26",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "4435321266f503a1b4af06cba430aad8ef14c9793829d0d572aacf6697be5827",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "cf3ee968f9b423f542c11dfb61a3a0ba530c77072344132f6c78e2e5a0a924d9",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "0ca6e96f6e026cdcbac094e580f2e9730b1bcb25708697e8bc1c5e54ff950ec1",
    );
}
