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
        "45ae66b2c4d8f4f8e3a8dd69cbb1dde4cf44ea68ccae5b20aa22d4db8e41989b",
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
        "8434fb74a64a7476c917f33bb33654d12e93cb80636ef66097d67856c341e09b",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "e92650b34f0234bafb31da75390f18dde1bc5e2cd63281ca7faac5f4bdc1d2f0",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "519e5fff801eeb318e3bdfaa9002dc144f4121c97c9ddceb211c25d76c4abd5f",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "98508a5c4623faa6c8f5fe39d15283fcf88c3990d0482f56b168b6efaadb6348",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "d4c1c23e6041e6e2ac8d53174de429629cc7610051b58f6b3566fe03e8b42524",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "3f85fe6d4032ba6fca07247b07f539c0ee7613c2321ec8b0322e87f344de2212",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "0fef9e37b6d53d817eff8c0243a9acc2da3b7615003997adc04ef0afec3f5ecb",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "5c4e7c449d4cb382b252925417f72210754e7280828401182922b2e34356c6b1",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "86159cf4b628ba43282202d5b1ab00616b7fefd58830cc0227eb92c931ce4eab",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "4e4fbfcd527d6e605196fa2ef8d49e489f008705a8b1e1d68f4a226a1bf02c88",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "492f0314be872dc9ac6a73a28f4329b3072738a41bdc702f89e10535dd53de17",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "87dc6052fcbf8334bde04f02947b7562d9330a5a52b0d009d4e39968dc6ec000",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "cea916af0e10d8989b23c9b54cc9d27211ddc476d017503bedb6b3ba60fb3eb4",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "940442ba768bc3f9427919682eed544c345dfd8a511fe49de1a6b3b3b3c1b93b",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "6f35703a2f6382089f90ad0e2f82c90953e03d03bac7db8f3934fab0359bb4e8",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "3fd3c197c28ff29088ae81229bbcc63d51fcf8081ee704c1626a656fb6b9eca6",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "813ccabc243869f63d2c248dada39bc7f825fd0a2416bd85d6f2aaa366af4df9",
    );
}
