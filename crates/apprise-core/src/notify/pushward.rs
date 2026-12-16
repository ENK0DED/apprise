use crate::utils::{
  hkdf::hkdf_sha256,
  parse::{parse_bool, parse_bool_or},
};
use aes_gcm::{
  Aes256Gcm,
  aead::{Aead, KeyInit, Payload},
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};

use crate::error::NotifyError;
use crate::notify::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, service_base};
use crate::types::NotifyType;
use crate::utils::parse::{ParsedUrl, unquote};

/// The PushWard notification (interruption) levels
const LEVELS: &[&str] = &["passive", "active", "time-sensitive", "critical"];

/// Resolve a full or short-form level (e.g. "crit", "c") to a PushWard level
fn parse_level(value: &str) -> Option<&'static str> {
  let value = value.trim().to_lowercase();
  if value.is_empty() {
    return None;
  }
  LEVELS.iter().copied().find(|level| level.starts_with(value.as_str()))
}

/// PushWard hosted push notifications.
///
/// `pushward://{integration_key}` (or `?apikey=`), with an optional `level`
/// forcing every notification, per-type `info`/`success`/`warning`/`failure`
/// levels, and a `volume` (0.0 to 1.0) for critical notifications.
pub struct PushWard {
  apikey: String,
  level: Option<&'static str>,
  /// Levels for info, success, warning and failure notifications
  level_map: [&'static str; 4],
  volume: Option<f64>,
  acknowledge: Option<(u32, u32)>,
  extra: Value,
  key: Option<[u8; 32]>,
  verify_certificate: bool,
  tags: Vec<String>,
}

impl PushWard {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    // Upstream unquotes the query values once more
    let get = |key: &str| url.get(key).filter(|v| !v.is_empty()).map(unquote);

    // The Integration Key is in the host position; ?apikey= overrides it
    let apikey = get("apikey").or_else(|| url.host.clone()).unwrap_or_default();
    let valid = apikey.len() > 4 && apikey.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("hlk_")) && apikey[4..].chars().all(|c| c.is_ascii_alphanumeric());
    if !valid {
      tracing::warn!("An invalid PushWard Integration Key was specified.");
      return None;
    }

    // An explicit level forces every notification to that level
    let level = match get("level") {
      Some(l) => match parse_level(&l) {
        Some(level) => Some(level),
        None => {
          tracing::warn!("An invalid PushWard level ({}) was specified.", l);
          return None;
        }
      },
      None => None,
    };

    // Per-notification-type levels; "critical" is never a default since it
    // bypasses the device's silent mode / Focus
    let mut level_map = ["active", "active", "time-sensitive", "time-sensitive"];
    for (slot, key) in level_map.iter_mut().zip(["info", "success", "warning", "failure"]) {
      if let Some(value) = get(key) {
        match parse_level(&value) {
          Some(level) => *slot = level,
          None => {
            tracing::warn!("An invalid PushWard level ({}) was specified.", value);
            return None;
          }
        }
      }
    }

    // Volume is only applied to critical notifications
    let volume = match get("volume") {
      Some(v) => match v.trim().parse::<f64>() {
        Ok(volume) if !(volume < 0.0 || volume > 1.0) => Some(volume),
        _ => {
          tracing::warn!("An invalid PushWard volume ({}) was specified.", v);
          return None;
        }
      },
      None => None,
    };

