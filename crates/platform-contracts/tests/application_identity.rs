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
        "6d2533e5aee83d68407b2d6bac019a720ad880e751f6eca1ebb6d7609bbc3d45",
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
        "08e792242c39b98e36c840b36799314b7cd7dc73c57622ad78df1af8c166c8dc",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "35f7e6b082f182e539abd1a2054fda333d7f8e785f0192c14a023d8a241110f4",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "e35fc9517fcab02e4c006613c4aca9f9000281893530faffbcf816a770dcb51f",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "73fbd546b81bb64f45c630e0741ce19b1e1d736afdb0fd9b6aa8e40ab9d30947",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "7fcb1703354880542e0f1552f1c5154194ce7a46eeb05c9a24c3ff532c36011a",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "e348cbb5a42e4d961b6143cb08ea56a40b5677d929dc8522377168b62b6224f8",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "f2191b51f3408c3f433763fb59d887fe21b50c20ba17d777c0827ba5e897e63c",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "580cd9dbede46dd75f34b64d6d76575ff051bc05ccdd762045d079a09dbd642d",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "722d71e812b08930e71199715a564e717f6e39b3cb9aad35e6cb277775dd2931",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "cef6fc8b91e45f8c11b07beea4430a213925dc954ba74aa0c3484e8a157ad04b",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "b123b14aabeb1d87d339c895457b19383d71991b63b17bde660e9af93efa5bed",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "1b832344ef4a43092157d82f921dc602eb7684262128aa02595363094ce97028",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "4116bdf730a233869509d45a2dfe06acd5183c4d5b070e908e9524d03dd7ab17",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "7a89c86a439ab588acfaaac9c64f47cf00296b1a5a15b71c00abae6ec06bdf8f",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "27dad60c1fcc8c299745ae1bb7c877fa4523e9774bb45bfe877d72a6bd584e49",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "2f401d6a2b6db5d07a10f9050e4474242715839025134018fabd8beaa0e6bf01",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "4c3f815d3b0be7110981595b0e8c8ded0184dc184f332bfa052e70745ec2d819",
    );
}
