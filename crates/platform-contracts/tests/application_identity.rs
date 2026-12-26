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
        "d965e7251db332b82ebdaf15344c703da7c2f0614904f81d0d455db876f41ff3",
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
        "dfd5f6ba910854bbda608fe5a37676b922a97038175c8c65ae46900ee74b677d",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "6932ff3218b47b56b3c158287151a7b9b708f90a3600328769907e787bb23418",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "9ceb1fb0f6d957ebed0a1187296c454eaf92aa361dbcb5c73644fd1254ce5cb2",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "806cea29829d84c91c89b4caa0cf34048514319829fba761e7f43613fbb96603",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "fc516d375d629959bcde45ee011cb703892d48672ec759cfa8eb9e40d2a3c72b",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "abf1e65cf89c90582e521db74a72e7944ea16bcffe7dd55eef382fce7c5bb382",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "de8476d7daf03b28d2d630f49638612e0786eeb4990721f4c478ba59ad21d6f0",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "2695a5ee55cc3c67f8e9e873df7a8ec1cfea6be4dd3f95be3f9548ffc8ba91cc",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "ea11383dcdb61e7febd2727be056e8b50b1ca070921104226ea473a7ee806769",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "e0446bb0a3a27af4d8faa0d2c71610d4af32494aaca352054730a3a0ca8246a7",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "a18201b9f9437abe53a74e927338a5f081992476f7ad63639e366edb98a65ce6",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "3f89490da3913460640084b0d40bc5d14914e99633515ad0762923568c4dcbe0",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "cdbea10a499d43969ce20283913e46b2d342455bdbc13d62f72aa9a9d70a0046",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "9b0e27682a15aac4400b8ec73c2eec966435f4b015f8683ae5e72fe36d3c4184",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "c2c0b225ea2b90cb76f309d806fd976ad8927548a0ab6c9498b6ac1682714816",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "4221e29d3525406cfd6bbdf175b3272a0e1c3be1bc77ef3efeaad0b70d2bf14d",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "027f261bab9694cd27cd9b5dd47f41fe3b23770d9e50d46c7b204f37ad6e745d",
    );
}
