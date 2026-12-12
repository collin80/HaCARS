//! Software updates for ECUs: an image with a version and a signature.
//!
//! An ECU installs an image only if the signature is the maker's. Unlocking the
//! ECU isn't enough, because the rule for that is in every workshop.
//!
//! Real cars check a **public-key** signature, so that nothing read out of an ECU
//! helps to make one. `can_core` has no such thing, so a MAC stands in for it, with
//! a key that the simulated ECUs have no way to reveal.

use can_core::MacKey;

use crate::rng::SimRng;

/// The whole image: a header, the software, and the signature.
pub const IMAGE_LEN: usize = 1024;
const SIGNATURE_LEN: usize = 16;
const MAGIC: &[u8; 4] = b"KNIC";
const VERSION_LEN: usize = 12;

/// Stands in for the maker's signing key.
fn maker_key() -> MacKey {
    MacKey::new(*b"Kestrel signing.")
}

/// Where an ECU takes a new image, for RequestDownload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareRegion {
    pub address: u32,
    pub size: u32,
}

/// A signed image with the given version. What's between is made up.
pub fn signed_image(version: &str) -> Vec<u8> {
    let mut name = [0; VERSION_LEN];
    name[..version.len()].copy_from_slice(version.as_bytes());
    let mut image = [&MAGIC[..], &name].concat();
    let mut rng = SimRng::new(0xF1A5);
    while image.len() < IMAGE_LEN - SIGNATURE_LEN {
        image.push(rng.below(256) as u8);
    }
    let signature = maker_key().cmac(&image);
    image.extend(signature);
    image
}

/// The version in an image, if the maker signed it.
pub fn verified_version(image: &[u8]) -> Option<String> {
    let (signed, signature) = image.split_at_checked(image.len().checked_sub(SIGNATURE_LEN)?)?;
    if signature != maker_key().cmac(signed) {
        return None;
    }
    let name = signed.strip_prefix(MAGIC)?.get(..VERSION_LEN)?;
    let name: Vec<u8> = name.iter().copied().take_while(|&b| b != 0).collect();
    String::from_utf8(name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_change_breaks_the_signature() {
        let image = signed_image("IC 9.99");
        assert_eq!(image.len(), IMAGE_LEN);
        assert_eq!(verified_version(&image).as_deref(), Some("IC 9.99"));
        for i in [0, 5, 500, IMAGE_LEN - 1] {
            let mut bad = image.clone();
            bad[i] ^= 1;
            assert_eq!(verified_version(&bad), None, "byte {i}");
        }
        assert_eq!(verified_version(&image[..1000]), None);
        assert_eq!(verified_version(&[]), None);
    }
}