    let repeat = get("repeat").as_deref().unwrap_or("60").parse().ok()?;
    let expire = get("expire").as_deref().unwrap_or("3600").parse().ok()?;
    if !(30..=3600).contains(&repeat) || !(60..=10800).contains(&expire) {
      return None;
    }
    let acknowledge = url.get("ack").is_some_and(parse_bool).then_some((repeat, expire));
    let mut extra = json!({});
    for (arg, field, limit) in [("url", "url", 2048), ("subtitle", "subtitle", 256), ("thread", "thread_id", 128), ("collapse", "collapse_id", 64)] {
      // An embedded URL already had its outer query encoding removed.
      let value = if arg == "url" {
        url.get("supplemental_url").or_else(|| url.get(arg)).filter(|s| !s.is_empty()).map(str::to_owned)
      } else {
        get(field).or_else(|| get(arg))
      };
      if let Some(value) = value {
        if value.chars().count() > limit {
          return None;
        }
        extra[field] = json!(value);
      }
    }
    if let Some(raw) = get("snooze") {
      let mut times = Vec::new();
      for t in raw.split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | ',' | ';')).filter(|v| !v.is_empty()) {
        let minutes = t.parse::<u16>().ok()?;
        if !(1..=1440).contains(&minutes) || times.contains(&minutes) || times.len() == 3 {
          return None;
        }
        times.push(minutes);
      }
      if acknowledge.is_some() || times.is_empty() {
        return None;
      }
      extra["snooze"] = json!(times);
    }
    let key = match url.get("encryption_key").or_else(|| url.get("key")) {
      Some(k) => Some(hex::decode(unquote(k).split_whitespace().collect::<String>()).ok()?.try_into().ok()?),
      None => None,
    };
    let encrypt = get("e2ee").map_or(key.is_some(), |v| parse_bool_or(&v, true));
    let key = if encrypt { Some(key?) } else { None };
    Some(Self { apikey, level, level_map, volume, acknowledge, extra, key, verify_certificate: url.verify_certificate(), tags: url.tags() })
  }

  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "PushWard",
      service_url: Some("https://pushward.app/"),
      setup_url: Some("https://appriseit.com/services/pushward/"),
      protocols: vec!["pushward"],
      description: "Send push notifications through PushWard.",
      attachment_support: false,
    }
  }

  /// An explicit level wins; otherwise the per-type mapping applies
  fn level_for(&self, notify_type: &NotifyType) -> &'static str {
    self.level.unwrap_or(match notify_type {
      NotifyType::Info => self.level_map[0],
      NotifyType::Success => self.level_map[1],
      NotifyType::Warning => self.level_map[2],
      NotifyType::Failure => self.level_map[3],
    })
  }

  // The pw1 envelope protects only the human-readable fields. Routing
  // and interruption settings stay available to the delivery service.
  fn seal(payload: &mut Value, key: &[u8; 32], nonce: [u8; 12]) -> Option<String> {
    if payload["title"].as_str()?.is_empty() || payload["body"].as_str()?.is_empty() {
      return None;
    }
    let mut fields = indexmap::IndexMap::new();
    for field in ["title", "subtitle", "body", "url"] {
      if let Some(value) = payload.as_object_mut()?.remove(field) {
        fields.insert(field, value);
      }
    }
    let mut text = serde_json::to_vec(&fields).ok()?;
    const MAX: usize = (3072 - 13) * 3 / 4 - 28;
    if text.len() > MAX {
      return None;
    }
    let padded = text.len().next_multiple_of(64);
    if padded <= MAX {
      text.resize(padded, b' ');
    }
    let kid = hex::encode(hkdf_sha256(&[], key, b"pushward/e2e/v1/kid", 4).ok()?);
    let prefix = format!("pw1.{kid}");
    let cipher = Aes256Gcm::new_from_slice(&hkdf_sha256(&[], key, b"pushward/e2e/v1/enc", 32).ok()?).ok()?;
    let sealed = cipher.encrypt((&nonce).into(), Payload { msg: &text, aad: prefix.as_bytes() }).ok()?;
    let mut bytes = nonce.to_vec();
    bytes.extend(sealed);
    Some(format!("{prefix}.{}", URL_SAFE_NO_PAD.encode(bytes)))
  }

  fn status_str(status: u16) -> &'static str {
    match status {
      401 => "Unauthorized - Invalid Integration Key.",
      403 => "Forbidden - The Integration Key lacks permission.",
      422 => "Unprocessable - The notification payload was rejected.",
      429 => "Too many requests; rate-limit exceeded.",
      _ => "",
    }
  }
}

