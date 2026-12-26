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
        "79439959c3f2840a08134ec869bb324d7bdeb0b51a3b90b71c39ec7ed67bffdf",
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
        "bdcd9294651f74f058bcd96aeabe3cf0d53398e510bf041196f8d2796e939936",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "a883ee08e3d1576874aba83fb63f057c7d4d340c81f1801d4a7989f9bdb3f661",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "27b240140475b05dbd76e4d5df22c5d34f92bcd572847b0816db8b2fefe82a9e",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "f0973ae9bbee8ae4560edb867802a6cf9a12a051b5c4ca17c527a5135c8b71a5",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "bf8b1f03c8e49888ad87d48d1a0bba39b04efb94989344a136b7e77794b1599b",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "fee24739645d222cb5647b7c1099e96142858dd549c669c2cc8d6b72d1c017b3",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "23f40a9e5a3794e3d85fd827e4ddf4bd7b73ed138136e722df651a0a460cb565",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "2e237b46a99bc432a0a0dd4326ac53e3a4bd992543b18adb46ae7d5f5134315e",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "9e3ac597374b80b4a4621859415a7002efee068349e5bdbfac72d9083ba28157",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "17222540f68e56846ea4b9b9bf2598a9393efa54f0d5ef2fe56d790d24295221",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "be58dabdd4f2698da2405a2d640c2f68a577dad0c40ffec8a2a9fd579ff48e76",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "6e337b76e241f0e6441a07e36b2be69a8f110d77a13cb762cabac067fedd210d",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "ff6010a0f94b9f2b563d021b4d6ad50330e31129b40b3e92c2d97ef28d27f738",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "635e4766746326b15cf8d4698f1e1a925546c4ef5de9b1cb1db9826f04de2bca",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "e1c895a3754d4714c915bec4388a5601e34ffcf98b398336d81bce7af9ee5bfa",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "fdecdaf3e1b7bf20f3cb42d0491389692333a12088869ef4a8edec4d7639abd5",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "7e1fa0302cd321ddc36a3a122d2d185ccffe798f5fc1c11567656950a3e482f6",
    );
}
