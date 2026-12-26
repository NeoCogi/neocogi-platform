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
        "f649280b28f4cd6ee6b03571a19b07170b12a3bd022e09ef98f7e7ea1a5f6379",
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
        "10f6be1eca393b7d4e3c76ded5588418b1e57874729d8408f9de70af86d2ff9a",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "eb2bbce98a3d0251ac17d2eb277dabfa39e50c138cf227ff35529ac34193cbff",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "6c574b15bf34cad5a228f7075cc308adf8463f2197dd4f18aa5de147518cadfc",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "d49f35c2b385b61ff1af93ea48a7ac1cd74969cd416f4ad2639a599c33fa3b5b",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "0502c9ab808fe7960bdf137931918fde8a10a6b97a1a0781ddf74aadd25cdeef",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "748ce519b091fd808e033555515bbeb62c9f4d086fe56971336154d9825b3123",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "d69727b9ce481c9ac52955bfcf83adc3fbb457713df548a54ad72bbd201b9c90",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "75265a4b2c35f7d4870d5112ef31cb01294e0343aa1382f3b1581c7c5e272d75",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "6de8cdaf2b5a70411dbe281c9fcd6dd0610f7c16303d0eca2b3b5a3bb47808da",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "3080aa0e723acd249eef850133c028fa546c57fb7871bde53a54792079705f33",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "0e3f77c9e3651c1118c2678e00a69f9658cef6281987409e3624bfe4d537750f",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "253c47144280c92d8a3d121e8ccc0bd55316887e6c6cca71c160f971b06c2994",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "38c71e20fad1fcfa8a82341e398bf5b3174b7e1fd4e34e7191bfc1fad3e4cbf2",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "c7cb2c2ffa001b64a4b352f96aed7cdcef27ab44179d8add8c768e2a63e9c35b",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "9219c0dfb38530ab5fb72472b8bf90e0192e4135b1a37fa2a5d0effd7c1eea17",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "cb2c51d75de35f131451e30f3d149ef973874822d9bfead61d59e779879eab92",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "0c6057d51e58a01fd46999b60f3ac0c0275586cd3f0621a85918d0ccb9aeab35",
    );
}
