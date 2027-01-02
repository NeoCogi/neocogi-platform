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
        "0b52eb105bfc9785e1429b4ea440399b4c74c8953e590c91875354fb038f9246",
    );
    interface::<app::IApplicationAbi>(
        "87e3c9445d455b6c9ef0609482f40c50",
        "68d6b8e34980aa9fa2d000831b410178d87a02842557a5eebda2e8746d2966c4",
    );
    check(
        ir::MODULE_ID,
        &ir::ABI_FINGERPRINT,
        "73083944f6ab56b2ab5615525cec066c",
        "53631faaed8d3adcda9433e5826de2b3a45ea6ad202ef170d6a9752a6b9f77c8",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "a5c35e4ccb899ee8835f647d1ebf6d67be3746a5a1b711dc4ab6bf05caf443a8",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "f93d4b3473f0925c35bd4511269bf4ab1073944a93396d8aefc07e6e15255a2a",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "37038bdbe3f35b8d2f4b6a63e82c778d4ae1889d20fb3276bf0742b0f71badfd",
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
        "116997e0bbd160616310ad9f1f19ac928b24a124fe5047714a1e55d85039c86a",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "8d160a25851c031a2c34574dd7e54e94b2a25308c677ea51df1c1e4c86f67487",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "dbc1534b65171f49647b67c9110acb9c1f672eff83de13a53977fba7ccc3b225",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "870ad3e4840505555f73e9ab155d3cba31d49d955f4b4306ce15e5cfe45fa1fa",
    );
    interface::<platform::IApplicationHostAbi>(
        "e874d1eb50eb587e8500b997e9219fd6",
        "5b2a255dda02a45cb1070f8eda4f71df8a9713de2144739f975d43d60f405a5e",
    );
    interface::<platform::IApplicationHostResultAbi>(
        "3965418dd186563d853425927abf0223",
        "8446423fcac8c7cd60a7dcd9eee33d97f4ab550b8507d4becd7b0a879d5d8990",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "192e205df47c12c5da770979bcd584bfeb09abb4c69815c54eb0a14ac76d171e",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "24fc5026cd415f3d55a8330b8c1f548d9a5edaf834721a1b98d41cc87155b537",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "2ae2f8dd53e2fdf0af6f151ec1b798f6ae760614079aea5e55060f1ba89fefad",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "e4d89cd9d2876d8c979cd772165989c30d4f9c988783adc2fbf19d639d5a67fc",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "b163fa66e22b3d7ec4d52e92cc6fcf642e86596a66bec6699aa707806b2f1270",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "c39998665deea2b5503244c44d4d5d6b9b037f4eeea879d059eafb53e6b29153",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "9410fba086e0ac931d1ddd4164f87f7c66b987cd3353f0699aa13ef348713156",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "2ccbad6825789ffb5ec7a886fc4611447f943266dcef3c114efed06f512060df",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "254ee41041eb80a5622adf0438bbbaa6fc91f84cfb65d52a9e30da148fabb03c",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "94aaaa25b56f9f4e045865b7d3dfdb4b55865f5697b6231f2be70cd1589c5695",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "749995d22c5b7b15c9b1d82a827f556f0eeffefae60b639b854c5ca215a987ca",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "bac4a17aec9b213b0cc0a591f2848f6a8669eb03c4035019e0e9f16c492a055e",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "f814af15ee32e735935a299763c57a45c95b5bd67e6c4a9aad2a6743c91c0e05",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "43484c584122cb1ab5eebddac557abcdc50176b226be69dca9b5b3f36790ec38",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "8a0c7f14103372ad4af1c301f2ef8df25f3a5d0f36aea54e2ac13091027d0d66",
    );
}
