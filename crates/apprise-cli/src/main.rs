mod args;
mod email;
mod help;
mod logging;
mod url_templates;

use std::path::Path;
use std::sync::Arc;

use apprise_core::storage::{PersistentStore, StoreState};
use apprise_core::utils::cwe312::{cwe312_loggable, privacy_url};
use apprise_core::utils::disk::path_decode;
use apprise_core::utils::parse::parse_urls;
use apprise_core::{Apprise, AppriseAsset, Notify, NotifyContext, NotifyFormat, NotifyType, ResultStatus, Selected, StorageMode, TagFilter};

/// Recursion depth for configuration includes.
const DEFAULT_RECURSION_DEPTH: i64 = 1;

/// Storage actions; a prefix selects the first that matches. Upstream's
/// help and man page say `clean` while its code only knows `clear`, so
/// both are accepted.
const STORAGE_ACTIONS: &[&str] = &["list", "prune", "clear", "clean"];

#[tokio::main]
async fn main() {
  let argv: Vec<String> = std::env::args().skip(1).collect();
  std::process::exit(run(&argv).await);
}

/// The value of an integer environment variable, its default when unset or
/// empty, and a note in `invalid` when it is not a number.
fn env_int(name: &str, default: i64, invalid: &mut Vec<(String, String)>) -> i64 {
  let value = std::env::var(name).unwrap_or_default();
  let value = value.trim();
  if value.is_empty() {
    return default;
  }
  match args::parse_int(value) {
    Some(n) => n,
    None => {
      invalid.push((name.to_string(), value.to_string()));
      default
    }
  }
}

fn usage_error(message: &str) -> i32 {
  println!("{message}");
  println!("Try 'apprise --help' for more information.");
  2
}

/// Add every URL in `raw`, logging the ones that cannot be loaded.
fn add_urls(apprise: &mut Apprise, raw: &str) {
  for url in parse_urls(raw) {
    if !apprise.add(&url) {
      if url.contains("://") {
        tracing::error!("Unparseable URL {}", cwe312_loggable(&url, true));
      } else {
        tracing::error!("Unsupported URL: {}", url);
      }
    }
  }
}

/// Upstream `bytes_to_str()`: `0.00B`, `1.50KB`, ...
fn bytes_to_str(value: u64) -> String {
  let mut value = value as f64;
  let mut unit = "B";
  for next in ["KB", "MB", "GB", "TB"] {
    if value < 1024.0 {
      break;
    }
    value /= 1024.0;
    unit = next;
  }
  format!("{value:.2}{unit}")
}

/// The terminal width upstream assumes (`COLUMNS`, else 80).
fn columns() -> usize {
  std::env::var("COLUMNS").ok().and_then(|c| c.trim().parse::<usize>().ok()).filter(|c| *c > 0).unwrap_or(80)
}

fn fit(text: &str, width: usize, keep: usize) -> String {
  if text.chars().count() <= width { text.to_string() } else { format!("{}...", text.chars().take(keep).collect::<String>()) }
}

/// How a service is shown: its URL with secrets masked. Tags are listed
/// on their own line, so a `?tag=` the configuration loader added is left
/// out.
fn shown_url(svc: &dyn Notify) -> String {
  let Some(url) = svc.source_url() else { return format!("{}://", svc.schemas().first().copied().unwrap_or("unknown")) };
  let url = match url.split_once('?') {
    Some((base, query)) => {
      let kept: Vec<&str> =
        query.split('&').filter(|p| !p.is_empty() && !matches!(p.split('=').next().unwrap_or("").to_ascii_lowercase().as_str(), "tag" | "tags")).collect();
      if kept.is_empty() { base.to_string() } else { format!("{base}?{}", kept.join("&")) }
    }
    None => url.to_string(),
  };
  privacy_url(&url)
}

fn sorted_tags(svc: &dyn Notify) -> Vec<String> {
  let mut tags: Vec<String> = apprise_core::tag::parse_service_tags(&svc.tags()).iter().map(|t| t.name().to_string()).collect();
  tags.sort();
  tags
}

fn print_details() {
  for line in details_lines() {
    println!("{line}");
  }
}

/// The `--details` listing, as upstream prints it: each service by name,
/// its schemas when it has more than one, and the URL forms it accepts
/// (with `{schema}` filled in when there is only one).
fn details_lines() -> Vec<String> {
  let mut all = Apprise::all_service_details();
  all.sort_by(|a, b| a.service_name.cmp(b.service_name));
  let mut lines = Vec::new();
  for d in all {
    let protocols = &d.protocols;
    if protocols.len() == 1 {
      lines.push(format!("+ {:<30} ", d.service_name));
    } else {
      lines.push(format!("+ {:<30} | Schema(s): {}", d.service_name, protocols.join(", ")));
    }
    let templates = protocols.iter().map(|p| url_templates::url_templates(&p.to_lowercase())).find(|t| !t.is_empty()).unwrap_or_default();
    for template in templates {
      let shown = match protocols.as_slice() {
        [only] => with_schema(template, only),
        _ => template.to_string(),
      };
      lines.push(format!("   - {shown}"));
    }
    lines.push(String::new());
  }
  lines
}

