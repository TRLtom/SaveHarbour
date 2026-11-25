//! `saveharbour backend`.

use crate::app::App;
use crate::args::{Backend, BackendOptions, Credential, Kind, Login};
use crate::commands::Output;
use anyhow::Result;
use saveharbour_core::Error;
use saveharbour_core::backend::{LocalBackend, Probe, StorageBackend};
use saveharbour_core::config::{BackendConfig, BackendKind};
use saveharbour_core::credentials::{Credentials, Source, default_ref};
use saveharbour_core::fsx::Fsx;
use saveharbour_core::skew::Skew;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{BufRead, IsTerminal, Read, Write as _};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Longest secret read from stdin.
const MAX_SECRET: u64 = 64 * 1024;

/// Run one action.
pub fn backend(app: &mut App, action: Backend) -> Result<Output> {
    match action {
        Backend::Set { kind, options } => set(app, kind, options),
        Backend::Test => test(app),
        Backend::Show => show(app),
        Backend::Login(login) | Backend::Credential { action: Credential::Set(login) } => {
            store_credentials(app, login)
        }
    }
}

/// Name of a kind.
pub fn name(kind: BackendKind) -> &'static str {
    match kind {
        BackendKind::Local => "local",
        BackendKind::Webdav => "webdav",
        BackendKind::S3 => "s3",
    }
}

fn set(app: &mut App, kind: Kind, o: BackendOptions) -> Result<Output> {
    let kind = match kind {
        Kind::Local => BackendKind::Local,
        Kind::Webdav => BackendKind::Webdav,
        Kind::S3 => BackendKind::S3,
    };
    let old = app.config.backend.clone().unwrap_or_default();
    let given =
        [&o.endpoint, &o.bucket, &o.prefix, &o.region, &o.provider, &o.vendor, &o.credential_ref];
    if kind == BackendKind::Local && given.iter().any(|v| v.is_some()) {
        return Err(Error::Invalid("the local backend has no settings".into()).into());
    }
    let mut new = match kind {
        BackendKind::Local => BackendConfig::default(),
        _ if kind == old.kind => old.clone(),
        _ => BackendConfig { kind, ..BackendConfig::default() },
    };
    let put = |to: &mut Option<String>, v: Option<String>| {
        if let Some(v) = v {
            *to = Some(v.trim().to_owned()).filter(|v| !v.is_empty());
        }
    };
    put(&mut new.endpoint, o.endpoint);
    put(&mut new.bucket, o.bucket);
    put(&mut new.prefix, o.prefix);
    put(&mut new.region, o.region);
    put(&mut new.provider, o.provider);
    put(&mut new.vendor, o.vendor);
    put(&mut new.credential_ref, o.credential_ref.clone());
    let named = o.credential_ref.is_some() && new.credential_ref.is_some();
    let same_server = old.kind == kind && old.endpoint == new.endpoint;
    if kind == BackendKind::Local {
        new.credential_ref = None;
    } else if !named && !(same_server && new.credential_ref.is_some()) {
        // A password is never sent to a server it was not entered for.
        new.credential_ref = Some(default_ref(kind, new.endpoint.as_deref().unwrap_or_default()));
    }
    let path = app.config_path.clone();
    app.config.save_backend(&path, &Fsx::default(), new.clone())?;
    let mut text = format!("backend: {}\n", name(kind));
    let mut warnings = Vec::new();
    let mut login = false;
    if let Some(r) = &new.credential_ref {
        login = matches!(app.credentials().resolve(r), Err(Error::CredentialsMissing(_)));
        if login {
            writeln!(text, "next: saveharbour backend login")?;
        }
        if new.endpoint.as_deref().is_some_and(|e| e.starts_with("http://")) {
            warnings.push("http:// is not encrypted: others on the network can read saves");
        }
    }
    warnings.iter().for_each(|w| eprintln!("warning: {w}"));
    let json = json!({ "backend": new, "needs_login": login, "warnings": warnings });
    Output::ok(text, json)
}

/// Scheme, host and path: what cannot be a secret.
fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return "(not a URL)".into() };
    let cut = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let cut = cut.split(['?', '#']).next().unwrap_or_default();
    let mark = if cut.len() == rest.len() { "" } else { " (parts hidden)" };
    format!("{scheme}://{cut}{mark}")
}

fn show(app: &App) -> Result<Output> {
    let b = app.config.backend.clone().unwrap_or_default();
    let mut fields = vec![("kind", Some(name(b.kind).to_owned()))];
    fields.push(("endpoint", b.endpoint.as_deref().map(redact_url)));
    let problem = b.validate().err().map(|e| e.to_string());
    // What does not belong there may be a secret in the wrong place.
    if problem.is_none() {
        fields.extend([
            ("bucket", b.bucket.clone()),
            ("prefix", b.prefix.clone()),
            ("region", b.region.clone()),
            ("provider", b.provider.clone()),
            ("vendor", b.vendor.clone()),
            ("credential_ref", b.credential_ref.clone()),
        ]);
        if let Some(r) = b.credential_ref.as_deref().filter(|_| b.kind != BackendKind::Local) {
            let found = match app.credentials().resolve(r) {
                Ok((_, source)) => place(source).to_owned(),
                Err(e) => e.to_string(),
            };
            fields.push(("credentials", Some(found)));
        }
    }
    fields.push(("problem", problem));
    let (mut text, mut json) = (String::new(), serde_json::Map::new());
    for (k, v) in fields {
        if let Some(v) = &v {
            writeln!(text, "{k}: {v}")?;
        }
        json.insert(k.into(), v.into());
    }
    Output::ok(text, json!({ "backend": json }))
}

