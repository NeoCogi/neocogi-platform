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
        "64195209797296004fa1889d284b1db92802d6dc3152c7621ec32c2bcbfe5413",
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
        "b12d6e1ef84bab6de06450ac5941e22aadd8dbd5709575843f5ca2745fe0c689",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "07f93b0717a060c699ce0f3c4aa1aa95cc69ce1e57daa294f955b97b68834f08",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "bd0d6798ad142950cedd30b856d5d7c2fac2028bdcedefbe0cb25d1910bbea2d",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "e8b8b096b60ccb380df4daa0a1094d77bfcaae82038f652fa5a76d2ab311492c",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "3fffa5c71a087156c061b32ddec9a8428ddabee6fc3f9265aa36a7c2073c396b",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "9f94316a7400fa17ec2a580371f32d14b606593b690d48556fd3e8e7bafddac5",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "2b5beadea249f37ca013c56f6bf3fd196ee9d5799eb63a5077359d39e38a0e38",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "95034c162ea7573055d1f22f8fe167993d51a93e2dd8d9a37d7ac0783396b262",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "5f4e620e17aded976c8fc68fc655103f64591b32024011359fedc022e3827330",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "22dceed3553a6a7ad0d18fac5db5da76bcdacf81dcc61b0dcad9f9a5b05b8ddd",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "694685a86887eb82beeee615876049cd908136e530d4c68ae61bcad0bf101bef",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "0b84d90daa4cd2fa310644e1480e731b04e89467e11d4e6dc08cf3e53eb0976b",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "2358d2eb4b6eded98a80d1e10d25e40c59ba996ae032aff023129feac0ddd8b0",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "4f8b5dc1077bc324705a2dcef6d88346051b5cfe67dc48482b6f1b4fe9302f76",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "135416aad9e65201fa5e60213c3cfd0bb13d8294aae197202c020947c1c68872",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "3e7d873935e1ea33de69070ffef619f959da5ba39dfa4cb7bc3fe55c66df263f",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "f1fd4e526fb10358111d82bc179570c29581110299d9409620382ebf19f6a0e8",
    );
}