/// Upstream's `re.sub(r"^[^}]+}://", "<schema>://", template)`.
fn with_schema(template: &str, schema: &str) -> String {
  match template.find('}') {
    Some(end) if end > 0 && template[end + 1..].starts_with("://") => format!("{schema}://{}", &template[end + 4..]),
    _ => template.to_string(),
  }
}

fn version_message() -> String {
  format!(
    "Apprise v{}\nCopyright (c) 2026, Chris Caron <lead2gold@gmail.com>\nThis code is licensed under the BSD 2-Clause License.",
    env!("CARGO_PKG_VERSION")
  )
}

/// Load the configuration files named by `APPRISE_CONFIG_PATH` (or the
/// deprecated `APPRISE_CONFIG`), else the default locations.
async fn load_default_configs(apprise: &mut Apprise, depth: u32) {
  let explicit = match std::env::var("APPRISE_CONFIG_PATH") {
    Ok(v) => {
      tracing::debug!("Loading provided APPRISE_CONFIG_PATH environment variable");
      Some(v)
    }
    Err(_) => {
      std::env::var("APPRISE_CONFIG").ok().inspect(|_| tracing::warn!("The APPRISE_CONFIG environment variable has been renamed to APPRISE_CONFIG_PATH"))
    }
  };
  let Some(paths) = explicit else {
    apprise.load_default_configs(depth).await;
    return;
  };
  for path in paths.trim().split(['\r', '\n', ';']).map(str::trim).filter(|p| !p.is_empty()) {
    let decoded = path_decode(path);
    if decoded.is_file()
      && let Err(e) = apprise.add_config(&decoded.to_string_lossy(), depth).await
    {
      tracing::warn!("Could not load configuration {}: {}", cwe312_loggable(path, true), e);
    }
  }
}

/// Validate `--template-var` entries: `NAME=VALUE`, each name once
/// (ignoring case). Only names are ever echoed; values may be secrets.
fn template_vars(entries: &[String]) -> Result<Vec<(String, String)>, i32> {
  let mut seen = std::collections::HashSet::new();
  let mut out = Vec::new();
  for entry in entries {
    let (name, value) = entry.split_once('=').map(|(n, v)| (n.trim(), Some(v))).unwrap_or((entry.trim(), None));
    let valid_name = !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let Some(value) = value.filter(|_| valid_name) else {
      return Err(usage_error(&format!("The --template-var (-tv) name '{name}' is not in the expected NAME=VALUE format.")));
    };
    if !seen.insert(name.to_lowercase()) {
      return Err(usage_error(&format!("The --template-var (-tv) name '{name}' was provided more than once.")));
    }
    out.push((name.to_string(), value.to_string()));
  }
  Ok(out)
}