#[async_trait]
impl Notify for PushWard {
  fn schemas(&self) -> &[&str] {
    &["pushward"]
  }
  fn service_name(&self) -> &str {
    "PushWard"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn title_maxlen(&self) -> usize {
    256
  }
  fn body_maxlen(&self) -> usize {
    3000
  }

  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["pushward".into(), self.apikey.clone()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let level = self.level_for(&ctx.notify_type);

    // PushWard requires a non-empty title
    let title = [ctx.title.as_str(), ctx.asset.app_desc.as_str(), ctx.asset.app_id.as_str()].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
    let mut payload = self.extra.clone();
    payload["title"] = json!(title);
    payload["body"] = json!(ctx.body);
    payload["source"] = json!("apprise");
    payload["source_display_name"] = json!(ctx.asset.app_id);
    payload["level"] = json!(level);
    if level != "passive"
      && let Some((repeat, expire)) = self.acknowledge
    {
      payload["acknowledge"] = json!({"repeat_seconds":repeat,"expire_seconds":expire});
    }
    if let Some(key) = &self.key {
      let mut nonce = [0u8; 12];
      if SystemRandom::new().fill(&mut nonce).is_err() {
        return Ok(false);
      }
      let Some(envelope) = Self::seal(&mut payload, key, nonce) else {
        tracing::warn!("Unable to encrypt PushWard message. Check the title, body and encoded length.");
        return Ok(false);
      };
      payload["encrypted"] = json!(envelope);
    }

    // Reference a 128x128 icon when the asset defines an image URL mask
    if let Some(icon_url) = ctx.image_url(crate::asset::NotifyImageSize::Xy128) {
      payload["icon_url"] = json!(icon_url);
    }

    if level == "critical"
      && let Some(volume) = self.volume
    {
      payload["volume"] = json!(volume);
    }

    let url = format!("{}/notifications", service_base("https://api.pushward.app"));
    tracing::debug!("PushWard POST URL: {} (cert_verify={})", url, self.verify_certificate);

    let client = build_client(self.verify_certificate)?;
    crate::notify::throttle().await;
    let resp = client
      .post(&url)
      .header("User-Agent", APP_ID)
      .header("Content-Type", "application/json; charset=utf-8")
      .header("Authorization", format!("Bearer {}", self.apikey))
      .body(payload.to_string())
      .send()
      .await?;

    let status = resp.status().as_u16();
    if matches!(status, 200 | 201) {
      tracing::info!("Sent PushWard notification.");
      Ok(true)
    } else {
      let status_str = Self::status_str(status);
      tracing::warn!("Failed to send PushWard notification: {}{}error={}.", status_str, if status_str.is_empty() { "" } else { ", " }, status);
      Err(NotifyError::ServiceError { status, body: if self.key.is_some() { String::new() } else { resp.text().await.unwrap_or_default() } })
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::notify::registry::from_url;
  use wiremock::matchers::{body_json, header, method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  /// What upstream sends with the default asset (its GitHub-hosted theme).
  const ICON_URL: &str = "https://github.com/caronc/apprise/raw/master/apprise/assets/themes/default/apprise-info-128x128.png";
  const KEY: &str = "hlk_apikey1234567890";

  fn parse(url: &str) -> PushWard {
    PushWard::from_url(&ParsedUrl::parse(url).unwrap()).unwrap()
  }

  #[test]
  fn pw1_known_answer() {
    let key = std::array::from_fn(|i| i as u8);
    let nonce = std::array::from_fn(|i| 0xc0 + i as u8);
    let mut data = json!({"body":"Trailing spaces pad the JSON to a multiple of 64 bytes","title":"Padded","level":"active"});
    let sealed = PushWard::seal(&mut data, &key, nonce).unwrap();
    assert_eq!(data, json!({"level":"active"}));
    assert_eq!(
      sealed,
      "pw1.767c0806.wMHCw8TFxsfIycrLIL1jgUniu_wlWES3R3GvrSURsiEs_B4jsQoxp0EscCyRO_CBFuKjKv1ykj5XyYw4a7-JpimC9ZeiCaYeyIE_ZVUbdgUKT341KKyE31GzM6HP5-c7qZ65f7Hww1pN4GsFwto4NdlMhHzOwz0rAbk-51gD4ugWs8T47DuXkhEaA9BJLLyegzqFXi6uvxY_rA1J"
    );
  }
  #[tokio::test]
  async fn encrypted_error_does_not_echo_response() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(422).set_body_string("echoed")).expect(1).mount(&server).await;
    let svc = parse(&format!("pushward://{KEY}?key={}", "01".repeat(32)));
    let ctx = NotifyContext { body: "message".into(), ..Default::default() };
    let result = crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await;
    assert!(matches!(result,Err(NotifyError::ServiceError{status:422,body}) if body.is_empty()));
  }

  #[tokio::test]
  async fn encrypted_push() {
    for opts in ["key=", "e2ee=yes", "key=bad&e2ee=no", "ack=yes&snooze=1", "snooze=1,1", "repeat=29", "expire=10801"] {
      assert!(from_url(&format!("pushward://{KEY}?{opts}")).is_none(), "{opts}");
    }
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(201)).expect(1).mount(&server).await;
    let svc = parse(&format!("pushward://{KEY}?key={}&ack=yes&thread=t&collapse=c&subtitle=secret&url=private", "01".repeat(32)));
    let ctx = NotifyContext { title: "hidden".into(), body: "message".into(), ..Default::default() };
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
    let data: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
    for k in ["title", "body", "subtitle", "url"] {
      assert!(data.get(k).is_none());
    }
    assert!(data["encrypted"].as_str().unwrap().starts_with("pw1."));
    assert_eq!(data["acknowledge"], json!({"repeat_seconds":60,"expire_seconds":3600}));
    assert_eq!(data["thread_id"], "t");
    assert_eq!(data["collapse_id"], "c");
  }

  #[test]
  fn embedded_link() {
    let svc = parse(&format!("pushward://{KEY}?url=https%3A%2F%2Fx.test%2F%3Fq%3Da%2526b"));
    assert_eq!(svc.extra["url"], "https://x.test/?q=a%26b");
  }

  #[cfg(feature = "yaml")]
  #[tokio::test]
  async fn constructor_key_in_yaml() {
    let doc = format!("urls:\n  - pushward://{KEY}:\n      encryption_key: '{}'\n", "12".repeat(32));
    let (app, _) = crate::config::yaml::load_for_test(&doc).await;
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(1).mount(&server).await;
    assert!(crate::notify::with_test_base(server.uri(), app.notify(&NotifyContext { body: "test".into(), ..Default::default() })).await.is_success());
    let data: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
    assert!(data.get("body").is_none());
    assert!(data["encrypted"].as_str().unwrap().starts_with("pw1."));
  }

  #[test]
  fn test_valid_urls() {
    let urls = [
      format!("pushward://{KEY}"),
      format!("pushward://?apikey={KEY}"),
      "pushward://HLK_ABCdef123?level=critical&volume=0.8".to_string(),
      format!("pushward://{KEY}?level=c"),
      format!("pushward://{KEY}?info=passive&success=a&warning=t&failure=critical"),
      format!("pushward://{KEY}?volume=0"),
      format!("pushward://{KEY}?volume=1"),
    ];
    for url in &urls {
      assert!(from_url(url).is_some(), "Should parse: {url}");
    }
  }

  #[test]
  fn test_invalid_urls() {
    let urls = [
      "pushward://".to_string(),
      "pushward://:@/".to_string(),
      "pushward://invalid".to_string(),
      "pushward://hlk_".to_string(),
      "pushward://hlk_bad-key".to_string(),
      format!("pushward://{KEY}?level=invalid"),
      format!("pushward://{KEY}?info=bogus"),
      format!("pushward://{KEY}?failure=x"),
      format!("pushward://{KEY}?volume=abc"),
      format!("pushward://{KEY}?volume=1.5"),
      format!("pushward://{KEY}?volume=-0.1"),
    ];
    for url in &urls {
      assert!(from_url(url).is_none(), "Should not parse: {url}");
    }
  }

  #[test]
  fn test_levels() {
    let p = parse(&format!("pushward://{KEY}"));
    assert_eq!(p.level_for(&NotifyType::Info), "active");
    assert_eq!(p.level_for(&NotifyType::Success), "active");
    assert_eq!(p.level_for(&NotifyType::Warning), "time-sensitive");
    assert_eq!(p.level_for(&NotifyType::Failure), "time-sensitive");

    let p = parse(&format!("pushward://{KEY}?info=p&failure=CRIT"));
    assert_eq!(p.level_for(&NotifyType::Info), "passive");
    assert_eq!(p.level_for(&NotifyType::Failure), "critical");

    // An explicit level overrides every type
    let p = parse(&format!("pushward://{KEY}?level=time&info=passive"));
    assert_eq!(p.level_for(&NotifyType::Info), "time-sensitive");

    // The key keeps its case
    assert_eq!(parse("pushward://HLK_ABCdef123").apikey, "HLK_ABCdef123");
  }

  #[tokio::test]
  async fn test_send_payload() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/notifications"))
      .and(header("Authorization", format!("Bearer {KEY}").as_str()))
      .and(header("Content-Type", "application/json; charset=utf-8"))
      .and(header("User-Agent", APP_ID))
      .and(body_json(
        json!({"source":"apprise","source_display_name":"Apprise","title": "title", "body": "body", "level": "critical", "icon_url": ICON_URL, "volume": 0.5}),
      ))
      .respond_with(ResponseTemplate::new(201))
      .expect(1)
      .mount(&server)
      .await;
    let svc = from_url(&format!("pushward://{KEY}?level=critical&volume=0.5")).unwrap();
    let ctx = NotifyContext { title: "title".into(), body: "body".into(), ..Default::default() };
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
  }

