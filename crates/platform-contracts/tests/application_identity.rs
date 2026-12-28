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
        "7e9e6adbdd45cf24a32461bdf1edb98441cabca3e4fede71491b836fb7fbc958",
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
        "c03b96f5d9d22ea289b618ef64c73702b3c459c4c58e942bf46da6f3648abc57",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "3b2c410978eb28d593428446d2b1b04aeb446746896b8dfbc65853832f6772b3",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "b35933c8e51179e0aee0c7c189361af0a5e77b1aff18a38cc9ff38b15c5f7b05",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "985cc711043251a9b84302cd8a57502af38b540c98e46bd85da7b3f6f5073474",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "02fa9bafa9c24f1fd3b14716a5f545a6a2527b3753d0e4ad5cd011d4e9a94402",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "6fd815b39c3a271f74f3c6952bc78096c4834bf8e3fe8beb2739c88906a4fa3f",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "fc57cf5c3c60d8ece8216f636e1113347f85a5520d731bd95004c39d72645759",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "d8465bc789225c34e0c4601e584a41edb2e1a779f0cc3d945d72206ccbbd0b53",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "f1091d70da7d0ec3eed8fdd1fa3d8aec0852f696b099db1de514c07c9e3d916f",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "95ba57845b968cb9b9ed9b7f3fe7b17b1ab27758936ec9ebee0cba13d23d483e",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "b6bc8c28e29f4547cbaceeee566b2971e88fa652c2cd478b3372227e282d324b",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "ee42e3dc89b2ca99e409356f3872c90cb833bcb44b63455e6747f7ac1d4a60a8",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "efe58b5f4f6bb6b9f850a36718860e8db06cce69709c7725923c7c02a8067347",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "3a25964dac63009ee9442579f0e75309bc43e6a2b33069344f2abe97a770ef3d",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "70e570f68e1bffdb1abc1799e768d65e7b10f7d64f7213c1947888772724869b",
    );
    interface::<abi::IRenderCompletionAbi>(
        "efc5fb6a03a5546992746e68a83c8c73",
        "6becbc54bd3af00ab342fc0a8be4b5e3181bb4e490b0803156025413f5b78c0b",
    );
    interface::<abi::IRenderSurfaceAbi>(
        "5a2cbcd4598351b49fd86ad07bb42a58",
        "659b0b203d81ad4f092701567f7b853f68deffeb221df1ce856673ad1cbc6c10",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "4196f2513348d65b47f45ac5f60295feda04979bcf394f0185b63958c860a922",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "f4fcf12b991b9d41a562cfbb9831e78fef76eb12d88ba80ce661f766e9421e58",
    );
}
