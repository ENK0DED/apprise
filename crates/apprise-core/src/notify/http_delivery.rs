//! Common request handling for HTTP notifications. Never log URLs or
//! response bodies here, as both can include recipient data and keys.
pub(super) use super::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, service_base};
pub(super) use crate::{
  error::NotifyError,
  utils::parse::{ParsedUrl, parse_bool, unquote},
};
pub(super) use async_trait::async_trait;
use reqwest::{RequestBuilder, Response};
pub(super) use serde_json::{Value, json};

pub(super) fn choice<'a>(input: &str, choices: &[&'a str]) -> Option<&'a str> {
  let input = input.trim().to_ascii_lowercase();
  choices.iter().copied().find(|c| c.eq_ignore_ascii_case(&input)).or_else(|| choices.iter().copied().find(|c| c.to_ascii_lowercase().starts_with(&input)))
}
pub(super) fn auth(url: &ParsedUrl) -> Option<(String, String)> {
  super::custom_json::basic_auth(&url.user, &url.password)
}
pub(super) fn arg(url: &ParsedUrl, k: &str) -> Option<String> {
  url.get(k).filter(|v| !v.is_empty()).map(unquote)
}
pub(super) fn targets(url: &ParsedUrl, parts: &[String]) -> Vec<String> {
  let mut raw = parts.to_vec();
  if let Some(to) = arg(url, "to") {
    raw.push(to);
  }
  crate::utils::email::parse_list(&raw)
}
pub(super) fn key(s: &str) -> bool {
  !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub(super) async fn request(req: RequestBuilder, codes: &[u16]) -> Option<Response> {
  super::throttle().await;
  match req.send().await {
    Ok(r) if codes.contains(&r.status().as_u16()) => Some(r),
    Ok(r) => {
      tracing::warn!("Notification request returned {}", r.status());
      None
    }
    Err(e) => {
      tracing::warn!("Notification request failed: {}", crate::error::loggable_http_error(&e));
      None
    }
  }
}
pub(super) async fn response(req: RequestBuilder, codes: &[u16]) -> Option<Value> {
  let bytes = request(req, codes)
    .await?
    .bytes()
    .await
    .map_err(|e| tracing::warn!("Could not read the notification response: {}", crate::error::loggable_http_error(&e)))
    .ok()?;
  Some(serde_json::from_slice(&bytes).unwrap_or_default())
}
pub(super) fn pending(target: &str) -> bool {
  !crate::delivery::is_delivered(target, false)
}
pub(super) fn record(target: &str, success: bool) -> bool {
  if success {
    crate::delivery::mark_delivered(target, false);
  }
  success
}

pub(super) fn phones(url: &ParsedUrl, parts: &[String], min: usize, prefix: bool) -> Vec<String> {
  use crate::utils::phone::{is_phone_no, parse_phone_no_with_prefix};
  let mut raw = parts.to_vec();
  raw.extend(arg(url, "to"));
  let found = if prefix { parse_phone_no_with_prefix(&raw) } else { crate::utils::phone::parse_phone_no(&raw) };
  found
    .iter()
    .filter_map(|s| {
      let number = is_phone_no(s, min)?.full;
      Some(if s.trim_start_matches([' ', '(']).starts_with('+') { format!("+{number}") } else { number })
    })
    .collect()
}

pub(super) fn compact_key(s: &str) -> bool {
  (1..=128).contains(&s.chars().count()) && !s.contains(char::is_whitespace)
}

pub(super) fn key_or_host(url: &ParsedUrl, key: &str, parts: &mut Vec<String>) -> Option<String> {
  if let Some(value) = arg(url, key) {
    if let Some(host) = &url.host {
      parts.insert(0, unquote(host));
    }
    Some(value)
  } else {
    url.host.as_deref().map(unquote)
  }
}