  #[tokio::test]
  async fn test_send_defaults_and_icon() {
    // Volume only applies to critical notifications; an empty title falls
    // back to the app description; the icon follows the asset's mask
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/notifications"))
      .and(body_json(json!({"source":"apprise","source_display_name":"Apprise",
        "title": "Apprise Notifications",
        "body": "body",
        "level": "time-sensitive",
        "icon_url": "https://example.com/default/apprise-warning-128x128.png",
      })))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    let svc = from_url(&format!("pushward://{KEY}?volume=0.5")).unwrap();
    let mut ctx = NotifyContext { body: "body".into(), notify_type: NotifyType::Warning, ..Default::default() };
    ctx.asset.image_url_mask = Some("https://example.com/{THEME}/apprise-{TYPE}-{XY}{EXTENSION}".into());
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
  }

  #[tokio::test]
  async fn test_send_title_falls_back_to_app_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/notifications"))
      .and(body_json(
        json!({"source":"apprise","source_display_name":"Apprise","title": "Apprise", "body": "body only", "level": "active", "icon_url": ICON_URL}),
      ))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    let svc = from_url(&format!("pushward://{KEY}")).unwrap();
    let mut ctx = NotifyContext { body: "body only".into(), ..Default::default() };
    ctx.asset.app_desc = String::new();
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
  }

  #[tokio::test]
  async fn test_send_failures() {
    for code in [401u16, 403, 422, 429, 500, 999] {
      let server = MockServer::start().await;
      Mock::given(method("POST")).and(path("/notifications")).respond_with(ResponseTemplate::new(code)).expect(1).mount(&server).await;
      let svc = from_url(&format!("pushward://{KEY}")).unwrap();
      assert!(crate::notify::with_test_base(server.uri(), svc.send(&NotifyContext::default())).await.is_err(), "code {code}");
    }
  }

  #[test]
  fn test_service_details() {
    let details = PushWard::static_details();
    assert_eq!(details.service_name, "PushWard");
    assert_eq!(details.protocols, vec!["pushward"]);
    let svc = parse(&format!("pushward://{KEY}"));
    assert_eq!(svc.title_maxlen(), 256);
    assert_eq!(svc.body_maxlen(), 3000);
  }
}