async fn run(argv: &[String]) -> i32 {
  let mut invalid_env = Vec::new();
  let default_prune_days = env_int("APPRISE_STORAGE_PRUNE_DAYS", 30, &mut invalid_env);
  let default_uid_length = env_int("APPRISE_STORAGE_UID_LENGTH", 8, &mut invalid_env);
  let env_storage_path = std::env::var("APPRISE_STORAGE_PATH").ok().map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
  let shown_storage_default =
    env_storage_path.clone().unwrap_or_else(|| if cfg!(windows) { "%APPDATA%/Apprise/cache".into() } else { "~/.local/share/apprise/cache".into() });

  let cli = match args::parse(argv) {
    Ok(cli) => cli,
    Err(e) => {
      eprintln!("{}", e.render());
      return 2;
    }
  };
  if cli.flag("help") {
    print!(
      "{}",
      help::render(&help::HelpDefaults { storage_path: shown_storage_default, storage_prune_days: default_prune_days, storage_uid_length: default_uid_length })
    );
    return 0;
  }

  let debug = cli.flag("debug");
  let verbose = if debug { cli.count("verbose").max(3) } else { cli.count("verbose") };
  logging::init(verbose, true);
  tracing::debug!("Apprise: {}", env!("CARGO_PKG_VERSION"));

  if cli.flag("version") {
    println!("{}", version_message());
    return 0;
  }

  let sysexits = match cli.str("exit_codes").unwrap_or("apprise").trim().to_ascii_lowercase().as_str() {
    "apprise" => false,
    "sysexits" => true,
    v => return usage_error(&format!("The --exit-codes value of {v} is not supported.")),
  };
  let email_input = cli.flag("email_input");
  if email_input && cli.str("body").is_some() {
    return usage_error("The --email-input and --body (-b) options can not be used together.");
  }
  let Ok(attach_max) = usize::try_from(cli.int("email_attach_max").unwrap_or(50)) else {
    return usage_error("The --email-attach-max value can not be lower than zero (0).");
  };
  let notification_type = cli.str("notification_type").unwrap_or("info").trim().to_lowercase();
  let Some(notify_type) =
    ["info", "success", "warning", "failure"].contains(&notification_type.as_str()).then(|| notification_type.parse::<NotifyType>().ok()).flatten()
  else {
    return usage_error(&format!("The --notification-type (-n) value of {notification_type} is not supported."));
  };
  let input_format = cli.str("input_format").unwrap_or("text").trim().to_lowercase();
  let Some(body_format) = ["text", "html", "markdown"].contains(&input_format.as_str()).then(|| input_format.parse::<NotifyFormat>().ok()).flatten() else {
    return usage_error(&format!("The --input-format (-i) value of {input_format} is not supported."));
  };
  let storage_mode = cli.str("storage_mode").unwrap_or("auto").trim().to_lowercase();
  let Ok(storage_mode) = storage_mode.parse::<StorageMode>() else {
    return usage_error(&format!("The --storage-mode (-SM) value of {storage_mode} is not supported."));
  };
  if !invalid_env.is_empty() {
    for (name, value) in &invalid_env {
      println!("The {name} environment variable value of '{value}' is not a valid number.");
    }
    println!("Try 'apprise --help' for more information.");
    return 2;
  }
  let storage_uid_length = cli.int("storage_uid_length").unwrap_or(default_uid_length);
  if storage_uid_length < 2 {
    return usage_error("The --storage-uid-length (-SUL) value can not be lower than two (2).");
  }
  if !cli.strs("plugin_path").is_empty() || std::env::var_os("APPRISE_PLUGIN_PATH").is_some() {
    tracing::warn!("Custom plugin paths are not supported by this build; ignoring --plugin-path (-P).");
  }

  // An explicit --storage-path wins over APPRISE_STORAGE_PATH.
  let storage_path = cli.str("storage_path").map(str::to_string).or(env_storage_path).unwrap_or_else(apprise_core::default_storage_path);
  let storage_path = path_decode(&storage_path);
  let mut asset = AppriseAsset {
    body_format: cli.str("input_format").map(|_| input_format.clone()),
    // As upstream: on, or left to each URL (and to a YAML asset: section)
    interpret_emojis: cli.flag("interpret_emojis").then_some(true),
    // An asset setting, as upstream, so a YAML asset: section can replace it
    interpret_escapes: cli.flag("interpret_escapes"),
    theme: cli.str("theme").unwrap_or("default").to_string(),
    async_mode: !cli.flag("disable_async"),
    storage_path: Some(storage_path.clone()),
    storage_idlen: storage_uid_length as usize,
    storage_mode: storage_mode.clone(),
    ..Default::default()
  };
  if let Some(limit) = cli.float("service_limit") {
    if !limit.is_finite() || limit < 0.0 {
      tracing::error!("AppriseAsset service_timeout must be >= 0 and finite (0 disables the timeout entirely).");
      return 1;
    }
    asset.service_timeout = limit;
  }
  let mut apprise = Apprise::with_asset(asset);
  if let Err(e) = apprise.set_timeout(cli.float("limit").unwrap_or(0.0)) {
    tracing::error!("{}", e);
    return 1;
  }
  let depth = cli.int("recursion_depth").unwrap_or(DEFAULT_RECURSION_DEPTH).max(0) as u32;
  let dry_run = cli.flag("dry_run");
  let mut tags = cli.strs("tag");
  let config = cli.strs("config");

  // `apprise storage ...` (any prefix of "storage").
  let positional = cli.args.clone();
  let storage_action = positional.first().is_some_and(|first| "storage".starts_with(first.as_str()));
  let mut urls = positional.clone();
  let mut url_filters = false;
  if storage_action {
    let mut rest: Vec<String> = positional[1..].to_vec();
    if rest.first().is_some_and(|a| STORAGE_ACTIONS.iter().any(|m| m.starts_with(a.as_str()))) {
      rest.remove(0);
    }
    let filters: Vec<String> = rest.into_iter().filter(|f| apprise_core::attachment::schema_of(f).is_some()).collect();
    url_filters = !filters.is_empty();
    urls = filters;
  }

  if cli.flag("details") {
    print_details();
    return 0;
  }

  // --template-var values fill ${NAME} entries in the configuration.
  let template_values = match template_vars(&cli.strs("template_var")) {
    Ok(values) => values,
    Err(code) => return code,
  };
  if !template_values.is_empty()
    && let Err(e) = apprise.set_template_values(template_values.into_iter().collect())
  {
    tracing::error!("{}", e);
    return 2;
  }

  // Sources, in upstream's order: URLs, --config, APPRISE_URLS, defaults.
  let mut url_mode = false;
  if !urls.is_empty() && (!storage_action || url_filters) {
    url_mode = true;
    for url in &urls {
      add_urls(&mut apprise, url);
    }
    if !config.is_empty() {
      tracing::warn!("You defined both URLs and a --config (-c) entry; Only the URLs will be referenced.");
    }
  } else if !config.is_empty() {
    for source in &config {
      if let Err(e) = apprise.add_config(source, depth).await {
        tracing::warn!("Could not load configuration {}: {}", cwe312_loggable(source, true), e);
      }
    }
  } else if let Some(env_urls) = std::env::var("APPRISE_URLS").ok().filter(|v| !v.trim().is_empty()) {
    tracing::debug!("Loading provided APPRISE_URLS environment variable");
    url_mode = true;
    add_urls(&mut apprise, env_urls.trim());
  } else {
    load_default_configs(&mut apprise, depth).await;
  }
  if url_mode && !tags.is_empty() {
    tracing::warn!("--tag (-g) entries are ignored when using specified URLs");
    tags.clear();
  }

  if !dry_run && apprise.is_empty() && !storage_action {
    println!("You must specify at least one service URL or populated configuration file.");
    println!("Try 'apprise --help' for more information.");
    return if sysexits { 75 } else { 1 };
  }

  // Each --tag is an AND group; the groups are OR'd. Without one, only
  // untagged services are notified (URLs given directly carry no tags).
  let filter = if !tags.is_empty() {
    TagFilter::from_cli(&tags)
  } else if url_mode {
    TagFilter::All
  } else {
    TagFilter::Untagged
  };
  apprise.set_tag_filter(filter);

  if storage_action {
    return storage(&cli, &apprise, &positional, &storage_path, !tags.is_empty(), url_filters, default_prune_days, dry_run);
  }

  let status = if dry_run {
    dry_run_listing(&apprise)
  } else {
    let mut ctx = if email_input {
      let mut raw = Vec::new();
      if std::io::Read::read_to_end(&mut std::io::stdin(), &mut raw).is_err() {
        return if sysexits { 75 } else { 1 };
      }
      match email::parse(&raw, attach_max) {
        Ok(ctx) => ctx,
        Err(err) => {
          tracing::error!("{err}");
          return if sysexits { 65 } else { 1 };
        }
      }
    } else {
      let body = match cli.str("body") {
        Some(b) => b.to_string(),
        None => {
          tracing::trace!("No --body (-b) specified; reading from stdin");
          let mut buf = String::new();
          let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
          buf
        }
      };
      NotifyContext { body, ..Default::default() }
    };
    if let Some(title) = cli.str("title") {
      ctx.title = title.to_owned();
    }
    ctx.notify_type = notify_type;
    ctx.body_format = apprise.asset().body_format.as_deref().and_then(|v| v.parse().ok()).unwrap_or(body_format);
    let sources = cli.strs("attach");
    let start = std::time::Instant::now();
    let mut result = apprise.notify_with_attachments(&ctx, &sources).await;
    if email_input && !ctx.attachments.is_empty() && result.status == ResultStatus::Failure {
      let timed_out = result.results.iter().flat_map(|r| &r.attempts).any(|a| a.status == ResultStatus::Timeout);
      let limit = cli.float("limit").unwrap_or_default();
      let left = if limit > 0.0 { limit - start.elapsed().as_secs_f64() } else { 0.0 };
      if !timed_out && (limit == 0.0 || left > 0.0) && apprise.set_timeout(left).is_ok() {
        tracing::warn!("Sending again without the email's attachments.");
        ctx.attachments.clear();
        ctx.body.push_str("\n\n(The attachments could not be sent.)");
        result = apprise.notify_with_attachments(&ctx, &sources).await;
      }
    }
    tracing::debug!(
      "Finished in {:.2}s. {} service(s) tried ({}): {} sent / {} failed / {} timed out.",
      result.elapsed.as_secs_f64(),
      result.total,
      result.status,
      result.succeeded,
      result.failed,
      result.timed_out()
    );
    result.status
  };
  // Let services give back what they hold, as upstream does on exit (a
  // Matrix login kept only in memory is logged out).
  apprise.close().await;
  apprise.flush_stores();
  exit_code(status, sysexits)
}
fn exit_code(status: ResultStatus, sysexits: bool) -> i32 {
  if !sysexits {
    return status.exit_code();
  }
  match status {
    ResultStatus::Success | ResultStatus::Partial => 0,
    ResultStatus::NoMatch => 67,
    ResultStatus::Failure | ResultStatus::Timeout => 75,
  }
}

