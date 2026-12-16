//! OpsiMate custom alerts share an ID between firing and resolution.
use crate::error::NotifyError;
use crate::notify::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, incident};
use crate::types::NotifyType;
use crate::utils::parse::{ParsedUrl, unquote};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct OpsiMate {
  key: String,
  host: String,
  secure: bool,
  port: u16,
  path: String,
  action: &'static str,
  severity: Option<&'static str>,
  dedup: Option<String>,
  click: Option<String>,
  labels: Value,
  verify_certificate: bool,
  tags: Vec<String>,
}
impl OpsiMate {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let arg = |k| url.get(k).filter(|s| !s.is_empty()).map(unquote);
    let key = arg("apikey").or_else(|| arg("token")).or_else(|| url.user.clone())?;
    let secure = url.schema == "opsimates";
    let mut labels = json!({"source":"apprise"});
    for (k, v) in &url.qsd_add {
      labels[unquote(k)] = json!(unquote(v));
    }
    let action = incident::match_choice(&["map", "trigger", "resolve"], arg("action").as_deref().unwrap_or("map"))?;
    let severity = match arg("severity") {
      Some(s) => Some(incident::match_choice(&["info", "warning", "critical"], &s)?),
      None => None,
    };
    Some(Self {
      key: crate::utils::qsd::validate_token(&key)?,
      host: url.verified_host()?,
      secure,
      port: url.port.unwrap_or(if secure { 443 } else { 80 }),
      path: url.path.trim_matches('/').into(),
      action,
      severity,
      dedup: arg("dedup"),
      click: arg("click"),
      labels,
      verify_certificate: url.verify_certificate(),
      tags: url.tags(),
    })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "OpsiMate",
      service_url: Some("https://opsimate.dev/"),
      setup_url: Some("https://appriseit.com/services/opsimate/"),
      protocols: vec!["opsimate", "opsimates"],
      description: "Raise or resolve an OpsiMate alert.",
      attachment_support: false,
    }
  }
  fn payload(&self, ctx: &NotifyContext) -> Value {
    let mut name = ctx.title.trim().to_owned();
    if name.is_empty() {
      name = incident::first_line(ctx.body.trim()).chars().take(self.title_maxlen()).collect();
    }
    let id = self.dedup.clone().unwrap_or_else(|| format!("apprise-{}", &incident::sha256_hex(&name.to_lowercase())[..16]));
    let resolved = self.action == "resolve" || self.action == "map" && ctx.notify_type == NotifyType::Success;
    let mut data = json!({"id":id,"alertName":name,"summary":ctx.body,"status":if resolved{"resolved"}else{"firing"},"tags":self.labels});
    if !resolved {
      data["severity"] = json!(self.severity.unwrap_or(match ctx.notify_type {
        NotifyType::Failure => "critical",
        NotifyType::Warning => "warning",
        _ => "info",
      }));
    }
    if let Some(link) = &self.click {
      data["links"] = json!([{"label":"Source","url":link}]);
    }
    data
  }
}
#[async_trait]
impl Notify for OpsiMate {
  fn request_rate_per_sec(&self) -> f64 {
    0.0
  }
  fn schemas(&self) -> &[&str] {
    &["opsimate", "opsimates"]
  }
  fn service_name(&self) -> &str {
    "OpsiMate"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }

  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec![
      if self.secure { "opsimates" } else { "opsimate" }.into(),
      self.key.clone(),
      self.host.clone(),
      self.port.to_string(),
      if self.path.is_empty() { String::new() } else { format!("/{}", self.path) },
    ])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let base = format!("{}://{}:{}/{}", if self.secure { "https" } else { "http" }, self.host, self.port, self.path);
    let endpoint = format!("{}/api/v1/alerts/custom", base.trim_end_matches('/'));
    let client = build_client(self.verify_certificate)?;
    crate::notify::throttle().await;
    let result = client
      .post(endpoint)
      .header("User-Agent", APP_ID)
      .header("Accept", "application/json")
      .header("x-api-token", &self.key)
      .json(&self.payload(ctx))
      .send()
      .await;
    match result {
      Ok(r) if matches!(r.status().as_u16(), 200..=202 | 204) => Ok(true),
      Ok(r) => {
        tracing::warn!("OpsiMate returned {}", r.status());
        Ok(false)
      }
      Err(_) => {
        tracing::warn!("Connection error sending OpsiMate alert.");
        Ok(false)
      }
    }
  }
}
#[cfg(test)]
mod tests {
  use super::*;
  use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, path},
  };
  #[tokio::test]
  async fn resolves_same_alert() {
    let server = MockServer::start().await;
    let url = server.uri().replace("http://", "opsimate://my%20key@") + "/prefix/?+env=test&severity=CRIT";
    let svc = OpsiMate::from_url(&ParsedUrl::parse(&url).unwrap()).unwrap();
    let mut ctx = NotifyContext { body: " Job \nbody".into(), ..Default::default() };
    let firing = svc.payload(&ctx);
    assert_eq!(firing["severity"], "critical");
    ctx.notify_type = NotifyType::Success;
    ctx.title = "JOB".into();
    Mock::given(path("/prefix/api/v1/alerts/custom"))
      .and(header("x-api-token", "my key"))
      .and(body_json(json!({"id":firing["id"],"alertName":"JOB","summary":" Job \nbody","status":"resolved","tags":{"source":"apprise","env":"test"}})))
      .respond_with(ResponseTemplate::new(204))
      .expect(1)
      .mount(&server)
      .await;
    assert!(svc.send(&ctx).await.unwrap());
  }
}
