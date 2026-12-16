//! AWS End User Messaging Social. Upload media once for all recipients.
use crate::error::NotifyError;
use crate::notify::{APP_ID, Attachment, Notify, NotifyContext, ServiceDetails, build_client, service_base};
use crate::utils::{
  aws::{SigV4Request, match_region, sign, sign_s3},
  parse::{ParsedUrl, unquote},
  phone::{is_phone_no, parse_phone_no},
  qsd::validate_token,
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Client, Method, Response};
use serde_json::{Value, json};
use std::collections::BTreeMap;

enum Parameter {
  Body,
  Type,
  Text(String),
}
struct Template {
  name: String,
  language: String,
  named: bool,
  parameters: BTreeMap<String, Parameter>,
}
impl Template {
  fn render(&self, ctx: &NotifyContext) -> Value {
    let mut template = json!({"name":self.name,"language":{"code":self.language}});
    if !self.parameters.is_empty() {
      let mut sorted: Vec<_> = self.parameters.iter().collect();
      // Positive integer keys are sorted numerically, including those above 9.
      if !self.named {
        sorted.sort_by_key(|(k, _)| k.len());
      }
      let params: Vec<_> = sorted
        .into_iter()
        .map(|(key, value)| {
          let text = match value {
            Parameter::Body => ctx.body.as_str(),
            Parameter::Type => ctx.notify_type.as_str(),
            Parameter::Text(s) => s.as_str(),
          };
          let mut param = json!({"type":"text","text":text});
          if self.named {
            param["parameter_name"] = json!(key);
          }
          param
        })
        .collect();
      template["components"] = json!([{"type":"body","parameters":params}]);
    }
    json!({"type":"template","template":template})
  }
}
pub struct AwsWhatsApp {
  access: String,
  secret: String,
  region: String,
  phone: String,
  session: Option<String>,
  targets: Vec<String>,
  bucket: Option<String>,
  template: Option<Template>,
  verify_certificate: bool,
  tags: Vec<String>,
}
impl AwsWhatsApp {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let option = |k| url.get(k).filter(|s| !s.is_empty()).map(unquote);
    let access = validate_token(&option("key").or_else(|| option("access")).or_else(|| url.host.clone())?)?;
    let path = &url.path_parts;
    // YAML can supply every argument independently of the URL.
    let index = path.iter().position(|v| match_region(v).is_some());
    let secret = validate_token(&option("secret").or_else(|| index.map(|i| path[..i].join("/")))?)?;
    let region = match_region(&option("region").or_else(|| index.map(|i| path[i].clone()))?)?;
    let phone = url.kwarg("from_phone_id").map(str::to_string).or_else(|| index.and_then(|i| path.get(i + 1).cloned()))?;
    let lower = phone.to_ascii_lowercase();
    let id = lower.strip_prefix("phone-number-id-")?;
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
      return None;
    }
    let session = option("token").or_else(|| url.user.clone());
    let mut raw = index.and_then(|i| path.get(i + 2..)).unwrap_or_default().to_vec();
    if let Some(to) = url.get("to") {
      raw.extend(parse_phone_no(&[to]));
    }
    let targets = parse_phone_no(&raw)
      .iter()
      .filter_map(|s| {
        is_phone_no(s, 10).map(|p| format!("+{}", p.full)).or_else(|| {
          tracing::warn!("Dropped an invalid AWS WhatsApp phone number.");
          None
        })
      })
      .collect();
    let bucket = option("bucket");
    if let Some(b) = &bucket
      && (!(3..=63).contains(&b.len()) || b.starts_with('-') || b.ends_with('-') || !b.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
    {
      return None;
    }
    let language = option("lang").unwrap_or_else(|| "en_US".into());
    if language.chars().any(|c| c.is_ascii_digit() || c.is_whitespace()) {
      return None;
    }
    let mut named = None;
    let mut parameters = BTreeMap::new();
    for (key, value) in &url.qsd_colon {
      let (index, param) = match key.to_ascii_lowercase().as_str() {
        "body" => (value, Parameter::Body),
        "type" => (value, Parameter::Type),
        _ => (key, Parameter::Text(value.clone())),
      };
      let first = index.bytes().next()?;
      let is_name = first.is_ascii_lowercase() || first == b'_';
      if (is_name && !index.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'))
        || (!is_name && (first == b'0' || !index.bytes().all(|c| c.is_ascii_digit())))
      {
        return None;
      }
      if named.replace(is_name).is_some_and(|v| v != is_name) || parameters.insert(index.clone(), param).is_some() {
        return None;
      }
    }
    let name = option("template");
    if name.as_ref().is_some_and(|v| v.contains(char::is_whitespace)) {
      return None;
    }
    let template = name.map(|name| Template { name, language, named: named.unwrap_or(false), parameters });
    Some(Self { access, secret, session, region, phone, targets, template, bucket, verify_certificate: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "AWS End User Messaging Social (WhatsApp)",
      service_url: Some("https://aws.amazon.com/end-user-messaging/"),
      setup_url: Some("https://appriseit.com/services/awswhatsapp/"),
      protocols: vec!["awswhatsapp"],
      description: "Send WhatsApp messages and media through AWS.",
      attachment_support: true,
    }
  }
  async fn request(&self, client: &Client, method: Method, path: &str, content_type: &str, body: Vec<u8>) -> Option<Response> {
    let s3 = method != Method::POST;
    let (host, service) = if s3 {
      (format!("{}.s3.{}.amazonaws.com", self.bucket.as_ref()?, self.region), "s3")
    } else {
      (format!("social-messaging.{}.amazonaws.com", self.region), "social-messaging")
    };
    let url = format!("{}{path}", service_base(&format!("https://{host}")));
    let req = SigV4Request {
      method: method.as_str(),
      host: &host,
      uri: path,
      query: "",
      body: &body,
      content_type,
      access_key: &self.access,
      secret_key: &self.secret,
      session_token: self.session.as_deref(),
      region: &self.region,
      service,
    };
    crate::notify::throttle().await;
    let signed = if s3 { sign_s3(&req, chrono::Utc::now()) } else { sign(&req, chrono::Utc::now()) };
    let mut request =
      client.request(method, url).header("User-Agent", APP_ID).header("Authorization", signed.authorization).header("X-Amz-Date", signed.amz_date);
    if s3 {
      request = request.header("X-Amz-Content-Sha256", "UNSIGNED-PAYLOAD");
    }
    if !content_type.is_empty() {
      request = request.header("Content-Type", content_type);
    }
    if let Some(token) = &self.session {
      request = request.header("X-Amz-Security-Token", token);
    }
    match request.body(body).send().await {
      Ok(r) if r.status() == 200 || s3 && r.status() == 204 => Some(r),
      Ok(r) => {
        tracing::warn!("AWS {service} returned {}", r.status());
        None
      }
      Err(_) => {
        tracing::warn!("Connection error sending AWS {service} request.");
        None
      }
    }
  }
  async fn post(&self, client: &Client, path: &str, payload: Value) -> Option<Response> {
    self.request(client, Method::POST, path, "application/json", payload.to_string().into_bytes()).await
  }
  async fn upload(&self, client: &Client, a: &Attachment) -> Option<Value> {
    let bucket = self.bucket.as_ref()?;
    let key = format!("apprise/{}", super::apprise_api::uuid4().replace('-', ""));
    let path = format!("/{key}");
    self.request(client, Method::PUT, &path, &a.mime_type, a.data.clone()).await?;
    let data = json!({"originationPhoneNumberId":self.phone,"sourceS3File":{"bucketName":bucket,"key":key}});
    let result = self.post(client, "/v1/whatsapp/media", data).await;
    // Always attempt cleanup, even when the media endpoint rejected the file.
    if self.request(client, Method::DELETE, &path, "", Vec::new()).await.is_none() {
      tracing::warn!("Could not remove temporary AWS WhatsApp media from S3.");
    }
    let media = result?.json::<Value>().await.ok()?;
    let Some(id) = media["mediaId"].as_str().filter(|v| !v.is_empty()) else {
      tracing::warn!("AWS WhatsApp did not return a media ID.");
      return None;
    };
    let mut content = json!({"id":id});
    let kind = match a.mime_type.split('/').next() {
      Some(k @ ("image" | "audio" | "video")) => k,
      _ => {
        content["filename"] = json!(if a.name.is_empty() { "attachment.dat" } else { &a.name });
        "document"
      }
    };
    Some(json!({"type":kind,(kind):content}))
  }
}
#[async_trait]
impl Notify for AwsWhatsApp {
  fn schemas(&self) -> &[&str] {
    &["awswhatsapp"]
  }
  fn service_name(&self) -> &str {
    "AWS End User Messaging Social (WhatsApp)"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn body_maxlen(&self) -> usize {
    1024
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.2
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["awswhatsapp".into(), self.access.clone(), self.secret.clone(), self.region.clone(), self.phone.clone()])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    if self.targets.is_empty() {
      tracing::warn!("No valid AWS WhatsApp recipients.");
      return Ok(false);
    }
    if !ctx.attachments.is_empty() && self.bucket.is_none() {
      tracing::warn!("AWS WhatsApp attachments require an S3 bucket.");
      return Ok(false);
    }
    let client = build_client(self.verify_certificate)?;
    let mut messages = Vec::new();
    if let Some(template) = &self.template {
      messages.push(template.render(ctx));
    } else if !ctx.body.is_empty() {
      messages.push(json!({"type":"text","text":{"body":ctx.body}}));
    }
    for a in &ctx.attachments {
      let Some(message) = self.upload(&client, a).await else { return Ok(false) };
      messages.push(message);
    }
    let mut success = true;
    for target in &self.targets {
      for (i, message) in messages.iter_mut().enumerate() {
        let key = format!("{target}:{i}");
        if crate::delivery::is_delivered(&key, false) {
          continue;
        }
        message["messaging_product"] = json!("whatsapp");
        message["to"] = json!(target);
        let payload = json!({"originationPhoneNumberId":self.phone,"metaApiVersion":"v23.0","message":STANDARD.encode(message.to_string())});
        if self.post(&client, "/v1/whatsapp/send", payload).await.is_some() {
          crate::delivery::mark_delivered(&key, false);
        } else {
          success = false;
        }
      }
    }
    Ok(success)
  }
}
#[cfg(test)]
mod tests {
  use super::*;
  use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, header_regex, method, path},
  };
  const URL: &str = "awswhatsapp://session@access/sec/ret/US-east-1/phone-number-id-123/+14155550123";
  fn parse(options: &str) -> Option<AwsWhatsApp> {
    AwsWhatsApp::from_url(&ParsedUrl::parse(&format!("{URL}?{options}"))?)
  }
  #[tokio::test]
  #[cfg(feature = "yaml")]
  async fn yaml_sender_overrides_path() {
    for entry in ["awswhatsapp://", "awswhatsapp://old/old/us-west-1/phone-number-id-999"] {
      let doc = format!(
        "urls:\n  - {entry}:\n      access: access\n      secret: secret\n      region: us-east-1\n      from_phone_id: phone-number-id-123\n      to: '14155550123'\n"
      );
      let (app, _) = crate::config::yaml::load_for_test(&doc).await;
      let server = MockServer::start().await;
      Mock::given(path("/v1/whatsapp/send"))
        .and(wiremock::matchers::body_partial_json(json!({"originationPhoneNumberId":"phone-number-id-123"})))
        .and(header_regex("Authorization", "access/.*/us-east-1/"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
      let ctx = NotifyContext { body: "test".into(), ..Default::default() };
      assert!(crate::notify::with_test_base(server.uri(), app.notify(&ctx)).await.is_success());
    }
  }

  #[test]
  fn signatures() {
    let now = "2026-11-06T12:34:56Z".parse().unwrap();
    let req = SigV4Request {
      method: "POST",
      host: "social-messaging.us-east-1.amazonaws.com",
      uri: "/v1/whatsapp/send",
      query: "",
      body: b"",
      content_type: "application/json",
      access_key: "AKIAEXAMPLE",
      secret_key: "wJalr/XUtnFEMI+K7MDENG=bPxRfiCYEXAMPLEKEY",
      session_token: None,
      region: "us-east-1",
      service: "social-messaging",
    };
    // Upstream botocore vector and Python's unsigned S3 upload.
    assert!(sign(&req, now).authorization.ends_with("Signature=bc8607ee7208b082401cce2853edc250947036e0a9d2875999c30d5a555c9363"));
    let upload =
      SigV4Request { method: "PUT", host: "sample.s3.us-east-1.amazonaws.com", uri: "/apprise/test", content_type: "image/png", service: "s3", ..req };
    assert!(sign_s3(&upload, now).authorization.ends_with("Signature=251533d44a31a24b8c48518ea092e948b698eb056cc3d2d97cb5b249cf637883"));
  }

  #[tokio::test]
  async fn sends_template() {
    assert!(parse("template=test&:body=1&:type=state").is_none());
    assert!(parse("template=test&:body=1&:1=abc").is_none());
    let svc = parse("template=test&:body=10&:2=test&:type=1").unwrap();
    assert_eq!(svc.secret, "sec/ret");
    let server = MockServer::start().await;
    Mock::given(path("/v1/whatsapp/send"))
      .and(header("X-Amz-Security-Token", "session"))
      .and(header_regex("Authorization", "us-east-1/social-messaging/aws4_request"))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    let ctx = NotifyContext { body: "hello".into(), ..Default::default() };
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
    let body: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
    let msg: Value = serde_json::from_slice(&STANDARD.decode(body["message"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(msg["to"], "+14155550123");
    assert_eq!(
      msg["template"]["components"][0]["parameters"],
      json!([{"type":"text","text":"info"},{"type":"text","text":"test"},{"type":"text","text":"hello"}])
    );
  }
  #[tokio::test]
  async fn media_cleanup_on_success_and_failure() {
    let svc = parse("bucket=apprise-test").unwrap();
    for status in [200, 400] {
      let server = MockServer::start().await;
      for verb in ["PUT", "DELETE"] {
        Mock::given(method(verb))
          .and(header("X-Amz-Content-Sha256", "UNSIGNED-PAYLOAD"))
          .respond_with(ResponseTemplate::new(204))
          .expect(1)
          .mount(&server)
          .await;
      }
      Mock::given(path("/v1/whatsapp/media"))
        .respond_with(ResponseTemplate::new(status).set_body_json(json!({"mediaId":"media"})))
        .expect(1)
        .mount(&server)
        .await;
      Mock::given(path("/v1/whatsapp/send")).respond_with(ResponseTemplate::new(200)).expect(if status == 200 { 1 } else { 0 }).mount(&server).await;
      let ctx =
        NotifyContext { attachments: vec![Attachment { name: "a.txt".into(), data: b"file".to_vec(), mime_type: "text/plain".into() }], ..Default::default() };
      assert_eq!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap(), status == 200);
      let requests = server.received_requests().await.unwrap();
      assert_eq!(requests[0].url.path(), requests[2].url.path());
      assert!(requests[0].url.path().starts_with("/apprise/"));
    }
  }
}
