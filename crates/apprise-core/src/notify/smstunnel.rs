//! SMSTunnel sends one text per recipient through a linked Android phone.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::NotifyError;
use crate::notify::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, service_base};
use crate::utils::parse::{ParsedUrl, unquote};
use crate::utils::phone::{is_phone_no, parse_phone_no};

pub struct SmsTunnel {
  apikey: String,
  device: Option<String>,
  targets: Vec<String>,
  verify_certificate: bool,
  tags: Vec<String>,
}

fn valid_token(value: &str) -> bool {
  !value.is_empty() && value.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn phone_number(target: &str, country: Option<&str>) -> Option<String> {
  let phone = is_phone_no(target, 10)?.full;
  if target.trim_start_matches(|c: char| c == '(' || c.is_whitespace()).starts_with('+') {
    return Some(phone);
  }
  if let Some(international) = phone.strip_prefix("00") {
    return Some(international.to_string());
  }
  if let Some(code) = country {
    // Drop a single trunk prefix when completing a local number.
    return Some(format!("{code}{}", phone.trim_prefix('0')));
  }
  (!phone.starts_with('0')).then_some(phone)
}

impl SmsTunnel {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut raw = Vec::new();
    let host = url.host.as_deref().unwrap_or_default();
    let apikey = match url.get("key").filter(|v| !v.is_empty()) {
      Some(key) => {
        raw.extend(parse_phone_no(&[host]));
        unquote(key)
      }
      None => host.to_string(),
    };
    if !valid_token(&apikey) {
      tracing::warn!("An invalid SMSTunnel API key was specified.");
      return None;
    }
    let device = url.get("device").map(unquote).filter(|v| !v.trim().is_empty());
    if device.as_deref().is_some_and(|id| !valid_token(id)) {
      tracing::warn!("An invalid SMSTunnel device ID was specified.");
      return None;
    }
    let country = url.get("country").map(unquote);
    let country = country.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(|v| v.strip_prefix('+').unwrap_or_else(|| v.trim_prefix("00")));
    if country.is_some_and(|code| !(1..=3).contains(&code.len()) || code.starts_with('0') || !code.bytes().all(|c| c.is_ascii_digit())) {
      tracing::warn!("An invalid SMSTunnel country code was specified.");
      return None;
    }

    raw.extend(url.path_parts.iter().cloned());
    if let Some(to) = url.get("to") {
      raw.extend(parse_phone_no(&[to]));
    }
    let targets = parse_phone_no(&raw)
      .iter()
      .filter_map(|target| {
        let number = phone_number(target, country);
        if number.is_none() {
          tracing::warn!("Dropped an invalid SMSTunnel phone number. Local numbers need a country code.");
        }
        number
      })
      .collect();
    Some(Self { apikey, device, targets, verify_certificate: url.verify_certificate(), tags: url.tags() })
  }

  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "SMSTunnel",
      service_url: Some("https://smstunnel.io"),
      setup_url: Some("https://appriseit.com/services/smstunnel/"),
      protocols: vec!["smstunnel"],
      description: "Send SMS through a linked Android phone.",
      attachment_support: false,
    }
  }
}

fn failure_detail(status: u16, content: &Value) -> String {
  let reason = match status {
    400 => "Bad Request - Check the phone number and the message.",
    401 => "Unauthorized - The API Key is invalid or expired.",
    403 => "Forbidden - The API Key or plan does not allow this text.",
    404 => "Not Found - The phone (device) was not found on your account.",
    429 => "Too many requests were made; try again later.",
    500 | 503 => "SMSTunnel is unavailable; try again later.",
    _ => "",
  };
  let message = match content.get("message") {
    Some(Value::Array(fields)) => fields.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; "),
    Some(Value::String(message)) => message.clone(),
    _ => String::new(),
  };
  let message = if message.is_empty() { content["error"].as_str().unwrap_or_default() } else { &message };
  let detail = [reason, message].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
  if detail.is_empty() { format!("error={status}") } else { format!("{detail}, error={status}") }
}

