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
        "f1b371298eb8e1d60e98995642125212d5c45fdc92fb1dd47580b2fa3260d8f5",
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
        "174de1ce1ea9864dd015ddc8d6913079578b9d37dd8a4dcb7dfeb5d93a8fc2a8",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "fec54378903adaa194d1477a8bd80464a2b01ffcc8399fe7585c4e00249e0544",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "988299aeb4b5e39972a1ab48d28fddf09d6d2e038477fab6c9662619419cc396",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "ed24e7564bfa83aded15af8677410908885a89b251e4f873e98a8737e8792b1a",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "bda5da37102487ca8b60826ef806451b32027bbaea540d13666e6fe8281e2927",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "262f6ccba54b30029ea51ca3ccbb1cc7a1ab798efcba4ceb82fd58763c1f0e27",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "535ed2f0e53a21e690452e25779163ed60374129aa497274a873db113a2d3de5",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "447be826f50e5d1dbc009307e27a517e5e1f03c3e8d26677a63df0c7c7bff4bf",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "332676f8995df8d469a27abb31e1a5469bdaaab2dab76513d8d620f528e22e56",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "b47add58c6a67fa12d2c69f412a4a0bd4bb351c1d3fd310a95090d7d032e79df",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "94b598bf11e8cc775f26eed5c0a4125493b1134cdfd4f1e5d1c7a46741dcd6bf",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "9f5443effe24cf3e5e7fcc8eba10a1a5b657379c773e13135ced8b2d0aa0add3",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "316a805f489a2c9185237ae5406d7d5c0bdbd167553db089c87b90e489997b46",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "40bc51fe44baa27c56da5834e0806cbc532ba4193fe6d4736e31668427d009c5",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "6b8b7498473662be3c288c3bb68437d583b297ae3cf9eb2f7c9d8b73b530733b",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "4d8c61a7abde010d704d46dc5a9acb31059a5c9b9e6e5e6b82f3924298bd287a",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "6bcaaaca403c36dc0dfc8e9d31029ed53bc1c0b93226133e86e11dc828f9ed03",
    );
}
