//! Device ownership contracts with NCIDL 0.5.0-alpha.1.
//! Regenerating both caller and provider alone would hide coordinated ABI drift.
use neocogi_com_sdk::{ComInterface, NcGuid};
use neocogi_platform_contracts::{
    audio,
    render::{shader::ir, abi, app, platform, backend::abi as backend, platform::assembly},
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
        app::MODULE_ID,
        &app::ABI_FINGERPRINT,
        "9a849078dfcc5c33b1c19d356a0793c0",
        "2967ebc09d54d5b5e51592f3bf71aedac41091c8cedff58dd3472f3d354ea787",
    );
    interface::<app::IApplicationAbi>(
        "87e3c9445d455b6c9ef0609482f40c50",
        "993352a8f2ead6aebc92aba2329ad35817cb710280ed9ce2a8bf5cbf7eb879b7",
    );
    check(
        ir::MODULE_ID,
        &ir::ABI_FINGERPRINT,
        "73083944f6ab56b2ab5615525cec066c",
        "ee70dd031cc89fe949d393e3db3b31313261ffa67e18d82853edf981225b1da1",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "37c86b9469957ad83ad7fa4631acc0b4a6792d257e7b950a76e36cadd949fe94",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "0148a981c937c1792b69477ed87339950748d81c58699a368ba956158a093f8d",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "f913dfc466a9c0adf0411cbac93d04d0c0769112ea287f41274c3f05d321a62b",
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
        "0b6864c52b474742a4831439fb405ea2b375a5534b8736eb41429b80953219c4",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "89e93af259110a87e30675f772cb023bbd77d439a2d9526e56c459c3e7f9d7aa",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "8b3b60fa2e46c6cbfbc8f44bdaf1c6fbdeed0f86f58b270d46d4d28020b70d7f",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "e3e93d0f3582e163b14d1e2a835c5cfd2768cce6db1c1e147052493054049736",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "0611203d67b31cd7b48bf68930f2fbc4afb2991733f4eb87697a30214585b45d",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "6eee735fc9136a05bbb04469600fe4c81e105f87021976a1a70e261db58fa07e",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "6ca81da1f6f3f9604e92a60cd63c3b23f7d8e0ad5cbae69805f49ebe7f41a605",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "9efbe1fe86f4b02c0b8a85802cfae0aff7d0a1b9eff0e5a63b45b8f81d2eba28",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "39df7873452f01c3e852ba8d7f924c8936cabaf1792e3749b94115dd335569f9",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "3a471eeb8d9b577362b1da55a7db2fe7d4cb3455dab343ec627283c489198673",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "f8fa3b418f459fe5a44a9f373116cd95af1193bcfe03a42b7537be4a6640200e",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "96ff3ddb42b60f7a7a224c509f62016f83cc0a9e39f85ff9be027550fa72822b",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "0515061ebdb1e418d7c7892d86e89637a909c72813d2f4605936d4648653c009",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "38404ca37ff124824ef9d76cad0b35a385cb8f5b7596da306a82a1d3ea817d29",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "a49d6e1149ba16999d186cf75686d692b395bced7510a4d0947ea9ad227ae127",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "b3afc06b9bbd52e3364325eb98d4fa9b7df0f86d67b97e0ac7a72cbc706d1692",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "b75e6d28009c1d857d5603723acf06ef0d8e1b77fd5646d2e6382c44e3367b62",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "19aaf7cd94b644edde9585dbd66a2c7cb1146cd233f20c2f8f66544298978894",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "cb9971baca270153730009dfb19bcdc018aa26bcc1b868c7f45cf285ff0d49e8",
    );
}
