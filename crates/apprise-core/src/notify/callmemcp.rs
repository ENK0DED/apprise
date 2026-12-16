//! Send a text to a CallMeMCP number.
use super::http_delivery::*;

pub struct CallMeMcp {
  number: String,
  verify: bool,
  tags: Vec<String>,
}
impl CallMeMcp {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut number = arg(url, "to").or_else(|| url.host.clone())?;
    number.retain(|c| !c.is_whitespace() && !"().-".contains(c));
    if number.len() != 10 || number.starts_with('0') || !number.bytes().all(|b| b.is_ascii_digit()) {
      return None;
    }

    Some(Self { number, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "CallMeMCP",
      service_url: Some("https://callmemcp.com/"),
      setup_url: Some("https://appriseit.com/services/callmemcp/"),
      protocols: vec!["callmemcp"],
      description: "Send a text to a CallMeMCP number.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for CallMeMcp {
  fn schemas(&self) -> &[&str] {
    &["callmemcp"]
  }
  fn service_name(&self) -> &str {
    "CallMeMCP"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    2000
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.2
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["callmemcp".into(), self.number.clone()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut payload = json!({"to":self.number,"body":ctx.body});
    if !ctx.asset.app_id.is_empty() {
      payload["from"] = json!(ctx.asset.app_id.chars().take(80).collect::<String>());
    }
    let req =
      client.post(format!("{}/text", service_base("https://callmemcp.com"))).header("User-Agent", APP_ID).header("Accept", "application/json").json(&payload);
    Ok(response(req, &[200]).await.is_some_and(|r| r["delivered"] == true))
  }
}
