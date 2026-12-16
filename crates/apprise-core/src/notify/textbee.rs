//! Send or schedule SMS through textbee.
use super::http_delivery::*;
use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
pub struct TextBee {
  token: String,
  device: Option<String>,
  numbers: Vec<String>,
  sim: Option<u8>,
  batch: usize,
  delay: Option<Schedule>,
  verify: bool,
  tags: Vec<String>,
}
impl TextBee {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut parts = url.path_parts.clone();
    let host = url.host_or("").trim_suffix('.');
    let official = host.eq_ignore_ascii_case("api.textbee.dev");
    let token = if let Some(token) = arg(url, "key") {
      if !official {
        parts.push(host.into());
      }
      token
    } else if official {
      if parts.is_empty() {
        return None;
      }
      parts.remove(0)
    } else {
      host.to_owned()
    };
    if !key(&token) || token.len() > 128 {
      return None;
    }
    let device = arg(url, "device").map(|s| s.to_ascii_lowercase());
    if device.as_ref().is_some_and(|s| s.len() != 24 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
      return None;
    }
    let sim = match arg(url, "sim") {
      Some(v) => Some(v.parse::<u8>().ok().filter(|n| (1..=8).contains(n))? - 1),
      None => None,
    };
    let batch = if url.get("batch").is_none_or(|v| crate::utils::parse::parse_bool_or(v, true)) { 50 } else { 1 };
    let numbers = phones(url, &parts, 3, false);
    let delay = match arg(url, "delay").or_else(|| arg(url, "schedule")) {
      Some(v) => Some(Schedule::parse(&v, url.get("tz"))?),
      None => None,
    };

    Some(Self { token, device, numbers, sim, batch, delay, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "textbee",
      service_url: Some("https://textbee.dev"),
      setup_url: Some("https://appriseit.com/services/textbee/"),
      protocols: vec!["textbee"],
      description: "Send or schedule SMS through textbee.",
      attachment_support: false,
    }
  }
}

enum Schedule {
  After(TimeDelta),
  At(DateTime<Utc>),
  Local(NaiveDateTime, Option<crate::utils::time::Timezone>),
}
impl Schedule {
  fn parse(s: &str, zone: Option<&str>) -> Option<Self> {
    let duration = regex_lite::Regex::new(r"(?i)^(?:([0-9]{1,5})d)?(?:([0-9]{1,5})h)?(?:([0-9]{1,5})m)?(?:([0-9]{1,5})s)?$").ok()?;
    if let Some(c) = duration.captures(s) {
      let seconds =
        [86400, 3600, 60, 1].iter().enumerate().map(|(i, f)| c.get(i + 1).and_then(|v| v.as_str().parse::<i64>().ok()).unwrap_or_default() * f).sum();
      return (seconds > 0).then(|| Self::After(TimeDelta::seconds(seconds)));
    }
    let mut value = s.to_ascii_uppercase().replace(' ', "T");
    if value.len() >= 16 && value.is_char_boundary(16) && value.as_bytes().get(16) != Some(&b':') {
      value.insert_str(16, ":00");
    }
    if let Ok(t) = DateTime::parse_from_str(&value, "%Y-%m-%dT%H:%M:%S%.f%#z") {
      return Some(Self::At(t.to_utc()));
    }
    let t = NaiveDateTime::parse_from_str(&value, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
    Some(Self::Local(t, zone.and_then(crate::utils::time::zoneinfo)))
  }
  fn resolve(&self, now: DateTime<Utc>, zone: Option<&crate::utils::time::Timezone>) -> Option<DateTime<Utc>> {
    match self {
      Self::After(d) => now.checked_add_signed(*d),
      Self::At(t) => Some(*t),
      Self::Local(t, explicit) => {
        let Some(tz) = explicit.as_ref().or(zone) else { return t.and_local_timezone(chrono::Local).earliest().map(|t| t.to_utc()) };
        // Use the first occurrence of a repeated hour and the pre-transition
        // offset for a skipped hour, like Python's default fold=0.
        let local = t.and_utc().timestamp();
        let before = tz.offset_at(local - 86400);
        for offset in [before, tz.offset_at(local + 86400)] {
          let utc = t.and_local_timezone(offset).earliest()?.to_utc();
          if tz.offset_at(utc.timestamp()) == offset {
            return Some(utc);
          }
        }
        Some(t.and_local_timezone(before).earliest()?.to_utc())
      }
    }
  }
}

#[async_trait]
impl Notify for TextBee {
  fn schemas(&self) -> &[&str] {
    &["textbee"]
  }
  fn service_name(&self) -> &str {
    "textbee"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    1500
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.2
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["textbee".into(), self.token.clone(), self.device.clone().unwrap_or_default()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut data = json!({"message":ctx.body});
    if let Some(device) = &self.device {
      data["deviceId"] = json!(device);
    }
    if let Some(sim) = self.sim {
      data["simSlotIndex"] = json!(sim);
    }
    if let Some(schedule) = &self.delay {
      data["scheduledAt"] = if let Some(v) = crate::delivery::recall("delay", true) {
        v
      } else {
        let now = Utc::now();
        let Some(when) = schedule.resolve(now, ctx.asset.timezone.as_ref()) else {
          return Ok(false);
        };
        if when <= now {
          return Ok(false);
        }
        let v = json!(when.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        crate::delivery::remember("delay", v.clone(), true);
        v
      };
    }
    let mut ok = !self.numbers.is_empty();
    for batch in self.numbers.chunks(self.batch) {
      let id = batch.join(",");
      if !pending(&id) {
        continue;
      }
      data["recipients"] = json!(batch);
      let req = client
        .post(format!("{}/api/v1/gateway/send-sms", service_base("https://api.textbee.dev")))
        .header("x-api-key", &self.token)
        .header("User-Agent", APP_ID)
        .header("Idempotency-Key", super::incident::retry_key(&id))
        .json(&data);
      let accepted = response(req, &[200, 201]).await.is_some_and(|r| r["data"]["success"] == true);
      if !accepted {
        tracing::warn!("textbee did not confirm delivery of the SMS batch.");
      }
      ok &= record(&id, accepted);
    }
    Ok(ok)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn uses_asset_timezone_at_local_time() {
    let tz = crate::utils::time::zoneinfo("America/New_York").unwrap();
    for (wall, utc) in [("2027-03-14T03:30", "2027-03-14T07:30:00Z"), ("2027-11-07T01:30", "2027-11-07T05:30:00Z")] {
      let s = Schedule::parse(wall, None).unwrap();
      assert_eq!(s.resolve(Utc::now(), Some(&tz)), Some(utc.parse().unwrap()));
    }
  }
}
