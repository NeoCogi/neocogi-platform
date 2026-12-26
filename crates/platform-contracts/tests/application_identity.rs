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
        "e66efdc30edeefe1d41092d7a63c62f1ae47502b12835eebee6c61f771ea0f23",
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
        "41ca023fdefaac9a3062211b2133a1c66b213b0d06466c70e4568c3a9c0e4b2e",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "9d18f9a92358c7c95cc1680e08181c1473db2aece9ddd3d96dcc6fd68061b862",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "53dc5febeae001a4e6da978be6686041947ddcecc782d2a14ffc79cdba734f91",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "6ea906b91a9855e461b2aea13bc9cdf0b8807228506828246d3503b9a9bcd19b",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "7741fe1d18b6b72f1a8d9753b2d6ca62934e4e54801d4e0c0972e7cb0b9a6df9",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "fa2635437bed2d9e9fe0c2018cce4d83b639b697885562d484c8b2fdc5f78856",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "5c3b0f09d4a72e37cc73e21bd18596afc8519541e81c8f921bce9979044731b7",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "36bc504e810e8401aa00ad5dba081ffbb16b776eca896cd836c5a151aa614fb3",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "adbbd2c6c7079a9b2cf72287b985616fb458bfbd172cdc6841645d82e98706de",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "7e0790657de65e06a8b1848c3fbf05abbd51e890364a08fdb325376ca961f2b5",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "0e3cc692bd3b0ab08a1fdc8fdf0a05d9ec2351efefe177ab6b026899d3d18f0f",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "3ad465fbe2a9821d9247067b60df3f4b0f0ee0b451d17905d3676c45bd1edf5f",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "7cf166e594d8bad038375802a9e8189a8e1040fd85e3b05b8373a5726a172e6a",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "67b900bd9c66dc639dce44137047caa0cb23f8163749747b24ec8e6df6592b05",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "fc4f29464d6805e067ddf3cce7ca07e637552bdbcea68e3b641302d8d6313ff5",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "e86ab917815b5be9e0c295a7cf0a5c41baab19cf2be399723759d4fcbe8b0d7d",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "c9892c02511fcd8de6ceeab9ad7e51d5366116a69c664648cfd3cca0d5c6643f",
    );
}
