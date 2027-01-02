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
        "e022781614d78162c918d002ab8452272197d6d29bb7ca76a22541006de66db5",
    );
    interface::<app::IApplicationAbi>(
        "87e3c9445d455b6c9ef0609482f40c50",
        "80c94e299537a204cdb1018ce57244897e7d40b3292845ca5faf580ac396d331",
    );
    check(
        ir::MODULE_ID,
        &ir::ABI_FINGERPRINT,
        "73083944f6ab56b2ab5615525cec066c",
        "d75fe7c8d787e1564ced43b2f5f416b9e6627e8f9cf1c9b894bb148a4a28a944",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "5a5ca7149ac8a0ef4914ae67e9321efe528e46d61ff90e3cc1c0aee6df33bd21",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "b76037afe8d7b4974da39c8be86d993ed0fe446bd8e3c5ce82b52d7766f33f53",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "b61b0057fce27a4270c32f9695dfbdf8fae9ec706f17b81ec3f56a11d93c7425",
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
        "2936231c97cc6f4384311433ccdb67f79d50a23960d39543f3f5e609319fc65a",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "319ad01b2265aa5381ca1fd42b24b78afcfdee32dc539249218f549322f75167",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "1524c80a050a85d42f627039e9c09ff8a128f9aea52e7d82cfd886d24758bf9f",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "862b1379e454fc11371ebcd51cd364eeafedea7cff5aaad4a9f1f73735117da6",
    );
    interface::<platform::IApplicationHostAbi>(
        "e874d1eb50eb587e8500b997e9219fd6",
        "7122cf2eaf908a8733ff5986b15f8b1ffdfe79ed756cd0540be5d313dd0eabe1",
    );
    interface::<platform::IApplicationHostResultAbi>(
        "3965418dd186563d853425927abf0223",
        "1f713dc0c0d16433cde0f7768a2126bc77e6a72f10c645bac1d173c90c9a6635",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "8b658f74961188802080af4ebb518de57a34b124a817106d4ab16518e21d220c",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "8ccf5158028f5569674d261fe724cc6a27f6cbdf39bef334bf53242f3efa106d",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "20c31d06516a3da8ce51fe06462f9bcfffd09634f07b212606f07b7123be8804",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "86fe0e029e83cbf28a9d5c119b35953faeb63342c7fc10fcc5a3fd0478726351",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "ceea46b56e498a3f399bac5922a7aea22bfe44091466f986c24afc55c84a4036",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "b3264b25503fc5088eada3d5acc2073b9855cb21c40186c3296408ae66058f99",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "6ad94cfcb4e3dc738b181f433387a8c73080c41d8c2aafb0244a0971a467702b",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "34264effe443eb807bb82e008b1822745ba7508911ba012c732025250f85803a",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "3a134c141b92678ced60161f2e9ef4805c816c9361859bfe32a52b6dd5e483f3",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "da1bbde4a5bbdfa4f2405afe6d1151763b65917d61dc50b3252e620ded63e375",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "07d43f1dfd60d7de4bf93b9bfd12aafa952c8be2a635b619033b88702dc1f36d",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "d93a8847dcdc77cec677e2e3bdde35ea3725124576373a80242ae3ac316b8193",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "1973dcc9eb85c441aec956837dde57bdc2bdb265373eb98dc3842a9b6e6f908d",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "6bf03eee66a05b238a4ac4d382ad7087e9835eb3e7c5824a8751003de68af6d3",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "1bc3b50a523b8433ab764a42bd68da2497e43d5bc4ad70a2cd300d4b51b67aad",
    );
}
