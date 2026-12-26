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
        "3f99116f098d8dcab0f35836976672e1337e443d4b47dc43ca3fa6411775ca28",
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
        "a639afdee8f4015ddf361f7dfffa6dc4d8eed5b54fe251318e2c7912cd281d42",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "5be6b370bfe80b59ba7c7cf05f0804b55e8a420b30d3defafa062e8ad694e673",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "ad56ed45fd56d7cfdb989a105602bcc929f4e604cdc503c565d5ae22ce80429d",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "2d7558935ea7e68e68fc2cbf975d9e3509419cc04a5c31d76aee486be8fae232",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "a6f6b4029e759f678accd34981709514bcd51d3738663d5378f7ae9aaadc43dc",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "15a6f1b53259451cb4a7be530bbe4f380859000cc187aa4fde38fde9d868bbbd",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "28adf97d4241835c53f2fdb2099d5d3804cf26b65d773a9b4ca2ecb1102c5d1e",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "678d2fc4a31af09c3368d3e2ed46fd7520bed242688b5d743e5b967ca4d9544c",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "c79e8339f680fa208a2a496d44633fa8a528a5c69223a3483ffc4bace8c59b91",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "b9bfd4770462da0c992809a73d27a11f151d84b49b61aaa674faa52c569d9f5b",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "036b559499d9e3bfd461b940c63660b1e3f729279fb7dedc0dcdf6513fa12b16",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "0abbf3786ed6664d9be796fa853e48ab4d8dbb2d321bb2c14748179aefc27981",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "f91a9aba629723888090a633fb252a49453edbbdab6df55286adbf9071675e51",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "bc5a15439541efeef6714d796cbd71c0b96bb00aa630e9644d16c87660c63576",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "a5ea73d50e08a1d08c7f52dd35b2977e8ec30c1a3e024cd60e76f0b94075f72b",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "c9bff69625574fff214101a39d9661212bc9fadc9916bd355a4aabc19904ee3b",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "4ad0b2dd4049fb92299967b4a5800d0155a78efef58a67e66eda9996da19d79a",
    );
}
