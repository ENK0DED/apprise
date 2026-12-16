use crate::error::NotifyError;
use crate::notify::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, service_base};
use crate::utils::parse::ParsedUrl;
use async_trait::async_trait;

/// ServerChan: `schan://{token}`.
pub struct ServerChan {
  token: String,
  endpoint: String,
  prefix: &'static str,
  verify_certificate: bool,
  tags: Vec<String>,
}

fn valid_uid(s: &str, limit: usize) -> bool {
  !s.is_empty() && s.len() <= limit && s.bytes().all(|b| b.is_ascii_digit())
}
impl ServerChan {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let token = super::http_delivery::arg(url, "token").or_else(|| url.host.clone())?;
    let token = token.trim();
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
      return None;
    }
    let (endpoint, prefix) = if let Some(rest) = token.strip_prefix("scx-") {
      let (uid, key) = rest.split_once('-')?;
      if !valid_uid(uid, 20) || uid.starts_with('0') || key.is_empty() {
        return None;
      }
      (format!("https://{uid}.max.ft07.com"), "")
    } else if let Some(rest) = token.strip_prefix("sctp") {
      let (uid, key) = rest.split_once('t')?;
      if !valid_uid(uid, 63) || key.is_empty() {
        return None;
      }
      (format!("https://{uid}.push.ft07.com"), "/send")
    } else {
      ("https://sctapi.ftqq.com".to_owned(), "")
    };
    Some(Self { endpoint, prefix, token: token.to_string(), verify_certificate: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "ServerChan",
      service_url: Some("https://sct.ftqq.com/"),
      setup_url: Some("https://appriseit.com/services/serverchan/"),
      protocols: vec!["schan"],
      description: "Send notifications via ServerChan (WeChat).",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for ServerChan {
  fn schemas(&self) -> &[&str] {
    &["schan"]
  }
  fn service_name(&self) -> &str {
    "ServerChan"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["schan".into(), self.token.clone()])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let url = format!("{}{}/{}.send", service_base(&self.endpoint), self.prefix, self.token);
    let params = [("title", ctx.title.as_str()), ("desp", ctx.body.as_str())];
    let client = build_client(self.verify_certificate)?;
    crate::notify::throttle().await;
    let resp = client.post(&url).header("User-Agent", APP_ID).form(&params).send().await?;
    let status = resp.status();
    if status == reqwest::StatusCode::OK {
      Ok(resp.json::<serde_json::Value>().await.is_ok_and(|v| v["code"] == 0))
    } else {
      tracing::warn!("Failed to send ServerChan notification: error={}", status.as_u16());
      Err(NotifyError::ServiceError { status: status.as_u16(), body: String::new() })
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::notify::registry::from_url;
  use wiremock::matchers::{body_string, method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  fn token_of(url: &str) -> Option<String> {
    ServerChan::from_url(&ParsedUrl::parse(url).unwrap()).map(|s| s.token)
  }

  #[test]
  fn test_valid_urls() {
    let urls = vec!["schan://12345678".to_string(), format!("schan://{}", "a".repeat(8)), "schan://abc/def/".into(), "schan://abc?x=y".into()];
    for url in &urls {
      assert!(from_url(url).is_some(), "Should parse: {url}");
    }
  }

  #[test]
  fn test_invalid_urls() {
    let urls = vec!["schan://", "schan://a_bd_/", "schan://_abc", "schan://sctp123", "schan://scx-0-abc"];
    for url in &urls {
      assert!(from_url(url).is_none(), "Should not parse: {url}");
    }
  }

  #[test]
  fn test_token_and_server_variants() {
    assert_eq!(token_of("schan://12345678").as_deref(), Some("12345678"));
    assert_eq!(token_of("schan://12345678/").as_deref(), Some("12345678"));
    assert_eq!(token_of("schan://abc_def"), None);
    assert_eq!(token_of("schan://?token=scx-123-abc").as_deref(), Some("scx-123-abc"));
    for (token, expected) in [("scx-123-abc", "https://123.max.ft07.com"), ("sctp99tabc", "https://99.push.ft07.com")] {
      let p = ServerChan::from_url(&ParsedUrl::parse(&format!("schan://{token}")).unwrap()).unwrap();
      assert_eq!(p.endpoint, expected);
    }
  }

  #[test]
  fn test_service_details() {
    let d = ServerChan::static_details();
    assert_eq!(d.service_name, "ServerChan");
    assert!(d.protocols.contains(&"schan"));
    assert!(!d.attachment_support);
  }

  #[tokio::test]
  async fn test_send() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/12345678.send"))
      .and(body_string("title=T&desp=B"))
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"code":0})))
      .expect(1)
      .mount(&server)
      .await;
    let svc = from_url("schan://12345678").unwrap();
    let ctx = NotifyContext { title: "T".into(), body: "B".into(), ..Default::default() };
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
  }

  #[tokio::test]
  async fn test_send_failure() {
    for code in [500, 999] {
      let server = MockServer::start().await;
      Mock::given(method("POST")).and(path("/12345678.send")).respond_with(ResponseTemplate::new(code)).expect(1).mount(&server).await;
      let svc = from_url("schan://12345678").unwrap();
      assert!(crate::notify::with_test_base(server.uri(), svc.send(&NotifyContext::default())).await.is_err());
    }
  }
}