/// `--dry-run`: list what would be notified, with its storage UID and tags.
fn dry_run_listing(apprise: &Apprise) -> ResultStatus {
  let (lines, status) = dry_run_lines(apprise, columns());
  for line in lines {
    println!("{line}");
  }
  status
}

/// The `--dry-run` listing: every entry the tag filter selects, in
/// configuration order, as upstream lists them. Entries the template
/// values cannot build are listed where they are and count as failures,
/// as a real run would count them; entries with template variables also
/// show which ones they use.
fn dry_run_lines(apprise: &Apprise, columns: usize) -> (Vec<String>, ResultStatus) {
  let mut lines = Vec::new();
  let mut listed = 0usize;
  let mut unresolved = 0usize;
  for selected in apprise.select(apprise.tag_filter()) {
    listed += 1;
    let (url, uid, tags, template) = match &selected {
      Selected::Service { service, template } => {
        (shown_url(&**service), apprise.url_id(&**service).unwrap_or_else(|| "- n/a -".to_string()), sorted_tags(&**service), *template)
      }
      Selected::Unresolved(entry) => {
        unresolved += 1;
        let mut tags: Vec<String> = apprise_core::tag::parse_service_tags(&entry.tags()).iter().map(|t| t.name().to_string()).collect();
        tags.sort();
        (privacy_url(&entry.display_url()), "- template; unresolved, would not send -".to_string(), tags, Some(*entry))
      }
    };
    lines.push(format!("{:>4}. {}", listed, fit(&url, columns.saturating_sub(8), columns.saturating_sub(9))));
    lines.push(format!("{:>10}: {}", "uid", uid));
    if !tags.is_empty() {
      lines.push(format!("{:>10}: {}", "tags", tags.join(", ")));
    }
    if let Some(entry) = template {
      let required = entry.required();
      let names: Vec<String> = entry.names.iter().map(|n| format!("{} ({})", n, if required.contains(n) { "required" } else { "has default" })).collect();
      lines.push(format!("{:>10}: {}", "template", names.join(", ")));
    }
  }
  if unresolved > 0 {
    lines.push(String::new());
    lines.push(format!("{unresolved} of {listed} matched entries could not be resolved and would not be sent. Check the log for the reason."));
  }
  let status = match (listed, unresolved) {
    (0, _) => ResultStatus::NoMatch,
    (_, 0) => ResultStatus::Success,
    (l, u) if l == u => ResultStatus::Failure,
    _ => ResultStatus::Partial,
  };
  (lines, status)
}

