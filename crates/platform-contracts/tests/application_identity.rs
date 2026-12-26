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
        "89ecd3632b3337ac51267bf02cf00f1605cd937b713859b72122172e4cf28e39",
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
        "b36f27df2d82ec22314b720dc8f155ac248032b4c71153d7718da5b3852fc93d",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "599b1699eeb689d55de7fffe9e5242994b66856db6801d69df59a858dfd9d1d9",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "11dc0b665784880dd5e53a754090fac813f10784d3808c1e2065ce34b5486ea6",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "9fe0460bfcbc613e13b49991b3aa819569fb8049625831c454014cde1327e54a",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "58b20b5323b998c66b2fb59687260fc099f53b911b2001c20e4fa526aa8645f6",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "bd20442e1fd5912d8024a32bcc764be396141a085d78274561b066d319951f7c",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "b3e445d49cb6d6878553724cef81dd5addc044fb061362a8bc6f18da160fd200",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "9cb41854b1b8b084d5dc2dbf8b26b7a062b68ff91ae71d287e30e5155ca41435",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "39093af547a5c939c333271284aef9b56659da02adf060a5829bf7966019f9b7",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "6a8dea64696449e902e480b8c52ff8f49462d8abca1984e0fa3ac495798b9b72",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "b0456a47bb6bb7e9f28a5b33358b3cea8ccbc4c576f4d0682dae9d205dff9361",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "f62ce22f75569a9804c43c5a369c6903afee85629ee27ac52e9708ed6c0d98d3",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "1c1b2903dbf6d13f2b91bc3a0a68363d7f52350aa4a594bf27118d03087c8c78",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "28f2c1db9b8ccac0d98aea3aa2d6401adbebbdac63a5f86812ea33e24a520fdb",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "8de63e742e7c1a989a03f4311a65b97578efbbcef080fb03046ae2c2a847171b",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "e4dd703bd37f63e942cf56495f30e4cc3c06c622fefdacc4b5610c4b7d905d43",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "7691d0fd5d0cc4801eaa8343c74b593971ac1672b4a459ef4d1eabcaa011c946",
    );
}
