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
        "d6ae38a47549d89cd38a847374f55976589dcd7fbd98abd58f03ff174d8a708d",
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
        "faae6043abed593d19199dbc95f14b31d794b4bc3a16a40bd6d4b5b6da9dc500",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "8b291787eb080949b3705a80c0de4c9940ca9705e072cee8c2d6d470769a1f64",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "a4cc4f7fdddc6617596e854fefd85b09967cce168170300208ef4387cdd9cc9f",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "db9151bc0d6fc672ca9e02f32ac4bd40e035053bc312147b183472dd9c9f7e93",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "ddcc4f92d961a8b431170f20d207626bb269811ef3335fe27e04adc5f1f64af5",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "8ebb97536dd444cfb79289caa738001084c783aac12b2e0ea2d1d53628eba269",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "8e83a679cad16be962c6e40e2c69600bdf2dfab00596dd9334b6c0bceebd2e9d",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "89d99fc3d9dedbbd035683c30e57c216dc4e362cee3d0628eebd4907e02b21d0",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "75cf4aa2413dda111e6d2d2434bd4de46cfcbc83adf1e499e2fe8ad55a81e320",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "e68d3ec3adfe5a2e5559ae8b11a507c41752cd815851779f3affb3c9fa51d62b",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "dc92fcf491a5449d0a5199849aec83dac1f785272af2784ee7fb6c127db19196",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "21f2670675129e0c4a4f6e5f9d0246572ff1a670eacd579d8d75b0f210c609a1",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "48c8001fd950cb07a8bef81db0ddef9ee5b8d33e9de4dcb1c4ca37cf6260693a",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "ff3b50aeef43353e036514c22f61945ef118e6716df84876f858e6acc869b92e",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "54b0d41239e028bfe46aa551d23947438b08073514aa511f66ec6f836776db79",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "4c673c78bc6d3cfcc1d7195533215974052b9aa2a1ba4374d15c816e06059d3e",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "cb50dc6f850f73114fea6eeb3f03e584b746672035f7a59426709799553cd27e",
    );
}
