//! CUPS queues over IPP or the local CUPS Unix socket.
use super::{http_delivery::*, ipp::Ipp};
pub struct Cups(Ipp);
impl Cups {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let host = url.host_or("");
    let local = match arg(url, "mode").unwrap_or_default().to_ascii_lowercase().as_str() {
      "" => {
        !(url.schema == "cupss"
          || url.port.is_some()
          || url.user.is_some()
          || url.password.is_some()
          || host.contains('.')
          || crate::utils::validate::is_ipaddr(host)
          || host.eq_ignore_ascii_case("localhost"))
      }
      m if "local".starts_with(m) => true,
      m if "remote".starts_with(m) => false,
      _ => return None,
    };
    let mut names = url.path_parts.clone();
    if local && !host.is_empty() {
      names.insert(0, host.into());
    }
    if let Some(to) = arg(url, "to") {
      names.extend(to.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '[' | ']')).filter(|s| !s.is_empty()).map(str::to_owned));
    }
    let host = if local { "localhost".to_owned() } else { url.verified_host()? };
    let paths = names.iter().map(|s| format!("/printers/{s}")).collect();
    Some(Self(Ipp::new(url, &host, paths, local)))
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "CUPS Printer",
      service_url: Some("https://openprinting.github.io/cups/"),
      setup_url: Some("https://appriseit.com/services/cups/"),
      protocols: vec!["cups", "cupss"],
      description: "Print to local or remote CUPS queues.",
      attachment_support: true,
    }
  }
}
#[async_trait]
impl Notify for Cups {
  fn schemas(&self) -> &[&str] {
    &["cups", "cupss"]
  }
  fn service_name(&self) -> &str {
    "CUPS Printer"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.0.tags.clone()
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.0
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(if self.0.local {
      vec!["cups".into(), "local".into()]
    } else {
      vec![if self.0.secure { "cupss" } else { "cups" }.into(), "remote".into(), self.0.server.clone(), self.0.auth.clone().unwrap_or_default().0]
    })
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    self.0.print(ctx, true).await
  }
}
