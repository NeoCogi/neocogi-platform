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
        "75cbcaeb87ffdc9e7fdcdfdae3abcf0350978492c9384f6a58d798db6b306274",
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
        "39b4aba8a8f068f894e2bd01fa9a52357c382e66460c1e801582082d80bdcf5a",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "13d687520f19a459d6f16b790b6ae7f78b7cd48197181d17e3729b3b4e472bd0",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "bcbabd4ec6e99ac01aab2e15ca2f33d2b0d8690aba20787594937bd29a29d2e1",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "d6b86146d4b81c4f1775a84d77a97c3607e2dc4f0e7eb81a924fa4995f68aafe",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "79de9876327c6df4cb61b5cece14bb2bd49493cc1de255b6465e0afd691b0611",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "00bdea38a698d2a956d7e413b696ab9c845452e5fa517571667219e72f68da8f",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "8978aedee9842edecb233cedad9873c89693196cf872ecce7d7c28d6b671bac4",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "093a0bcc6e4a4dc3675a75cb4812c6bffd83f392dd34853535118a164a5ef8c7",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "d1e9376b13eb4a7b16e6090fb4a7845816d258caa4f8b09b5a9bc8028ad66e68",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "022e192b40868bf1f9a51acca368531f764db419d9c416890eb82d5b0a1e29cf",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "4ac4de4a3a639df4057db4ad52cb7b2855e8b1c1c22c01eee880fc426eb079e0",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "78dbc4fcfc8bd180f52e52caf30d5e1c9cfd6670af694884cdfcf237255893a7",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "c71e0bc912f77b9fe06cf2f9027946de1c07c74bdbb60cfa6b2c704b4e928876",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "dccbef393cb40f8d9ebe08372176aec88c7d1da00944f1d74ba8b1fb3baef7f7",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "745cadf77b81a272b8c112e4cc2b36e7d2917a3f1db34a2395d3d532a0b05014",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "d94bd01a5f0e75aea26982e4014058897b67df797625928e2063125824499999",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "947862128dee0535745338804c6cd74368574df4e3ed083ab726d46cab2b21f0",
    );
}