/// Where credentials are.
pub fn place(source: Source) -> &'static str {
    match source {
        Source::Keyring => "in the OS keyring",
        Source::Fallback => "in credentials.toml, unencrypted",
    }
}

/// Probe, and how far this clock is ahead of the backend's, in ms.
pub fn probe(backend: &dyn StorageBackend) -> saveharbour_core::Result<(Probe, Option<i64>)> {
    let before = OffsetDateTime::now_utc();
    let probe = backend.probe()?;
    let mut skew = Skew::default();
    if let Some(server) = probe.server_time {
        skew.add(before, OffsetDateTime::now_utc(), server);
    }
    Ok((probe, skew.samples_ms().first().copied()))
}

fn test(app: &App) -> Result<Output> {
    let remote = app.remote()?;
    let local = LocalBackend::new(&app.store_dir, Fsx::default());
    let kind = app.config.backend.as_ref().map_or(BackendKind::Local, |b| b.kind);
    let done = probe(remote.as_ref().map_or(&local as &dyn StorageBackend, |r| r.backend()));
    if app.interrupt.raised() {
        return interrupted();
    }
    let (p, skew) = done.map_err(|e| match e {
        Error::Offline(at) => Error::BackendUnavailable(format!("{at} does not exist")),
        e => e,
    })?;
    let c = p.capabilities;
    let time = p.server_time.map(|t| t.format(&Rfc3339)).transpose()?;
    let yes = |b| if b { "yes" } else { "no" };
    let mut text = format!("{}: ok\n", name(kind));
    writeln!(text, "atomic replace: {}", yes(c.atomic_replace))?;
    writeln!(text, "server-side move: {}", yes(c.server_side_move))?;
    writeln!(text, "server time: {}", time.as_deref().unwrap_or("not reported"))?;
    writeln!(text, "clock skew: {}", skew.map_or("unknown".into(), |s| format!("{s:+} ms")))?;
    let off = skew.is_some_and(|s| Skew::from(vec![s]).warning_ms().is_some());
    if off {
        eprintln!("warning: this clock is off by more than five minutes");
    }
    let caps = json!({
        "atomic_replace": c.atomic_replace, "server_side_move": c.server_side_move,
    });
    let json = json!({ "ok": true, "kind": name(kind), "capabilities": caps,
        "server_time": time, "skew_ms": skew, "skew_warning": off });
    Output::ok(text, json)
}

/// The user asked to stop.
pub fn interrupted() -> Result<Output> {
    let json = json!({ "interrupted": true });
    Ok(Output { text: "interrupted".into(), json, code: crate::remote::INTERRUPTED })
}

fn store_credentials(app: &App, login: Login) -> Result<Output> {
    let invalid = |m: &str| Error::Invalid(m.into());
    if !login.extra.is_empty() {
        let m = "secrets are not taken from the command line; enter them when asked, or on stdin";
        return Err(invalid(m).into());
    }
    let b = app.config.backend.clone().unwrap_or_default();
    if b.kind == BackendKind::Local {
        return Err(invalid("set up a backend first: saveharbour backend set").into());
    }
    b.validate()?;
    let name = b.credential_ref.unwrap_or_default();
    let (what, secret_is) = match b.kind {
        BackendKind::S3 => ("access key id", "secret access key"),
        _ => ("user name", "password"),
    };
    let asked = std::io::stdin().is_terminal();
    let user = match login.user {
        Some(u) => u,
        None if asked => {
            eprint!("{what}: ");
            std::io::stderr().flush()?;
            read_line()?
        }
        None => return Err(invalid(&format!("--user is missing ({what})")).into()),
    };
    let user = user.trim().to_owned();
    let secret = match asked {
        true => rpassword::prompt_password(format!("{secret_is}: "))?,
        false => read_line()?,
    };
    if user.is_empty() || user.contains(char::is_control) {
        return Err(invalid(&format!("the {what} cannot be used")).into());
    }
    if secret.is_empty() || secret.contains(char::is_control) {
        return Err(invalid(&format!("the {secret_is} is empty or not a single line")).into());
    }
    let value = match b.kind {
        BackendKind::S3 => {
            Credentials::S3 { access_key_id: user, secret_access_key: secret.into() }
        }
        _ => Credentials::Webdav { user, password: secret.into() },
    };
    let store = app.credentials();
    let source = store.store(&name, &value)?;
    let mut warning = Value::Null;
    if source == Source::Fallback {
        let access =
            if cfg!(unix) { "only you can read it" } else { "it is as private as its folder" };
        let w = format!(
            "the OS keyring cannot be used, so the credentials are in {}, unencrypted; {access}",
            store.fallback_file().display()
        );
        eprintln!("warning: {w}");
        warning = w.into();
    }
    let text = format!("credentials stored {}", place(source));
    Output::ok(text, json!({ "credential_ref": name, "stored": source, "warning": warning }))
}

/// One line of stdin, without its end.
fn read_line() -> Result<String> {
    let mut line = String::new();
    std::io::stdin().lock().take(MAX_SECRET).read_line(&mut line).map_err(|e| {
        // Bytes that are not text are not repeated.
        Error::Invalid(format!("stdin cannot be read: {:?}", e.kind()))
    })?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_redacted() {
        for (url, want) in [
            ("https://s3.example:9000/a", "https://s3.example:9000/a"),
            ("https://u:hunter2@x/a", "https://x/a (parts hidden)"),
            ("https://u:hun@t/er2@x", "https://x (parts hidden)"),
            ("https://x/?token=hunter2", "https://x/ (parts hidden)"),
            ("https://x/#hunter2", "https://x/ (parts hidden)"),
            ("u:hunter2@x", "(not a URL)"),
        ] {
            assert_eq!(redact_url(url), want);
        }
    }
}
