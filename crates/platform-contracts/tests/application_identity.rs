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
        "a1334c67a046d33c26c2f5f5641916b05848e3e9a099189ecb9a4815014cc742",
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
        "3acdd9078e3d2b86d4f45b1d40b06234787f5c1378d9a909e9e405c97de65dbc",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "6f488f63c9696acbd3ad6d3812a411d19ef64c7436351705cc32e8b86d930a91",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "c95dd4694827c071dd6ebc2a75258204cefcd5a19ab1a665135886ca7bb93c2f",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "195367cd4c284a2f55cc696a57d4d3c0dcc1749f2b1c2f220ec0304d47759703",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "28b87f78dcb3de977cf798daf400f9b03109e6c9c1db8328b28f5c20338730d6",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "6ce5650546978aca155c9d49b91dc3ae5280a8591b21c29e4806a70f0e1488a8",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "c700df1816106c26a56a12f6ea65db4a5535ab4ea3053a9ac08578861687b9b0",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "ed171412b959dd37d4a8e3369c017f9b2f63f558640fc4636573ca2f523fec0c",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "f68df84816a9adc1b30083822edf9a01c1618db33de4a010ea03fd8fca215cb9",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "291bf1fffa39ecaff8b22fadb15f0326bb7a1345a4fcf6c914123a377dff9752",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "748406701e923be49ba0efb1a0a63beb841d34d205b0331192528ca819cabedd",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "f0ee581fbaa68dde32e2c8b875961253d9095777d87173d7d721fcccdc734532",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "f5314922042ee2b885a0a4ac687af8c2a97d6e65d1aeb02ad1eec06552d8b6e7",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "f8c35516092e0afddecc1ac2620b3719bc4fb6fe3d0d887bc209cf247bfdf521",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "9719da2d654faa8a4ac00bb7c2bcb2d6b11e082f71eb72be2ef7f9a92ede9af5",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "1cc6ca3f5d1dc4421e0891c22c596e2b5eff1b84f07fec1af2d3f9a10c9a7576",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "94e3e2f576dcd32ffcc91f114e561d04abac4192c3991df99dd84564f03f82d1",
    );
}
