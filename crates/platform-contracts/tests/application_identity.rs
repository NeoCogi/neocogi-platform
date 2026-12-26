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
        "63586fa6cdccebc4f6d91d5172bbad4aea20b4bbd3d616663c475ac095406269",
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
        "06ec1466f658241316884e7a39073fcbe0da40d9160629d641e07467a8e7116d",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "8da4eb03b077d6a0a4a4328be0ceabc61be7fbdae85fc20396bae8d727c0df27",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "a157fd720507f57c960ea68a383a713409ff11a2b78894b8181633c42bdceeb4",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "d8059849410f5d581b6081ea261faaa9f7335c71054087dbb3eebc0eb47746d8",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "d1c69fc8f3f3fb45e8aeab04659fb31194cb73f39f6c5e61b7bb26bd8cfd5c7c",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "c83f5a6972406cc827a0762e00b808167f0d133e3ae6d166a6d643619f413e3e",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "68e409477594ca4f4b1f49e8fa3dff4c9f487553777697332a5de1acd145ea26",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "2d91bf578f31c9d50f82d8055013c994bc8b389ef7ed8934e54cf5c311726963",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "4e01bbcf0fb8d122e3c2b6322d8b1ef2d32ab9ee476a1721e85365243eff42f4",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "673997b35731e1363c1198623e9b38569c29ba2a95639b86f2fd6524aedec8b2",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "899d2b28682d10de2220e9ff57b30b72aeb133101663e1efaf3f30bfc6279574",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "c89e25d6a198bef653267d90a334cdf1244c12029965967d13a65504fcf07468",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "63805a089da9b3ce0e26c7c0eca3fea2714824249a157ead4470e82bc06dca19",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "5fe01c771ad808215d111e3a42cd88213127f9fdacca193937d08ac78506d84b",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "f66405224f1c6ae464f3c7553516539089f543444d8de13ff860cfcc5b0ee7ef",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "49eb325582215af84c3ff364209ca9f03ebcd91f5ee4612fcd03364da6b68b8e",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "caf0bd7a585834b5dcd4d5158785383882ad4f8ee40e310d01437907047ec290",
    );
}
