//! Device ownership contracts with NCIDL 0.5.0-alpha.1.
//! Regenerating both caller and provider alone would hide coordinated ABI drift.
use neocogi_com_sdk::{ComInterface, NcGuid};
use neocogi_platform_contracts::{
    audio,
    render::{shader::ir, abi, platform, backend::abi as backend, platform::assembly},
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
        ir::MODULE_ID,
        &ir::ABI_FINGERPRINT,
        "73083944f6ab56b2ab5615525cec066c",
        "82eb2915de028cc6ce50fbdec0f697de08f5a4dec01f7b0d3520f89386c89ede",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "b83f9102ba438b8db1113bdc662c54efdda506d5bdd71863bb227a95b82f2385",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "0b0034ca50057e088c99e72674e4c782179c50fa746e219dcc4e3a8be4a02ff3",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "367d2d86cc84d7ef30e1d2a20bb3a6f9333a83eb32bb9bb4d1405d7b7c736ab8",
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
        "06417eaa8096113be16a34cd1643fe69429ecad581ed44c6c3a04f35cf16aff7",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "532645555e11f612e26bc36e892de8bcf4ba81b402cf41e3372078809c537e7e",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "572ca2aa1c87090b80c2052237e724e20c8d87390705e672eec2c75c963f15c7",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "7c4150aa7762868f8e48b144dc1fd3ca8e733a4a0027abef334ec71282093d2f",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "ce961aedb7f0ced9a1c296a201a64de073ab0a284cd4b2f63edcf44fce69e9b3",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "15afcfe33a08897a1d6ec835b2b5a9b2692bdb971103032370a14dbc845b3dc3",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "3e68af682f0fcbb1fd3664acb04bf4e2c571151141d12dffcf5861e477cb8b9c",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "66f33020d6c9478fe1f483096b372867d5ec0fd3aec231c489387b8af99a3025",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "82f2ceb19d155bbb1120a187853e68e80b0421d8338191e4177e4b98349dd59e",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "383db2e1e76cc0cb8fe68225aaef2b9d3682a8999b139b5d1647463042f68413",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "5a64613074c183424db1ccdee36d68ea1c7c48b8a424cc94c5ae6abf39cb8416",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "18674cceecd1775e5ba243e56ef4f28c2429ee8a4fddb325f4293b03c6edb07f",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "29428f2defe8b76cfb286ac41a253e4333deda8d7062f67a01f7e702c0cb9bca",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "55f9b38563d77373d3a87083a2ee03d6c0a95ed5d0e0979dc8540dfd18e30d39",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "779bf25c19815fb047671851ef0887a9a82a0287fd1227c97cc2880221e8c958",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "fe2c4c3e8c9f036518439a8e6b7fb0f28ab5e8d8838834b705e2bae0ffee14d0",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "1b7293ab6a86f0e594827b9e12e93b37a3119ded45ce3a1a0727026595f6431e",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "29c3e99581b967659e94ca18e6c4517affc8db14aef02c067d2da9ab8dcb0410",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "1d82f5b56a171a2446a2d6fdf66f5fbc36b46080f69f9531814650e64e6cee20",
    );
}