#[async_trait]
impl Notify for SmsTunnel {
  fn schemas(&self) -> &[&str] {
    &["smstunnel"]
  }
  fn service_name(&self) -> &str {
    "SMSTunnel"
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
    1600
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["smstunnel".into(), self.apikey.clone(), self.device.clone().unwrap_or_else(|| "None".into())])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    if self.targets.is_empty() {
      tracing::warn!("There are no SMSTunnel targets to notify.");
      return Ok(false);
    }
    let client = build_client(self.verify_certificate)?;
    let url = format!("{}/api/v1/sms/send", service_base("https://smstunnel.io"));
    let mut payload = json!({"message": ctx.body});
    if let Some(device) = &self.device {
      payload["deviceId"] = json!(device);
    }
    let mut success = true;
    for target in &self.targets {
      if crate::delivery::is_delivered(target, false) {
        continue;
      }
      payload["to"] = json!(format!("+{target}"));
      crate::notify::throttle().await;
      let response =
        client.post(&url).header("User-Agent", APP_ID).header("Accept", "application/json").header("X-API-Key", &self.apikey).json(&payload).send().await;
      let response = match response {
        Ok(response) => response,
        Err(e) => {
          tracing::warn!("A connection error occurred sending SMSTunnel notification to +{target}.");
          tracing::debug!("Socket Exception: {}", crate::error::loggable_http_error(&e));
          success = false;
          continue;
        }
      };
      let status = response.status().as_u16();
      // A non-JSON response is judged solely by its HTTP status.
      let content = response.json::<Value>().await.unwrap_or_default();
      if status != 200 || content["success"] == false {
        tracing::warn!("Failed to send SMSTunnel notification to +{target}: {}.", failure_detail(status, &content));
        success = false;
        continue;
      }
      if content["queued"] == true {
        tracing::info!("Queued SMSTunnel notification to +{target} until your phone is back online.");
      } else {
        tracing::info!("Sent SMSTunnel notification to +{target}.");
      }
      crate::delivery::mark_delivered(target, false);
    }
    Ok(success)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::notify::{registry::from_url, with_test_base};
  use wiremock::matchers::{body_json, header, method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  fn parse(url: &str) -> SmsTunnel {
    SmsTunnel::from_url(&ParsedUrl::parse(url).unwrap()).unwrap()
  }

  #[tokio::test]
  async fn connection_failure() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let svc = parse("smstunnel://key/14155550123");
    tokio::spawn(async move {
      drop(listener.accept().await);
    });
    assert!(!with_test_base(base, svc.send(&NotifyContext::default())).await.unwrap());
  }

  #[test]
  fn test_options_and_phone_numbers() {
    for suffix in ["", ":@/", "14155550123?key=bad%20key", "key/14155550123?device=bad%20device"] {
      assert!(from_url(&format!("smstunnel://{suffix}")).is_none(), "{suffix}");
    }
    for country in ["abc", "0", "1234", "%2B", "000", "004000"] {
      assert!(from_url(&format!("smstunnel://key/14155550123?country={country}")).is_none(), "{country}");
    }
    assert_eq!(parse("smstunnel://key/0712345678?country=00400").targets, ["400712345678"]);
    for country in ["40", "+40", "0040", "%2040%20"] {
      let svc = parse(&format!("smstunnel://key/0712%20345%20678/+14155550123/0040712345679/abcd?country={country}"));
      assert_eq!(svc.targets, ["40712345678", "14155550123", "40712345679"]);
    }
    let svc = parse("smstunnel://14155550123/14155550124?key=sk_Test-1&to=14155550125,14155550126");
    assert_eq!(svc.apikey, "sk_Test-1");
    assert_eq!(svc.targets, ["14155550123", "14155550124", "14155550125", "14155550126"]);
    let local = parse("smstunnel://?key=sk_Test-1&to=(415)%20555-0124&country=1");
    assert_eq!(local.targets, ["14155550124"]);
    assert_eq!(svc.url_identifier(), local.url_identifier());
    assert_ne!(svc.url_identifier(), parse("smstunnel://sk_Test-1?device=dev-1").url_identifier());
    assert_eq!((svc.title_maxlen(), svc.body_maxlen()), (0, 1600));
    assert!(!svc.attachment_support());
  }

