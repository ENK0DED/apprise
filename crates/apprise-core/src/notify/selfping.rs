//! Send an SMS to the phone registered with SelfPing.
use super::http_delivery::*;

pub struct SelfPing {
  apikey: String,
  verify: bool,
  tags: Vec<String>,
}

impl SelfPing {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let apikey = arg(url, "key").or_else(|| arg(url, "apikey")).or_else(|| url.host.clone())?;
    if !(22..=24).contains(&apikey.len()) || !apikey.bytes().all(|c| c.is_ascii_alphanumeric()) {
      return None;
    }
    Some(Self { apikey, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "SelfPing",
      service_url: Some("https://www.selfping.com/"),
      setup_url: Some("https://appriseit.com/services/selfping/"),
      protocols: vec!["selfping"],
      description: "Send an SMS to the phone registered with SelfPing.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for SelfPing {
  fn schemas(&self) -> &[&str] {
    &["selfping"]
  }
  fn service_name(&self) -> &str {
    "SelfPing"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["selfping".into(), self.apikey.clone()])
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn body_maxlen(&self) -> usize {
    1600
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.5
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let url = format!("{}/api/sms", service_base("https://www.selfping.com"));
    let req = build_client(self.verify)?.post(url).header("User-Agent", APP_ID).bearer_auth(&self.apikey).json(&json!({"message":ctx.body}));
    Ok(response(req, &[200]).await.is_some())
  }
}
