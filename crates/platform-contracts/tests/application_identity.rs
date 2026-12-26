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
        "186ef0545cfa64bebbb61f57bedeb488e24bb7fd95a3f1a015a7b03098f2fef4",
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
        "c4468ac6b525d31eb8130c251639fb75029bab0714cac00455b8a19065315e27",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "8d5a2ba92d6d1c5d6f398c660030c9fbacfb08bc9fd09761d1d4e64054c58a7e",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "1dc3dfbffbaa078d157dba31e1792e1076a9f0382ecb3098745575ec82d44197",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "294a74eb1f3031670866a85cfa133f6623b4f088cc69944615d5b726ba087aa2",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "e04c5fa625368ddedb2ee6065ed8741e9d991e630f3c29e1b529aebbd7c9c6f8",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "de71e0fac15fc8c3dc96c55be075f6d9aadafe8346fc550b11e79891eed69dd8",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "37ac49cebab5f45ac05c6416152540cf324003f1b05248c309740b41f1ba9699",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "4e3160c768b57f7eab54364815ef644cad66c26c0dc040e8fff75cf88bd8ba5c",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "9302a53ac8d65ff6cf1867c0a8a6019a5e941c9d4e093d1383f2f5b35b2cc038",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "dd066f2af4de33b738d05e0d12d76f1945414733c1bfa32ddac02a2ef61bac6a",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "2fab3a09aac0bd7a54e7fe36ede66e74398f98899e68b14fd226cc746793a49d",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "5c5f08b2f62696c2484f0f71cd90eeab62a935a114d02506291a4068afc98347",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "cbdc79b6394c51c073ab90c1d58edd58935a394ddf696d14973c80781eefc697",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "b104629722f26ac03fbb5a4996c8471f222fd3304eeb841a9c7b424604f65682",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "8a8a73fea4f10d3565da6d82d26ae2e6639f9c15a039ba930adc87ff1affc944",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "37a078115ea1a3fafbcf664577226119a739c6cee4139a64b5e3a403705fdfc9",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "64f02226fa31b8300f0285b2a1d71127b3c5f3761b77e9c48a37d13054066df3",
    );
}
