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
        "ccd34fe43dc483554c861c5e457b8320382ecb8447cc9c690e6874ab6ff7a424",
    );
    interface::<ir::IShaderProgramV3Abi>(
        "a9ddc0c2c74b5e99bda48a18e4370246",
        "2a2d2d692cc44bbbfbee03dc836a81680dcf724492d2e119d75c3714c7cf9bf5",
    );
    interface::<ir::IShaderWriterV3Abi>(
        "27d7cfce3aab522bbf895117bd1d0eff",
        "0668def622829fff3fbaf216671e3e77032694953a7f43701458f368282013c9",
    );
    check(
        abi::MODULE_ID,
        &abi::ABI_FINGERPRINT,
        "16269f0d14645911a05dcd75278f4ec2",
        "6c356fcdd1da3140d90c1a36555001762226416683927141a9c4fc106cc74d06",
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
        "bdc2bb1f0fb5cd87d53b8c296d59c94fa76e0429944685e5dd7ec8dafa3645ea",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "248b86cd40c1b378ac33a07d426f5e32a6fb31727b6b372905a41554727f1b85",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "1afbb1ff76407f642c044b158996db6f911e2e711287332c2023a97f0f2d4d3a",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "c06aed9ea23db7f460ea9780469cdad711434ffb925e689a38b8bd061bb0c8bf",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "3230d966f6507b621ebaa649aa35b3a5eb011ab746119e0f788c57608cb8f6a6",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "d4b8224017d0558734f168201f37462d098be6c623c1df78fee978ec61445c05",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "f13948cb42904d5f4d59c9d9d07e4597557f95fdf2d58a6f28e3ac3f298450da",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "ade47d03ea009c751da092601e82ddcaee317670705ed33897aef947cc3df572",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "5299b4c3b49eb56ed0f7cc30c4ac2341920de63bf49d13bc5ccf07c7357d53e1",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "3660d81b96d54506037ec480f46368604bbf28f3ed44fd5e82ca32ad7f239de3",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "46ea96be5ffbf43f1b39409bdff66dd80cf8d866f031dc7444dcc22ca1b5a60a",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "b00e57f2cc8d2cd2357763794a18e65dd89c893c292a7f8179a84b1e25361823",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "dd8b9c32b7c24bf560fff3d5b4a1d748173cfd646c2c51bef3b725ac38da0214",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "3677fdc027f9e43f90dd15b52b75dca723e0a887a80e3da206eeee95892fc27a",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "b1a9dce1964dea24b713f453b6d76dcad16aa20a688f341c1eb2e2278c2f9310",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "41ad91e8b579a7128ffaf55dbeca00ecdb90a92860d6d55e8893f0f46045c272",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "dd16ee53240e20e1b1dae74659a99a8c50a2c355868ff6a1c9bcf767415049c2",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "f5f7c80d8da0a7e6650edee721101c87b36a139388f2b5b3176d597b34a4764a",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "ced5ca45b84081a4256eea58b85f36463ec21e16253c8e10e7db5e5b221c3556",
    );
}
