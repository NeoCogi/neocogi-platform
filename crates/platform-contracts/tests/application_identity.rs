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
        "8b026a9e74a5ccc6a2e18a72d5a6b9fd430ebf7d31eb0f1c35467e35111e791e",
    );
    interface::<app::IApplicationAbi>(
        "87e3c9445d455b6c9ef0609482f40c50",
        "f4708bf0d894b2e06a3469d5fd0604e3e5dceac22d8d840aa3f6653ff5d4379a",
    );
    check(
        ir::MODULE_ID,
        &ir::ABI_FINGERPRINT,
        "73083944f6ab56b2ab5615525cec066c",
        "6abff092544f950679d1af246d99e9070267f10f1bed61e2bc8f62bac69493b3",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "f17016db6079ffb87ab9761dc453c89ec0503c0967ad40f25592296643ff39d8",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "fab5c702bd47b5e09cb04cb8dcffb2a41bc3eb006ff9eb45494f74124c1289b1",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "eb56026e86272f57391b9b4850ae32304362bb5a0fbeb3c9bf67ac65e48b6472",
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
        "8de1585d94d80566fa4fc76067573cc36758656b338f7d63295e2a67fa01724d",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "542183d1c436069d1a38b37d60d3ca6eff3bbb218435152c4544f08353d62b14",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "3a63141225d7e926479176e8572a06a57985d521fa6fe56624e2d6e4b85b9647",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "1f76152b9ec1b710228edf34da099ccd06520681d17fc805477b6005842fc61e",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "bd9f2a4103ae60167d2b9ac5083140a723bfdd6db6b2cb9b464e92bebfeedcaf",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "6a950e3460680552ebc9a8cec805b0e331573c11add6561e963f023d3bed06e1",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "8ab146e50d94f0e91f265538c828f48c4cfca9ab74dbcafe9db757c7df44fbcb",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "84d5bc03b78a9956d8711fec4d864eec519acf6b9e0ce395122d2ffe6591951e",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "71d7b7b0ebcbcca099adc7e85eff0bcceec232be93e9c3f83e964b3e5f72ef6a",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "839635abc5927cffafbae66500dbe5b27dff3bcc0d505fc1a8b0d939a3e86e28",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "5eb4f1bdbc0a7e5aeab168b241a1ac526ce924a2d06242032dad5f253016b99b",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "bc55906835fcfe2cb4a1da52730c4817a2fc92e6215a8e9fbcd4a3faefbde8fa",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "626b6283dc30d50571023a1d3e4a8458e264b4ef2e12083b7cadc4171f442d29",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "ffbb9821a6bb1c5eb9e7343df33367509882380153f61f8947a492ee69d46a7c",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "28af726251344307c0ec5e4e9c8c846694a75575d12a794a67fc528235e6ceb9",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "33e1bbdcc9a61899d564726242a3673f09a6f01e26d0c22caaa73745ab54f732",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "a5426e5fa968c43f10967f0b1bb3b3cbd9fb979eb56fafd7ef3994a8653d1a40",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "230a84498b13303c50941d3076e5e7d7f7fe7bf3fb95078d5d2bb9bb9a0a292d",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "556db6c89c03bd54f011ca2bec9c52cee596c3024a705e0f643fedbd20556875",
    );
}
