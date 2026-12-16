use ring::hkdf;

struct HkdfLen(usize);

impl hkdf::KeyType for HkdfLen {
  fn len(&self) -> usize {
    self.0
  }
}

pub(crate) fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, ring::error::Unspecified> {
  let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
  let info = [info];
  let okm = prk.expand(&info, HkdfLen(len))?;
  let mut out = vec![0u8; len];
  okm.fill(&mut out)?;
  Ok(out)
}