  #[tokio::test]
  async fn test_no_targets() {
    let server = MockServer::start().await;
    for suffix in ["key", "key/55/abcd", "key/0712345678"] {
      let svc = from_url(&format!("smstunnel://{suffix}")).unwrap();
      assert!(!with_test_base(server.uri(), svc.send(&NotifyContext::default())).await.unwrap());
    }
    assert!(server.received_requests().await.unwrap().is_empty());
  }

  #[cfg(feature = "yaml")]
  #[tokio::test]
  async fn test_yaml_settings() {
    let (app, _) = crate::config::yaml::load_for_test(
      "urls:\n  - smstunnel://:\n      apikey: sk_Demo\n      country: 40\n      targets: ['0712345678']\n      device: mobile\n",
    )
    .await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/api/v1/sms/send"))
      .and(header("X-API-Key", "sk_Demo"))
      .and(body_json(json!({"to":"+40712345678","message":"hello","deviceId":"mobile"})))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    let ctx = NotifyContext { body: "hello".into(), ..Default::default() };
    assert!(with_test_base(server.uri(), app.notify(&ctx)).await.is_success());
  }

  #[tokio::test]
  async fn test_queued_targets_skip_retry() {
    let server = MockServer::start().await;
    let request = |to: &str| {
      Mock::given(method("POST"))
        .and(path("/api/v1/sms/send"))
        .and(header("X-API-Key", "sk_Test-1"))
        .and(header("Content-Type", "application/json"))
        .and(header("Accept", "application/json"))
        .and(header("User-Agent", APP_ID))
        .and(body_json(json!({"to":to,"message":"title\r\nbody","deviceId":"phone_1"})))
    };
    request("+14155550123").respond_with(ResponseTemplate::new(200).set_body_json(json!({"success":false}))).up_to_n_times(1).expect(1).mount(&server).await;
    request("+14155550123").respond_with(ResponseTemplate::new(200).set_body_json(json!({"success":true}))).expect(1).mount(&server).await;
    request("+14155550124").respond_with(ResponseTemplate::new(200).set_body_json(json!({"success":true,"queued":true}))).expect(1).mount(&server).await;
    let mut app = crate::Apprise::new();
    assert!(app.add("smstunnel://sk_Test-1/+1(415)%20555-0123/1415%205550124/12?device=phone_1&retry=1&wait=0"));
    let ctx = NotifyContext { title: "title".into(), body: "body".into(), ..Default::default() };
    assert!(with_test_base(server.uri(), app.notify(&ctx)).await.is_success());
  }

  #[tokio::test]
  async fn test_response_and_optional_device() {
    let svc = from_url("smstunnel://key/14155550123?country=%20&device=%20").unwrap();
    let ctx = NotifyContext { body: "body".into(), ..Default::default() };
    for (status, body, success) in
      [(200, "not JSON", true), (200, "[]", true), (200, r#"{"success":false}"#, false), (201, "", false), (403, "{}", false), (999, "", false)]
    {
      let server = MockServer::start().await;
      Mock::given(method("POST"))
        .and(path("/api/v1/sms/send"))
        .and(body_json(json!({"to":"+14155550123","message":"body"})))
        .respond_with(ResponseTemplate::new(status).set_body_string(body))
        .expect(1)
        .mount(&server)
        .await;
      assert_eq!(with_test_base(server.uri(), svc.send(&ctx)).await.unwrap(), success, "{status} {body}");
    }
  }

  #[test]
  fn test_error_reasons() {
    assert_eq!(
      failure_detail(400, &json!({"message":["bad number","too long"]})),
      "Bad Request - Check the phone number and the message. bad number; too long, error=400"
    );
    assert_eq!(failure_detail(200, &json!({"error":"Unable to send"})), "Unable to send, error=200");
    assert_eq!(failure_detail(429, &Value::Null), "Too many requests were made; try again later., error=429");
    assert_eq!(failure_detail(999, &Value::Null), "error=999");
  }
}
