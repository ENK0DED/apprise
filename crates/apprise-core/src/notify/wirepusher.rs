//! Send batched WirePusher notifications.
use super::http_delivery::*;

pub struct WirePusher {
  devices: Vec<String>,
  options: Value,
  password: Option<String>,
  verify: bool,
  tags: Vec<String>,
}
impl WirePusher {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut parts = url.path_parts.clone();
    parts.extend(url.host.clone());
    let devices = targets(url, &parts).into_iter().filter(|s| (4..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())).collect();
    let mut options = json!({});
    match choice(&arg(url, "priority").unwrap_or_else(|| "normal".into()), &["normal", "emergency"])? {
      "emergency" => {
        options["priority"] = json!("emergency");
        if let Some(v) = arg(url, "callback") {
          options["callback"] = json!(v);
        }
      }
      "" | "normal" => {}
      _ => return None,
    }
    for name in ["type", "image_url"] {
      if let Some(v) = arg(url, name) {
        options[name] = json!(v);
      }
    }
    if let Some(v) = arg(url, "action").or_else(|| arg(url, "click")) {
      options["action"] = json!(v);
    }
    let password = arg(url, "password");

    Some(Self { devices, options, password, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "WirePusher",
      service_url: Some("https://wirepusher.com/"),
      setup_url: Some("https://appriseit.com/services/wirepusher/"),
      protocols: vec!["wirepusher"],
      description: "Send batched WirePusher notifications.",
      attachment_support: false,
    }
  }
}

// WirePusher specifies the first 16 bytes of SHA-1 and a custom base64 alphabet.
fn encrypt(text: &str, password: &str, iv: &[u8; 16]) -> String {
  use base64::Engine;
  use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
  use sha1::{Digest, Sha1};
  let key = Sha1::digest(password.as_bytes());
  let bytes =
    cbc::Encryptor::<aes_gcm::aes::Aes128>::new_from_slices(&key[..16], iv).expect("fixed key and IV lengths").encrypt_padded_vec::<Pkcs7>(text.as_bytes());
  base64::engine::general_purpose::STANDARD.encode(bytes).replace('+', "-").replace('/', ".").replace('=', "_")
}

#[async_trait]
impl Notify for WirePusher {
  fn schemas(&self) -> &[&str] {
    &["wirepusher"]
  }
  fn service_name(&self) -> &str {
    "WirePusher"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.2
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["wirepusher".into()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut data = self.options.clone();
    let title = if ctx.title.is_empty() { &ctx.asset.app_desc } else { &ctx.title };
    if let Some(password) = &self.password {
      let iv = rand::random::<[u8; 16]>();
      data["iv"] = json!(hex::encode(iv));
      data["title"] = json!(encrypt(title, password, &iv));
      data["message"] = json!(encrypt(&ctx.body, password, &iv));
    } else {
      data["title"] = json!(title);
      data["message"] = json!(ctx.body);
    }
    let mut ok = !self.devices.is_empty();
    let devices = self.devices.iter().map(String::as_str).filter(|s| pending(s)).collect::<Vec<_>>();
    for batch in devices.chunks(5) {
      data["id"] = json!(batch.join(","));
      let req = client.post(format!("{}/send", service_base("https://wirepusher.com"))).header("User-Agent", APP_ID).form(&data);
      let reply = response(req, &[200]).await.unwrap_or_default();
      for id in batch {
        ok &= record(id, reply["results"][*id] == "success");
      }
    }
    Ok(ok)
  }
}

#[test]
fn encryption_vector() {
  assert_eq!(encrypt("Door left open", "secret", &std::array::from_fn(|i| i as u8)), "rZ9F6rZ4-V-4qOYi2hSWXA__");
}
