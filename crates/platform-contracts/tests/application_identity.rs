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
        "2b0f059f2de2f6a13aabbd523447e084c673aee62260846ca06f815916550811",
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
        "e579eeb297bef18f0efea6a20311982ed524425ef57d944cd8452e327fc2497a",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "cbc295de5848892891e93b336a96851ce950ce06ea6e6874e51d5e498b562db6",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "c8459375956731873f9954c4e7f95059368ae16adb4ca9b9284b28f9a7390781",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "a9300dbe8605b60e3b74b4e4fffcb3eb12396d0386c65e01d21a868fc8dbbc59",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "e890f5c1a04d4476fe2f66f89d10b69118efc29040bfd159c02ab419a0aa8484",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "6600b85b1d814ec198fe873536712d0da5a9c09b0c7c4fee56e6a1a3a4877da7",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "c9febfe1283d72b519b20de07d11381117b59f4c08122effda8007403ef758d7",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "e42371c5702627331893abbb1440f16b3e9df753fa699eed8c7d348fd282855b",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "294c76de658b9358f00430106484672499347bb219188f97a3483d97b376c0d0",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "b418d772374150d6e2319bb1925fb0e43354c8d62d9fa3fd0e6b5d23d2ca4202",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "25dfe4b7530eb10b829a56de100318619d6b6561bf682a3cbb12b3ec1e2cf5d2",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "574f3977b64bc47c254338e86dbb9398a7e341d1cfcc55f0a7881f42fa662370",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "b905c34aab1e70dfa48a753405eaef8e110cacc5413666233cf3687d1efafe81",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "4f2b5acf742299d4a99a905f994e321393c4b6f136c4e941be01b628d7a0432e",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "9cdfe3acd1cc2da53849dc4454d45a430e380392fc25075e5dd87dbebbd5eb6b",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "832ca1d14fe7c04d7fa523aead816f0c7973ed525f59e642fe4d5e4ce6fa2244",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "69c076ffe87a9d01d5243a83f4d681a889c65acc9b98b7177efe42596f4061b7",
    );
}
