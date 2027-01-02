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
        "8832de9b761c4eb0b19d19ebe6d86c1f0bf4320bcd6ec4cc674fcc034479ea67",
    );
    interface::<app::IApplicationAbi>(
        "87e3c9445d455b6c9ef0609482f40c50",
        "3cc8debe38589bf4caebe840716d7b06033e4aed923a3bb002c942e885aae9ea",
    );
    check(
        ir::MODULE_ID,
        &ir::ABI_FINGERPRINT,
        "73083944f6ab56b2ab5615525cec066c",
        "518c404a6f4e74032b59839a88e9d6062449267ad652eb9896da16adfd0184e8",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "fac375bdabe1bd706d1a06df023d9bed0d3588e4ce6bca970f77f04500a2d703",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "ab8a4dcccf407e9bb37671e8e9ac25acade194716fe41ba2c4bbae8f05ad0170",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "794703c6637d65f18d2d977150c224a0524095b4881367905c38ca6d4f5ef836",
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
        "0991c7c8834bd385205d3af04a2be67367a6c6fadd8a88d7dfe97041143e7f7c",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "9df141addf55fd937c51176ebf343478c6c1414de3862606e22e9eee8f6505be",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "5f05af97eef3b762374494b2e1388a1e7094c857e3f6a28cc796326a79a27f21",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "4be8eeb48fb4c81a5423a03cde1b5a31d7b6688e406c381a55ce251afb1f177c",
    );
    interface::<platform::IApplicationHostAbi>(
        "e874d1eb50eb587e8500b997e9219fd6",
        "af3af4299452380d88645739abd140e60bab1eeea5c662e273dd8d255e96f808",
    );
    interface::<platform::IApplicationHostResultAbi>(
        "3965418dd186563d853425927abf0223",
        "0ef41924974dccffeb62aa2e320a46602d5dffa85b2d506ad5fb3de3c3eda7a7",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "ad3fb1c225d1a3d9f618578f58cab2697be8ffbbfbf161803bc62286ea3dc743",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "24d672f01fd29e482b45222e22d4929a00b95921bdcec1bc4e247d4abba0c45d",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "aeff5c1350fa311fc9e188bf4a5a79cdfa85efa06cc91562f69dda753a15135b",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "24b9382670a950ee9a4d22aa81fcc01574ecf4b4e99b01e0e8f8e1b12d8e624c",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "04e3e7f710ebf8eb11aadaab16a6198e3368ab4a80c7b7444ed29be75305d19d",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "5ac26a0264cc56bebc62dd2ed94d128452e11a33f5dde8013d9bf4f361989e7d",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "c22f37092f5a0dd0ee1951ad78ff2f99cabc69c8b8fd6806f1d99d0cf0136c88",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "6c291f1cc52c85dd52f01b296231929e58f89391901399d95f2fc07ab4549cc5",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "8155402febf0699cfa32ba753c007673df95b9b0227a7d75b7ffa9e2f963f493",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "4ec37dbc8f640005e8665d492d067186b00bd11cba06804b959e903e79d67b38",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "c388a0a21f008b901b5f213507f024b804d0f35f579e53a1b317a876def30544",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "7497b8ff8cb7a852aaacbade9f83060a7f41664d9946fd8401e4a842a2a90734",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "e11b98ac173863b27d685b00b9f974a351c9cc4d0236b00c30a1a59a40694b5f",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "9c452368172840d1cda1b1b2a2fee873aa10b748f70fff91d22f37d41b269800",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "d135eff9a05372dab96abd34be77b079058c10fa3008aa26b04889ca9773a588",
    );
}
