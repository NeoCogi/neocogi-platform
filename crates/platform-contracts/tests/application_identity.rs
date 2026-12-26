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
        "3467eae3d4bad8509c6155a3d0b7b6203c432276a3201a770477e485d9ad67a4",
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
        "435c89252a0f5c3e2aead516ec9e37adc6376d40862f6e13b66d68f0c73c405c",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "6e42234043b5e0054582ac002a40aecac98eeef0252809b6a340554e5d3600d8",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "9d8f9d953d759f4f527b8beadbe779c59bd3106828e72b34def1a3b235f36a40",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "7efd541a244d35fb38070719f7d38627a5b7f541066b2ba451cd9247ead9b444",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "cd5524f80d06ffc2308e03412ab8cecdaa412c5184a64b7d889077100007e666",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "aaa5074f0c4a2f0c2d070d44a8ee8050180cdd898b807d2a49363c55ee6d5a58",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "d8f973199c74c66f152f36297a0bd440ba4b15545f05cd371bc2488c59c42924",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "11992ee298770c43bc141df521a88947faa60303c652b60427ec26ac2cccdcbd",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "b94c1fe264b16641a4143d86bdbb0415c5680f83749051da16cfbccf0dda4461",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "57b1c76696022e9add37e38cafda884699fceba3376c0fba432bfabd6ca9114e",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "d04a1e7185644a64c643fb62c8933c6d54854c8e6baf8d86da0a69257096af65",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "288b7ca32c00472d1ac7a85f469d1a9fd9f87932eefbdcdbe47aa1b03d867f9d",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "3294e3648466735f10f7f7ad0a624107fb65b1d68f7319fe733b75f85d617d2d",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "35b589044ca91526099556cd23853fe9d71d94122edca41e69f62bab335d7198",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "7f688b236cce87d7b9b9cb98c12ab4da2f29806adff74447e8e9635b67d5c4cd",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "1b4f310b757c84e48bc3e2e9a1385861e9ef5cc691a60d9892a85a9604609805",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "0da0c245d9637fde12fc841ba62afed6f516605c4573e24db5ba3e32bc885dda",
    );
}