/// `apprise storage [list|prune|clear] [UID-prefix|URL]...`.
#[allow(clippy::too_many_arguments)]
fn storage(
  cli: &args::Parsed,
  apprise: &Apprise,
  positional: &[String],
  path: &Path,
  tagged: bool,
  url_filters: bool,
  default_prune_days: i64,
  dry_run: bool,
) -> i32 {
  let mut prune_days = cli.int("storage_prune_days").unwrap_or(default_prune_days);
  if prune_days < 0 {
    return usage_error("The --storage-prune-days (-SPD) value can not be lower than zero (0).");
  }
  let mut rest: Vec<String> = positional[1..].to_vec();
  let mut action = "list";
  if let Some(first) = rest.first()
    && let Some(found) = STORAGE_ACTIONS.iter().find(|a| a.starts_with(first.as_str()))
  {
    action = if *found == "clean" { "clear" } else { found };
    rest.remove(0);
  }
  let uid_filters: Vec<String> = rest.iter().filter(|f| apprise_core::attachment::schema_of(f).is_none()).map(|f| f.to_lowercase()).collect();

  // The loaded services' namespaces, in load order.
  let services: Vec<Arc<dyn Notify>> = if tagged { apprise.find().collect() } else { apprise.services().collect() };
  let mut uids: Vec<(String, Vec<&dyn Notify>, StoreState, u64)> = Vec::new();
  for svc in services.iter().map(AsRef::as_ref) {
    let Some(id) = apprise.url_id(svc) else { continue };
    if !uid_filters.is_empty() && !uid_filters.iter().any(|u| id.starts_with(u.as_str())) {
      tracing::trace!("Storage: plugin uid '{}' excluded by filter {:?}", id, uid_filters);
      continue;
    }
    match uids.iter_mut().find(|(u, ..)| *u == id) {
      Some(entry) => entry.1.push(svc),
      None => uids.push((id, vec![svc], StoreState::Unused, 0)),
    }
  }
  let scoped =
    |uids: &[(String, Vec<&dyn Notify>, StoreState, u64)]| uids.iter().map(|(u, ..)| u.clone()).chain(uid_filters.iter().cloned()).collect::<Vec<String>>();

  if action == "list" {
    let detected = if url_filters {
      let ns = scoped(&uids);
      if ns.is_empty() { Vec::new() } else { PersistentStore::disk_scan(path, &ns, true) }
    } else {
      PersistentStore::disk_scan(path, &uid_filters, true)
    };
    for id in detected {
      let size = apprise_core::utils::disk::dir_size(&path.join(&id), 3).unwrap_or(0);
      match uids.iter_mut().find(|(u, ..)| *u == id) {
        Some(entry) => {
          entry.2 = StoreState::Active;
          entry.3 = size;
        }
        None if !tagged => uids.push((id, Vec::new(), StoreState::Stale, size)),
        None => {}
      }
    }
    let columns = columns();
    for (idx, (uid, plugins, state, size)) in uids.iter().enumerate() {
      if idx > 0 {
        println!();
      }
      println!("{:>4}. {:<52} {:<8} {}", idx + 1, uid, bytes_to_str(*size), state.as_str());
      for svc in plugins {
        println!("{:>7} {}", "-", fit(&shown_url(*svc), columns.saturating_sub(8), columns.saturating_sub(11)));
        let tags = sorted_tags(*svc);
        if !tags.is_empty() {
          println!("{:>10}: {}", "tags", tags.join(", "));
        }
      }
    }
    return 0;
  }

  if action == "clear" {
    prune_days = 0;
  }
  let namespaces: Option<Vec<String>> = if url_filters || tagged {
    let ns = scoped(&uids);
    if ns.is_empty() {
      return 0;
    }
    Some(ns)
  } else {
    (!uid_filters.is_empty()).then(|| uid_filters.clone())
  };
  // Upstream crashes on a day count this large. No file is that old, so
  // prune nothing: past the clock's range `disk_prune()` matches no file.
  let expires = (prune_days as u64).saturating_mul(86_400);
  PersistentStore::disk_prune(path, namespaces.as_deref(), Some(expires), !dry_run);
  0
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn test_split_urls_like_upstream() {
    assert_eq!(parse_urls("json://a?to=x,y, json://b json://c;xml://d"), vec!["json://a?to=x,y", "json://b", "json://c", "xml://d"]);
    assert_eq!(parse_urls("foo"), vec!["foo"]);
    assert_eq!(parse_urls("-x"), vec!["-x"]);
    assert_eq!(parse_urls("json://a/b c"), vec!["json://a/b c"]);
  }

  #[test]
  fn test_bytes_to_str_like_upstream() {
    let got: Vec<String> = [0, 1, 1023, 1024, 1536, 1_048_576, 5 * 1024u64.pow(3), 3 * 1024u64.pow(4)].iter().map(|v| bytes_to_str(*v)).collect();
    assert_eq!(got, vec!["0.00B", "1.00B", "1023.00B", "1.00KB", "1.50KB", "1.00MB", "5.00GB", "3.00TB"]);
  }

  #[test]
  fn test_template_vars_are_validated() {
    assert_eq!(template_vars(&["a=1".into(), "B=x=y".into()]).unwrap(), vec![("a".into(), "1".into()), ("B".into(), "x=y".into())]);
    assert_eq!(template_vars(&["bad".into()]), Err(2));
    assert_eq!(template_vars(&["a-b=1".into()]), Err(2));
    assert_eq!(template_vars(&["a=1".into(), "A=2".into()]), Err(2));
  }

  #[tokio::test]
  async fn test_dry_run_lists_entries_in_configuration_order() {
    let yaml = "template:\n  - token\nurls:\n  - json://${TOKEN}@first.example\n  - json://second.example\n  - xml://third.example/${TOKEN}\n";
    let mut apprise = Apprise::new();
    if apprise.add_config_text(yaml, Some(apprise_core::config::ConfigFormat::Yaml), 0).await.is_err() {
      return; // a build without YAML support
    }
    let urls = |lines: &[String]| -> Vec<String> {
      lines.iter().filter_map(|l| l.trim_start().split_once(". ").filter(|(n, _)| n.parse::<usize>().is_ok())).map(|(_, url)| url.to_string()).collect()
    };
    let (lines, status) = dry_run_lines(&apprise, 200);
    assert_eq!(urls(&lines), vec!["json://$...}@first.example", "json://second.example", "xml://third.example/$...}"]);
    assert_eq!(lines[1], "       uid: - template; unresolved, would not send -");
    assert_eq!(lines[2], "  template: token (required)");
    assert!(!lines[4].contains("template"), "{lines:?}");
    assert_eq!(lines.last().unwrap(), "2 of 3 matched entries could not be resolved and would not be sent. Check the log for the reason.");
    assert_eq!(status, ResultStatus::Partial);

    // Once built, a template entry still says which variables it uses
    apprise.set_template_values([("token".to_string(), "abc".to_string())].into()).unwrap();
    let (lines, status) = dry_run_lines(&apprise, 200);
    assert_eq!(urls(&lines), vec!["json://a...c@first.example", "json://second.example", "xml://third.example/a...c"]);
    assert_eq!(lines.iter().filter(|l| *l == "  template: token (required)").count(), 2);
    assert!(!lines[1].contains("unresolved"));
    assert_eq!(status, ResultStatus::Success);
  }

  #[test]
  fn test_details_show_url_templates_like_upstream() {
    let lines = details_lines();
    let block = |name: &str| -> Vec<String> {
      let start = lines.iter().position(|l| l.starts_with(&format!("+ {name} "))).unwrap_or_else(|| panic!("{name} is not listed"));
      lines[start..].iter().take_while(|l| !l.is_empty()).cloned().collect()
    };
    // Several schemas: listed, and templates keep {schema}
    assert_eq!(
      block("46elks"),
      vec![
        "+ 46elks                         | Schema(s): 46elks, elks",
        "   - {schema}://{user}:{password}@{from_phone}",
        "   - {schema}://{user}:{password}@{from_phone}/{targets}",
      ]
    );
    // One schema: no schema list, and {schema} is filled in
    assert_eq!(block("Africas Talking"), vec!["+ Africas Talking                ", "   - atalk://{appuser}@{apikey}/{targets}"]);
    // A template that names its schema is kept as written
    assert_eq!(
      block("AWS Simple Email Service (SES)"),
      vec![
        "+ AWS Simple Email Service (SES) ",
        "   - ses://{from_email}/{access_key_id}/{secret_access_key}/{region}/{targets}",
        "   - ses://{from_email}/{access_key_id}/{secret_access_key}/{region}",
      ]
    );
    // Every service this build supports has upstream's templates
    for d in Apprise::all_service_details() {
      assert!(d.protocols.iter().any(|p| !url_templates::url_templates(p).is_empty()), "{} has no URL templates", d.service_name);
    }
  }

  #[test]
  fn test_with_schema() {
    assert_eq!(with_schema("{schema}://{host}/{token}", "gotify"), "gotify://{host}/{token}");
    assert_eq!(with_schema("ses://{from_email}/{region}", "ses"), "ses://{from_email}/{region}");
    assert_eq!(with_schema("{host}", "x"), "{host}");
  }

  #[test]
  fn test_fit() {
    assert_eq!(fit("abcdef", 6, 3), "abcdef");
    assert_eq!(fit("abcdefg", 6, 3), "abc...");
  }

  /// A local server that answers 200 and passes on the body of every POST.
  async fn json_recorder() -> (u16, tokio::sync::mpsc::UnboundedReceiver<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        let tx = tx.clone();
        tokio::spawn(async move {
          let mut data = Vec::new();
          let mut buf = [0u8; 4096];
          let body = loop {
            let Ok(n) = stream.read(&mut buf).await else { return };
            if n == 0 {
              return;
            }
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data);
            let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
            let length = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)));
            if body.len() >= length.unwrap_or(0) {
              break head.starts_with("POST ").then(|| body.to_string());
            }
          };
          let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
          if let Some(body) = body {
            let _ = tx.send(body);
          }
        });
      }
    });
    (port, rx)
  }

  /// `-j` turns emojis on in the asset, as upstream's CLI does, so a YAML
  /// `asset: interpret_emojis: no` can turn them back off; without `-j`
  /// the asset has no value for YAML to replace (`u2_cli.sh`).
  #[tokio::test]
  async fn test_interpret_emojis_is_an_asset_setting() {
    if Apprise::new().add_config_text("urls: []", Some(apprise_core::config::ConfigFormat::Yaml), 0).await.is_err() {
      return; // a build without YAML support
    }
    let (port, mut rx) = json_recorder().await;
    let dir = std::env::temp_dir().join(format!("apprise-cli-emojis-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (asset, flag, converted) in [("", true, true), ("asset:\n  interpret_emojis: no\n", true, false), ("asset:\n  interpret_emojis: yes\n", false, false)] {
      let config = dir.join("emojis.yml");
      std::fs::write(&config, format!("{asset}urls:\n  - json://127.0.0.1:{port}/\n")).unwrap();
      let mut argv: Vec<String> = ["-c", &config.to_string_lossy(), "-b", "B :smile:", "-t", "T :fire:"].map(String::from).to_vec();
      if flag {
        argv.insert(0, "-j".into());
      }
      assert_eq!(run(&argv).await, 0, "{asset:?}");
      let body = rx.recv().await.unwrap();
      assert_eq!(body.contains("\"B \u{1f604}\""), converted, "{asset:?} -j={flag}: {body}");
      assert_eq!(body.contains("\"B :smile:\""), !converted, "{asset:?} -j={flag}: {body}");
    }
    std::fs::remove_dir_all(&dir).ok();
  }

  /// `-e` sets the asset's interpret_escapes, as upstream's CLI does, so a
  /// YAML `asset: interpret_escapes:` replaces it either way.
  #[tokio::test]
  async fn test_interpret_escapes_is_an_asset_setting() {
    if Apprise::new().add_config_text("urls: []", Some(apprise_core::config::ConfigFormat::Yaml), 0).await.is_err() {
      return; // a build without YAML support
    }
    let (port, mut rx) = json_recorder().await;
    let dir = std::env::temp_dir().join(format!("apprise-cli-escapes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Upstream, for each: -e alone, neither, -e with YAML no, YAML yes alone
    for (asset, flag, interpreted) in
      [("", true, true), ("", false, false), ("asset:\n  interpret_escapes: no\n", true, false), ("asset:\n  interpret_escapes: yes\n", false, true)]
    {
      let config = dir.join("escapes.yml");
      std::fs::write(&config, format!("{asset}urls:\n  - json://127.0.0.1:{port}/\n")).unwrap();
      let mut argv: Vec<String> = ["-c", &config.to_string_lossy(), "-b", r"a\tb"].map(String::from).to_vec();
      if flag {
        argv.insert(0, "-e".into());
      }
      assert_eq!(run(&argv).await, 0, "{asset:?}");
      let body = rx.recv().await.unwrap();
      // A real tab is \t in the JSON; a literal backslash-t is \\t
      assert_eq!(body.contains(r#""a\tb""#), interpreted, "{asset:?} -e={flag}: {body}");
      assert_eq!(body.contains(r#""a\\tb""#), !interpreted, "{asset:?} -e={flag}: {body}");
    }
    std::fs::remove_dir_all(&dir).ok();
  }

  /// A homeserver on a local port that answers logins, joins, sends and
  /// logouts, and the `METHOD /path` of each request it got.
  async fn fake_homeserver() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        let log = log.clone();
        tokio::spawn(async move {
          let (read, mut write) = stream.split();
          let mut reader = BufReader::new(read);
          // Connections are kept alive between requests.
          loop {
            let mut request = String::new();
            let mut length = 0;
            if reader.read_line(&mut request).await.unwrap_or(0) == 0 {
              return;
            }
            loop {
              let mut header = String::new();
              if reader.read_line(&mut header).await.unwrap_or(0) == 0 {
                return;
              }
              if header == "\r\n" {
                break;
              }
              if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
              {
                length = value.trim().parse().unwrap_or(0);
              }
            }
            let mut body = vec![0; length];
            if reader.read_exact(&mut body).await.is_err() {
              return;
            }
            let mut parts = request.split_whitespace();
            let verb = parts.next().unwrap_or_default();
            let path = parts.next().unwrap_or_default().split('?').next().unwrap_or_default();
            // Other local processes probe `/`.
            if path != "/" {
              log.lock().unwrap().push(format!("{verb} {path}"));
            }
            let answer = match path {
              p if p.ends_with("/login") => r#"{"access_token": "tok", "user_id": "@bot:localhost", "device_id": "D"}"#,
              p if p.contains("/join/") => r#"{"room_id": "!r:localhost"}"#,
              _ => "{}",
            };
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{answer}", answer.len());
            if write.write_all(reply.as_bytes()).await.is_err() {
              return;
            }
          }
        });
      }
    });
    (address, seen)
  }

  /// As upstream's `NotifyMatrix.__del__` at exit: a login the store does
  /// not keep is logged out, one it keeps is not.
  #[tokio::test]
  async fn test_matrix_login_kept_in_memory_is_logged_out_on_exit() {
    let dir = std::env::temp_dir().join(format!("apprise-cli-matrix-{}", std::process::id()));
    let path = dir.to_string_lossy().into_owned();
    for (storage, logout) in [(["-SM", "memory"], true), (["-S", &path], false)] {
      let (address, seen) = fake_homeserver().await;
      let url = format!("matrix://user:pass@{address}/!r:localhost?e2ee=no");
      let argv: Vec<String> = storage.iter().chain(&["-b", "hi", &url]).map(ToString::to_string).collect();
      assert_eq!(run(&argv).await, 0, "{argv:?}");
      let lines = seen.lock().unwrap().clone();
      assert_eq!(lines.first().map(String::as_str), Some("POST /_matrix/client/v3/login"), "{lines:?}");
      assert_eq!(lines.iter().any(|l| l == "POST /_matrix/client/v3/logout"), logout, "{lines:?}");
      assert!(lines.last().unwrap().contains(if logout { "/logout" } else { "/send/" }), "{lines:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
  }

  /// A day count reaching back past the clock's range prunes nothing.
  /// Upstream raises `OverflowError` from about 739,000 days.
  #[tokio::test]
  async fn test_huge_prune_days_prune_nothing() {
    let dir = std::env::temp_dir().join(format!("apprise-cli-prune-{}", std::process::id()));
    let file = dir.join("abcdef12").join("var").join("default.psdata");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"data").unwrap();
    std::fs::File::options().append(true).open(&file).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
    let path = dir.to_string_lossy().into_owned();
    let config = dir.join("none.yml").to_string_lossy().into_owned();
    let argv = |days: &str| ["storage", "prune", "-SPD", days, "-S", &path, "-c", &config].map(String::from).to_vec();
    // Too far back for the clock, then too many seconds for a u64
    for days in ["150000000000000", "9223372036854775807"] {
      assert_eq!(run(&argv(days)).await, 0, "{days}");
      assert!(file.exists(), "{days}");
    }
    assert_eq!(run(&argv("1")).await, 0);
    assert!(!file.exists());
    std::fs::remove_dir_all(&dir).ok();
  }
}
