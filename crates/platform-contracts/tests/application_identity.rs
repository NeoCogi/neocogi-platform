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
        "fa8e17e5a05459aa10c85bdfa461258ccd631fcdffb6d27dcdab412d3ea182d9",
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
        "bb08ccc5b8bdd938625e067c681d341214ad211e97899bcf4160c3cd4f184a1b",
    );
    interface::<platform::IClipboardCompletionAbi>(
        "a1cac0e0f9505b3a8c29797173420770",
        "9c1761545b209eec0eb33607707f76008a06f08afa8fb85db507f26081de3758",
    );
    interface::<platform::IInputSinkAbi>(
        "ccada627a8475698953b7d2d94a3e30d",
        "248b3c733642426b8d234d817c7e1c94f77607aea5a09e7d4a8bc3ecea6542a5",
    );
    interface::<platform::INativePathAbi>(
        "2040b880a7225749a9066961165bbd00",
        "f4d96df43a622d37a904398142d45a023eba49493d110a26106de5b456ac5145",
    );
    interface::<platform::IPlatformWindowAbi>(
        "34a547abb4005e2681785aa94e7dc23e",
        "95d87efa366964040bca40244b8d07ffe2dfc9332d632d516bfa944d1a91f301",
    );
    interface::<platform::ITextClipboardAbi>(
        "5aea430e47b15253bbb648d0dd62c7de",
        "9fd9724f89967527f68003dcbcaf7528aab3f037651d8c700b347ccb97c36e33",
    );
    interface::<platform::IWindowCreationResultAbi>(
        "cc273efdda7e55debc5749ee96137038",
        "bd8792e7fa1347a1f50571e0195a3308fd2bc8bc5e16bd081ddefd22946516c3",
    );
    interface::<platform::PlatformAbi>(
        "b01992282d86560ab139a474f3d8faf6",
        "1468de712457b3161caf0d1f89f38f33549a34af0347f2d933f3240678f77c50",
    );
    check(
        assembly::MODULE_ID,
        &assembly::ABI_FINGERPRINT,
        "0efe651a59b154dfad40391db3c2d8f5",
        "9d56d1278370d70319315a2d9ed49a3b5266e79688a30847886c5db1d81396df",
    );
    check(
        backend::MODULE_ID,
        &backend::ABI_FINGERPRINT,
        "d0fab4e068775ab2934ebebe00a95c95",
        "25908000c95ec1b8de19493cf07a17d2aeb1ca15b4abb509ddd11eb6c9ae2073",
    );
    interface::<backend::IRenderBackendAbi>(
        "272c7b90f2b5596290e3a36e52f659fc",
        "b196ce24cd99ead450052dc19f3c941a5d2cae61c9476f9a561d5f6731796616",
    );
    interface::<backend::IRenderDeviceResultAbi>(
        "1dfcd69778a3532e8d1f804c1b78294a",
        "89958486438bf787f10162c13b11a3657ec82690705be716b60dbdedeb6a6e71",
    );
    interface::<abi::IRenderDeviceAbi>(
        "89699fd561565ab1a18acba74ee13999",
        "ab098400d6f5c5b4fc3d4974e669d342999dc970b4df8af247cad339422f6adb",
    );
    interface::<abi::IGpuGeometryAbi>(
        "b3f03a08ded15b019ff9035be180de39",
        "fb09e4f6874902aa75a79340da21f9606a1ae7844f2cd0b2276de98444416e01",
    );
    interface::<abi::IRenderEncoderAbi>(
        "8aa18939b80159358dedcbefc949973b",
        "6c5690faf45c42c40b6f57d201e61ed8d876b9ccd486c19396a5d6c5ea409cf9",
    );
    interface::<abi::IRenderHostAbi>(
        "c918ab16e1a45bf985c433ae7d93f8a3",
        "e3a3414a87f280457c679cec7098e2c20bf9d9efc29ed236515178f87368ecd7",
    );
    interface::<assembly::IWindowAttachmentFactoryAbi>(
        "76053a13815f54e5b25612b8ea9a7564",
        "496a84e672940f6228fb77b9a349d6d291e30ab0128370eea623a46f100f7734",
    );
}
