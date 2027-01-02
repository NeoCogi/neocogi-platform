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
        "6ef7bc33b03dfd80d836d4744a949ad9f7d242f8abf00bd6607a428aece65bd9",
    );
    interface::<app::IApplicationAbi>(
        "87e3c9445d455b6c9ef0609482f40c50",
        "f7399eaf041a6c2d6210d10afc6d3d1c4d3776b5d3921075a9c48897c1e6846e",
    );
    check(
        ir::MODULE_ID,
        &ir::ABI_FINGERPRINT,
        "73083944f6ab56b2ab5615525cec066c",
        "19dec9982dbd5e12ec23c54c401693657143efb7e361e62ba17228c292ec3461",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "746056bad55cc9dfec5171bceb57b4c3c1d80486cdb62855d8943b50fb088f4e",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "efd862e5b9b7ee7545ee7afb410c7a380d294d85b334726982b9117ad89d097e",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "7890b413f6b3fe64863659dbbb4a992634afb5ebdf163df56a6d859069e73e9a",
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
        "996c4a1133c1950533b39537d28c625024c8540e1939e6c3d045d26d4cfaf54c",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "413b828964e65ac24c38f14f50416818f90bf3416f668690e7a2da7dcbf5266b",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "5c512adc3bdb34d5ae0f1470dfd315ea53a6efa549adea9da7dd3dda07fd64b0",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "48ff5f162cdebc191810534d607ce94e5541016edb7dd4399b3a9dee4c620752",
    );
    interface::<platform::IApplicationHostAbi>(
        "e874d1eb50eb587e8500b997e9219fd6",
        "509ddb5583bfdd7925825d725c7733dc477c13cfbcc23f9ea2b5ef2c988dac1f",
    );
    interface::<platform::IApplicationHostResultAbi>(
        "3965418dd186563d853425927abf0223",
        "185f3f8d611ec515937532172284dab45a79c0a478ff3b96d67692ad96b518cb",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "5db26243dae0b728045ded26ee90172dc8ceb5be75ad2f028084e0c85a22b90b",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "69efb02a383e54621a39af270d265ee8a03b1acb55fb5a557605ac53abebf854",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "919450b792df2966caed34a690b8602c07fbd4ba23743230dc93cf7004936a01",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "530ffd1614710f354bb60c9979cb95ec3da2e720989b7510407e7fc663970e8f",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "773d177c8bfb6e8b728d131c9651fb6d113c82f6c96e7dd29d5e82512a1c0d68",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "7602aad9687aaf79b099ebaea8a892189432ac95bee722ac5c6329956f5ad44c",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "2cd05762185f33565ab308be682aca71e592d73feb19f93f4e1524e5570719d3",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "17782ec5cb56ec9d542abf57d7de5a1a9beb6a17a5f1c8fb7637886f446fcfcd",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "fafc1005081fe0ce69e9bdef11474e33a1b9006f86ed536050dbe4ce9e875463",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "cdf05457043f86817aadc6be013018ba7e9e8faf2644dac11c96c6d74fd30717",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "aa8308351ada1a472829ee7c439430ae743fc50d58c4e5378d6db6e60ba89a6f",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "256f4cd258cdf8a63ee30e75b68466cc9b13a9fa669817fa2c9e50f46935b194",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "33e62df23cd8d1e1514353db5d7cd4d9aa1d5724b5c52a59f61564329544ec6e",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "6a3f55ef8159b0a29040f5c33db21dc39ab3c23b5f04cdfd51f4da0b8803c0ef",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "fb1284303b7efb01439b8f1adc5603272eb2117932e0f8ba794f9adf26ebf182",
    );
}
