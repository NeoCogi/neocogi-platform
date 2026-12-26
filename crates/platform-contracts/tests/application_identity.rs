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
        "98f11e5e91a48d4927c8b2387715f3536b7761ebdee2b6a79f047e5be5ffac95",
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
        "7e7eadf39d7721930239beecd2d5721c90c388f2d50d973ba84d7d29ac602498",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "fccc549d11ee6c9de1e304e6a54031e0920242c9c4c73f0c66b96ae2535820ec",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "9b9268666ee306997d404c12ffcf565cf9b210c2aa92e12a4b2bb4dce30f2433",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "a95a2b5ff1010303685cc4bb35ee9d22d1a54158a3c1e4764ee350429197c445",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "85dab816fa9a76d311460daf56899b4a2c8082e6849d0a286819e828afda791d",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "f4ed917e40878a4fbd173becce714d92f8a3b50980f80cc404b570bb874985a6",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "6136aa66f5655a94eb52352f8e9bf0d9ec834aaf3f30b55a71d42c6387377b15",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "7f11296e380e53efda89598d6fab7eda03b7ceb8b98bc12b1a4c30301873871c",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "2bc93ba5f9ea10b118552c485523c610dd60ae351be660f260afec83ccaf239d",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "b3f929ebb100e5460cb91bcd4bf279cbaf7ec0661d1ba275ec3498504f72470a",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "811f8b95f77cc2ac442ed0f2820308f61306211ca3f2cecca0e2ae7efabaf94d",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "c7d58773e62ffda7bb513951500e01d2c4e1ef36ee9612ae1fd73f97aee5beb4",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "cd39c132166a3b84be9b18911047b8c0f8324fd282cb9c07ede8d35710682be3",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "9603f126ca9b26c39ba65201ced80bb09c95eebd18a409e81a3332ac1f4c7c54",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "402d71a837c4501e981a656c440d8a2d29d6e1604f9907bb70da128b246a6c0e",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "ba20374f2196928fd653115c1d7eb32dbfd7fa429a16b1ff80dab891e5036031",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "3a9ff62f910d29ae585758be4ae085433ee84a4c8f5a0204e86045fbb75165b4",
    );
}
