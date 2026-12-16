//! Azure Communication Services email. Sign exactly the bytes sent to ACS.
use crate::error::NotifyError;
use crate::notify::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, service_base};
use crate::types::NotifyFormat;
use crate::utils::{
  email::{is_email, parse_emails_all, parse_list, valid_addresses},
  parse::{ParsedUrl, unquote},
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use regex_lite::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

const PATH: &str = "/emails:send?api-version=2023-03-31";
pub struct Acs {
  sender: String,
  secret: Vec<u8>,
  endpoint: String,
  targets: Vec<String>,
  names: HashMap<String, String>,
  cc: BTreeSet<String>,
  bcc: BTreeSet<String>,
  reply: BTreeSet<String>,
  verify_certificate: bool,
  tags: Vec<String>,
}
impl Acs {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    static ENDPOINT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:https?://)?([a-z0-9][a-z0-9.-]*\.[a-z]{2,})/*$").unwrap());
    let option = |k| url.get(k).filter(|s| !s.is_empty()).map(unquote);
    let from = option("from").or_else(|| Some(format!("{}@{}", url.user.as_ref()?, url.host.as_ref()?)))?;
    let sender = is_email(&from)?.full_email;
    let key = option("key");
    let mut endpoint = option("endpoint");
    // Unescaped slashes in base64 belong to the key up to the endpoint.
    let mut entries = url.path.split('/').map(unquote).peekable();
    let mut key_parts = Vec::new();
    while (key.is_none() || endpoint.is_none())
      && let Some(part) = entries.peek()
    {
      if part.contains('.') {
        if endpoint.is_none() {
          endpoint = entries.next();
        }
        break;
      }
      key_parts.push(entries.next()?);
    }
    let secret = STANDARD.decode(key.unwrap_or_else(|| key_parts.join("/"))).ok()?;
    if secret.is_empty() {
      return None;
    }
    let endpoint = ENDPOINT.captures(endpoint?.trim())?[1].to_ascii_lowercase();
    let mut raw: Vec<_> = entries.filter(|v| !v.is_empty()).collect();
    if let Some(to) = url.get("to") {
      raw.extend(parse_list(&[to]));
    }
    let mut names = HashMap::new();
    let mut collect = |raw: &[String], kind| {
      valid_addresses(&parse_emails_all(raw), kind)
        .into_iter()
        .map(|email| {
          names.insert(email.full_email.clone(), email.name);
          email.full_email
        })
        .collect::<Vec<_>>()
    };
    let targets = if raw.is_empty() { vec![sender.clone()] } else { collect(&raw, "To") };
    let mut list = |k| collect(&[url.get(k).unwrap_or_default().into()], k).into_iter().collect();
    let cc = list("cc");
    let bcc = list("bcc");
    let reply = list("reply");
    Some(Self { sender, secret, endpoint, targets, names, cc, bcc, reply, verify_certificate: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Azure Communication Services",
      service_url: Some("https://azure.microsoft.com/products/communication-services"),
      setup_url: Some("https://appriseit.com/services/acs/"),
      protocols: vec!["acs"],
      description: "Send email through Azure Communication Services.",
      attachment_support: true,
    }
  }
  fn address(&self, email: &str) -> Value {
    match self.names.get(email).filter(|n| !n.is_empty()) {
      Some(name) => json!({"address":email,"displayName":name}),
      None => json!({"address":email}),
    }
  }
  fn sign(&self, body: &[u8], date: &str) -> (String, String) {
    let hash = STANDARD.encode(Sha256::digest(body));
    let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC accepts any key length");
    mac.update(format!("POST\n{PATH}\n{date};{};{hash}", self.endpoint).as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    (hash, format!("HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature={signature}"))
  }
}
#[async_trait]
impl Notify for Acs {
  fn schemas(&self) -> &[&str] {
    &["acs"]
  }
  fn service_name(&self) -> &str {
    "Azure Communication Services"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }

  fn request_rate_per_sec(&self) -> f64 {
    2.0
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn notify_format(&self) -> NotifyFormat {
    NotifyFormat::Html
  }
  fn notify_formats(&self) -> Vec<NotifyFormat> {
    vec![NotifyFormat::Html, NotifyFormat::Text]
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["acs".into(), self.sender.clone(), STANDARD.encode(&self.secret), self.endpoint.clone()])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    if self.targets.is_empty() {
      return Ok(false);
    }
    let url = format!("{}{PATH}", service_base(&format!("https://{}", self.endpoint)));
    let client = build_client(self.verify_certificate)?;
    let subject = if ctx.title.is_empty() { "<no subject>" } else { &ctx.title };
    let field = if ctx.body_format == NotifyFormat::Text { "plainText" } else { "html" };
    let mut data = json!({"senderAddress":self.sender,"content":{"subject":subject,(field):ctx.body},"userEngagementTrackingDisabled":true});
    if !ctx.attachments.is_empty() {
      data["attachments"] = Value::Array(
        ctx
          .attachments
          .iter()
          .enumerate()
          .map(|(i, a)| {
            let name = if a.name.is_empty() { format!("file{:03}.dat", i + 1) } else { a.name.clone() };
            json!({"name":name,"contentType":a.mime_type,"contentInBase64":STANDARD.encode(&a.data)})
          })
          .collect(),
      );
    }
    let mut success = true;
    for target in &self.targets {
      if crate::delivery::is_delivered(target, false) {
        continue;
      }
      let mut recipients = json!({"to":[self.address(target)]});
      let cc: Vec<_> = self.cc.difference(&self.bcc).filter(|&e| e != target).map(|e| self.address(e)).collect();
      let bcc: Vec<_> = self.bcc.iter().filter(|&e| e != target).map(|e| json!({"address":e})).collect();
      let reply: Vec<_> = self.reply.iter().filter(|&e| e != target).map(|e| self.address(e)).collect();
      if !cc.is_empty() {
        recipients["cc"] = Value::Array(cc);
      }
      if !bcc.is_empty() {
        recipients["bcc"] = Value::Array(bcc);
      }
      data["recipients"] = recipients;
      data.as_object_mut().unwrap().remove("replyTo");
      if !reply.is_empty() {
        data["replyTo"] = Value::Array(reply);
      }
      let body = data.to_string();
      crate::notify::throttle().await;
      let date = chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
      let (hash, auth) = self.sign(body.as_bytes(), &date);
      let response = client
        .post(&url)
        .header("User-Agent", APP_ID)
        .header("Content-Type", "application/json")
        .header("x-ms-date", date)
        .header("x-ms-content-sha256", hash)
        .header("Authorization", auth)
        .body(body)
        .send()
        .await;
      let status = response.ok().map(|r| r.status().as_u16());
      if matches!(status, Some(200 | 202)) {
        crate::delivery::mark_delivered(target, false);
      } else {
        tracing::warn!(?status, "Failed to send ACS email.");
        success = false;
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
    matchers::{path, query_param},
  };
  #[tokio::test]
  async fn signs_each_recipient() {
    let url = "acs://me@example.com/ab%2F%2FcdEF/Contoso.example.com/a@example.com/b@example.com?cc=Jane%20Doe%20%3Cj@example.com%3E&reply=b@example.com&bcc=a@example.com";
    let svc = Acs::from_url(&ParsedUrl::parse(url).unwrap()).unwrap();
    let (_, auth) = svc.sign(b"{}", "Fri, 06 Nov 2026 12:34:56 GMT");
    assert!(auth.ends_with("Signature=pZJn1UtlQZoYhpkL9PfDcNiRNS8qlFOavHT7cNLxuYg="));
    let server = MockServer::start().await;
    Mock::given(path("/emails:send")).and(query_param("api-version", "2023-03-31")).respond_with(ResponseTemplate::new(202)).expect(2).mount(&server).await;
    let ctx = NotifyContext {
      body: "hello".into(),
      body_format: NotifyFormat::Text,
      attachments: vec![crate::notify::Attachment { name: "data".into(), mime_type: "text/plain".into(), data: b"abc".to_vec() }],
      ..Default::default()
    };
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
    for r in server.received_requests().await.unwrap() {
      let d: Value = r.body_json().unwrap();
      assert_eq!(d["content"], json!({"subject":"<no subject>","plainText":"hello"}));
      assert_eq!(d["attachments"][0]["contentInBase64"], "YWJj");
      assert_eq!(d["recipients"]["cc"][0]["displayName"], "Jane Doe");
      let a = d["recipients"]["to"][0]["address"] == "a@example.com";
      assert_eq!(d.get("replyTo").is_some(), a);
      assert_eq!(d["recipients"].get("bcc").is_none(), a);
      let (hash, auth) = svc.sign(&r.body, r.headers["x-ms-date"].to_str().unwrap());
      assert_eq!(r.headers["x-ms-content-sha256"], hash);
      assert_eq!(r.headers["Authorization"], auth);
    }
  }
}
