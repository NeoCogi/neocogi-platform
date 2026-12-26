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
        "1aac99773fba95d3873bd5f77434319dfea524c1c8fe820966eeda3a3e2ef925",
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
        "4939066ccaa25079cbdfd4898c8d16744f223901134b742b7a1cdd7cd47ff70c",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "fb93bcbba945c50d40168b63ce60f45623bc1bcf25f3f4a8399491f7235823ad",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "bb476360545e5dceffc6654f0841d5466bb725472276746a17fb67fa3cbb7de9",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "45ec56cac3b49963191f125dd88e0659a0c65c9c2d43e95ae5a3be67d76457ab",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "19613fe01e669f8ac9fa58da63e7f73e51559ff7d87d9a6d41807b5a1dee9296",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "ccc2b3e2e95bb78415bfccd3d4acbe3a8a438b68c2a3547af3f53393a7c50d6d",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "4504ba9fcadebe5ba44436cd74d4737c46581e83195444743c5442f2de70a704",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "9b9140cb80afa79302feaf9c257c7b0a8a87bc73e491886dd990b1bc8efda6ba",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "9d2c50d4ed005473feaa1edda8850862b8c65b36be2c0490e92faef831fc636c",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "53f286e167a1945e798424b9b19c88124f06b7005d47ba51352986529695ac2c",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "1ec935546871fdaf2726226ff034fb05237c7962ed517e721decbc6c5ce9d04a",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "b9e701d136999de7df557466a68135d59de65b956070a940502bbc83d80916c7",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "b180c0ef551c321f4270f9b2d4dc829911ff66f8546b908a445c2da08aab40f0",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "46c3061e6dfdeebcacb58bb990a62fbba2881fedc27809b4b526129bd407c877",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "22a74a3a3786100dfed6dbeddf7e0286ce20d134ff989338c6334b8b97660674",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "15b65a67ef20e25807e76a700a5edf67e3e5f5356fd825883fe57b1ffdd5931e",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "9e55ee6d0f3fb3aae2593a7067cd30181a6a6f812755fea7f41a45c3dee1d4c3",
    );
}
