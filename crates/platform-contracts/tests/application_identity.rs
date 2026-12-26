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
        "dc774702604ae78772d6971e1cdc2940051b4c92c4a8ac648113643a87247f3a",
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
        "869521dab99840794ea8ccfddd57ae4e3022a997fac452503f4f14cf09255ead",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "8177156210c2d0aabb804c0ab062f6498be591eb4b5ce9071d481659adcc04f1",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "5ed3d5f7bb137965e5e8524ef72c3a7daba441b8d3490238a4ab806fd3d4dbc3",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "eca24e8c94e87edd571904587c10cbb2c501fcf4de06fd6d73e66aca04b9781b",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "d4b7704ad35b17968481af1738cfb3c9113ed2db15bcf07d2469f0ab2116a0fb",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "33d9b49892517dadcca3c121fface5cda569e28e519727d8d9c2895f7534732d",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "8a559cb3df104fc706cdec3373184b3b997a4f4a3326eb532a108c4e5798c940",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "e82d810f89370dcac5d88f02b04e5770e71d6fa3af26b6d43d4fc07f8cc8ab1f",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "d3fa426cd78536cff6f56d299786368b2b558f2309584047b38181ca5ac2e4fe",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "2d1cea194bcb27f901c60c44588b9333f2fbdb1238d2c79c4d29b1472a6ff4a9",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "aae7a486f91da716b2d98ebc785eaa66782ee3c91301a15060c89599265698eb",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "1abefd764db08b0b449f0428229e44541f99246c962e2a4b4a955e7b36a61f63",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "f5c0e0eb9d962a10968a6c16709f9a5ad47a10059082adb89939fe9ceac6e366",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "615cd7c00282d1ea17d896625f7daf19b3991c43aa16427f1852eb96b8d1f1d2",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "cabc7305fa59e2d0dc8df3b8dad7b6af9f95e331efe6ec67ead3820f3d384cc9",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "b792ac166889efe3662242c7cbee957ecab0c8efb9706ad74b086b68f67c52e1",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "9780b03ebafb715efa0c8aa557a01e459492a198b50048858e55907d50a2078b",
    );
}
