//! Some chat APIs accept one text request followed by one request per file.
//! Track each independently so a retry resumes after the last accepted part.
use super::{APP_ID, Attachment, NotifyContext};
use crate::delivery::{is_delivered, mark_delivered};
use reqwest::{RequestBuilder, multipart::Part};

pub(super) fn file(a: &Attachment, fallback: &str) -> Part {
  let part = || Part::bytes(a.data.clone()).file_name(if a.name.is_empty() { fallback.to_owned() } else { a.name.clone() });
  part().mime_str(&a.mime_type).unwrap_or_else(|_| part())
}

pub(super) async fn send(
  targets: &[String],
  ctx: &NotifyContext,
  request: impl Fn(&str, Option<(usize, &Attachment)>) -> RequestBuilder,
  accepted: impl AsyncFn(reqwest::Response) -> bool,
) -> bool {
  if targets.is_empty() {
    tracing::warn!("No valid chat recipients.");
    return false;
  }
  let mut success = true;
  for target in targets {
    let text = (!ctx.body.is_empty()).then_some((target.clone(), None));
    let files = ctx.attachments.iter().enumerate().map(|(i, a)| (format!("attach:{target}:{i}"), Some((i, a))));
    for (key, attachment) in text.into_iter().chain(files) {
      if is_delivered(&key, false) {
        continue;
      }
      super::throttle().await;
      let result = request(target, attachment).header("User-Agent", APP_ID).send().await;
      let status = result.as_ref().ok().map(reqwest::Response::status);
      if let Ok(response) = result
        && accepted(response).await
      {
        mark_delivered(&key, false);
      } else {
        tracing::warn!(?status, "Failed to deliver chat message or attachment.");
        success = false;
        break;
      }
    }
  }
  success
}
