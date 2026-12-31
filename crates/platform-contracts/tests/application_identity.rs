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
        "06bc3677fa0a436a8d5c1b5fdef363b9b59a110930bf19402ccb9561efb350e7",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "b18152937ba5a6cc524194288784b4f86fc20647ee0e34b0c5eef5ea0a2cb4d2",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "14c9d21f249483b961a04dcaba36ac5e902aa283ca9d7b871d4badac7982754d",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "3b8dda21b52a48bdbb72e3dce85ea312c66a9524cdffdba1320760bb7ed071a6",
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
        "df328eb06b2bcee9be58ad4c84a5fd23bb362c162cfb43532cbb3de087fd2336",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "27c425910f166910372f46bfc6d452deb55ce5fe871c2392925212d10614d289",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "e96fe579c81585f7e00c4e8451e3bb323019974b48f0e6b5947ab576a19d0dc3",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "476d4630527d647188d197057c6ba25973832a29f99edee43a495a5b202136de",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "91fd81ab14ff41286e7792329066e01f64f19a6bb48005056dee7635c8c74f2c",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "688aa02ec64a61879ecc25236510329cf9439be4fac8ac1e486902e0e6263a37",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "086aeec688a8bc122ec822436aea56ec5ac21e8d52831932db9a32c534e89de2",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "d468d50f0abed967d2d3da14df7e93d1981b4287be5106a392a0ead116697982",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "d9f9e3560a994c054a3a875a4f94d68c88bfd6e6853796f58f5508b9c2a925f6",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "1f9d18859ab355df98611efc64c8e1f5dd0cab934aa697446082d7784ec3d2c0",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "18a8e9a711c4c51e263f095505a5ab7a32e79886840705e6a6895e99350a3a3a",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "e03b56514b67793752b5b7383e8d96d8d0bf75bab426c4d45c24cd6775e8e504",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "3696067ca4c5d57e5fba06b9a33d24a22954aab8a464ee054dcfd3bda18a6d8a",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "4d1aa58644b8c7a33306e55b9fa98cb187b2cb31376fb068964881d1b540f115",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "8de300a8a3adfb191baf891e19cb5d57e597a61d288b766b953395e0700e8a86",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "708682a50654448a62535541e34f6bae6bdce10d30b71e242470d2b15f9e7fea",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "dd106b39dd331e1dddf58d6a499c2a3d02c3120673f2f5e085fbe771b68fdd6b",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "462a5f3e5e7f07fb94cc9b40781508573ba98318327b30be03d0cc0e4cd69bb5",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "1601b4228eb748f1c31982a9b9e3e0b318e99ee45c28ae96de375d4716318b5b",
    );
}
