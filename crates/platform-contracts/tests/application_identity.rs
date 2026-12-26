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
        "7463c523979ce3bd5f0badbc468c0245b7907f6659a5b5f75365ea3d96fcdf02",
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
        "e4ac0dbf67c6ca85549342972d720a7ad503551a7048ea7d9b003f5eef0c5724",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "434b361c4f20dc9785ff9451e599ddf2f89b4e9e43af6f40af5697b8867eb141",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "f9296b246c582982a44626d536f1f9b42c9816271503c863676959e7aa97d5d0",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "664b0627d33c6fb4b4ff470bc39d3d4146f96bdfc308f02cbb68695a37711927",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "e0d63b9dde335b7257d3f26b7dcf07f7bfd369654687b641b4480c7dda959e57",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "d176e5d546473373c3f8bd8e76aff0c2379326ce180820c04eb914234c8fad04",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "6f39513f92b2556c9040e94aeee87c195f3e7c8fbf2a1630e1e01301829ef90b",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "ce34a01ed39a0cfb08f67a5bd0e620448af15163a57d7e08bbef0ce7247c1a1b",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "552349b5572962a8fecf42f996b49561b2674e13e4e6fa8343f2f770fd7ec56b",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "95e0e4e326bede82dc4efcea5c8bc598b96501d6bba3d82c43a72f749341817b",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "73dcf189943bc6db9d4f805b50cecce6dcb7bedea1974581c8d5ed3cce06906d",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "49b57bf479f291642bc20661dc62e39862b768401765b185f2984e297e519458",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "7266d9848776ce380e087e81f84b1b45dfe803f9897867b240d6bacb085c392e",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "e32ace423fcff98850b6c338f1d84e976402d77b7e5608127d77f29cfe687f60",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "5c13e836cac3526290f044331ef1440ebcd43692e1f75c1e09d8a27dbe4f9bbe",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "53ee684cb6597549482cddcc1d523789a88bfd9d916c8212a65907b90e6bc7bf",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "1302d430d2f07754224c36de05ba2a1e10f5c6f68b74e6a065f27004e3536967",
    );
}
