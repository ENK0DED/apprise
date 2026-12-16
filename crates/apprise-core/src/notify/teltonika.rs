//! Send SMS through a Teltonika router.
use super::http_delivery::*;

pub struct Teltonika {
  endpoint: String,
  user: String,
  password: String,
  modem: Option<String>,
  numbers: Vec<String>,
  verify: bool,
  tags: Vec<String>,
}
impl Teltonika {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    url.verified_host()?;
    let endpoint = url.base_url(url.is_secure());
    let user = url.user.clone()?;
    let password = url.password.clone()?;
    let modem = arg(url, "modem");
    if modem.as_ref().is_some_and(|m| m.len() > 32 || !m.as_bytes()[0].is_ascii_digit() || !m.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')) {
      return None;
    }
    let numbers = phones(url, &url.path_parts, 10, true).into_iter().map(|n| format!("+{}", n.trim_prefix('+'))).collect();

    Some(Self { endpoint, user, password, modem, numbers, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Teltonika",
      service_url: Some("https://teltonika-networks.com/"),
      setup_url: Some("https://appriseit.com/services/teltonika/"),
      protocols: vec!["teltonika", "teltonikas"],
      description: "Send SMS through a Teltonika router.",
      attachment_support: false,
    }
  }
}

async fn router(req: reqwest::RequestBuilder) -> Option<Value> {
  let resp = request(req.header("User-Agent", APP_ID), &[200, 401]).await?;
  if resp.status() == 401 {
    crate::storage::with_service_store(|s| s.clear(&["session_token"]));
    return None;
  }
  let mut v = resp.json::<Value>().await.ok()?;
  (v["success"] == true).then(|| v["data"].take())
}

#[async_trait]
impl Notify for Teltonika {
  fn schemas(&self) -> &[&str] {
    &["teltonika", "teltonikas"]
  }
  fn service_name(&self) -> &str {
    "Teltonika"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    459
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.5
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["teltonika".into(), self.endpoint.clone(), self.user.clone(), self.password.clone()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    use crate::storage::with_service_store;
    if self.numbers.is_empty() {
      return Ok(false);
    }
    let base = format!("{}/api", service_base(&self.endpoint));
    let cached = |name: &str| with_service_store(|s| s.get(name)).flatten().and_then(|v| v.as_str().map(str::to_string));
    let cache = |name: &str, value: &str, secs: u64| {
      with_service_store(|s| s.set(name, json!(value), Some(std::time::Duration::from_secs(secs)), true));
    };
    let token = if let Some(v) = cached("session_token") {
      v
    } else {
      let login = client.post(format!("{base}/login")).json(&json!({"username":self.user,"password":self.password}));
      let Some(v) = router(login).await else { return Ok(false) };
      let Some(t) = v["token"].as_str().filter(|v| !v.is_empty()) else { return Ok(false) };
      let expires = v["expires"].as_u64().or_else(|| v["expires"].as_str()?.parse().ok()).unwrap_or(300);
      cache("session_token", t, expires.saturating_sub(10).clamp(10, 86400));
      t.to_owned()
    };
    let modem = if let Some(m) = self.modem.clone().or_else(|| cached("modem")) {
      m
    } else {
      let Some(v) = router(client.get(format!("{base}/modems/status")).bearer_auth(&token)).await else { return Ok(false) };
      let Some(entries) = v.as_array() else { return Ok(false) };
      let mut valid = entries.iter().filter(|m| !m["id"].is_null() && m["id"] != "");
      let Some(entry) = valid.clone().find(|m| m["primary"] == true).or_else(|| valid.next()) else { return Ok(false) };
      let m = entry["id"].as_str().map_or_else(|| entry["id"].to_string(), str::to_owned);
      cache("modem", &m, 86400);
      m
    };
    let mut ok = true;
    for n in self.numbers.iter().filter(|n| pending(n)) {
      let req = client.post(format!("{base}/messages/actions/send")).bearer_auth(&token).json(&json!({"data":{"number":n,"message":ctx.body,"modem":modem}}));
      let Some(resp) = request(req.header("User-Agent", APP_ID), &[200, 401]).await else {
        ok = false;
        continue;
      };
      if resp.status() == 401 {
        with_service_store(|s| s.clear(&["session_token"]));
        return Ok(false);
      }
      ok &= record(n, resp.json::<Value>().await.is_ok_and(|v| v["success"] == true));
    }
    Ok(ok)
  }
}
