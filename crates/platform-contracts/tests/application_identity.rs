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
        "85c6cb3aa22ae3363629782233d0d12878a3bb114854033063446d6ddb0c2d24",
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
        "7d9f33d93ef1cf357d64fb8c556e66b8205b66c380b0fd30639547a876449486",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "7d1c05ef7048b3ed504e9b288c3409c423cab0d2358c6c77bbd5f3803c8e1ceb",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "1387e9ee621edeabb9e0c228a615f674d83b1da10d653c71bb62145832e7aaa2",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "d42f2af60cb2ebad9521d3c6aa1b300fd96ebce997a3c139832720c4cae74aeb",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "f090eed4c5f0bf9373610d78f76f06804c7255304628f7f0458e5e62eadbf397",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "f8678136a28e6d3d16cd59a665c208955126d06f98ca89509de13b794e352398",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "f95ed6c5906247dad4661b74e0b0c88f6c77d8f9d6499b1e453900c59fbd997c",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "e311ad1a61b8c0c852d73af2dbc9e7efc868a48f8656eb50b1ff4164159fb6de",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "089ba9520363b8cdf67da609a2f2cfd5fb42b09e57e187088dc32d0b8450971a",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "7618e543f3881f0aacb4b2b233959c6da0a57c71a97afd48ea24bc573be7686d",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "810bbd84f7ca7dac55d8a570688fa6de397c323542d21b858278cec043d13837",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "11973a981e86b93e878e3000f32f75c4f4d9a9e51c391f68680a5ddc326aed24",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "5fc6b45543c0f448a0e811f9e0c38f51e690d4521bd4918f755d6252a00da845",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "92a1166351de42c0ca6d510fea4db76a7681adf15de5e201a1094ee7a055f176",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "924db862d2ad90d3f1c1e9383eaf8990bf81798a368f27d046ac90972ecf9066",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "dbeddbb3fbf2d42f82e7909bb1101c4e44d3646eedb166354901c91b565e8eb3",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "512bdef6271b592bc4f15d6d534bb367f4b8294e051c1e35ca0fbb328805533e",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "ca0c6960e2ec5846f3078181ec24ef795e1f8f0f5d4e6f0441cecae9e134bef0",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "448293150c622465ae7b6586451a2725ee8717bd2dd81c1df03c6a5afe154d65",
    );
}
