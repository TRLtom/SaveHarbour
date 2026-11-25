//! `saveharbour devices`.

use crate::app::App;
use crate::args::Devices;
use crate::commands::{Output, recovered};
use anyhow::Result;
use saveharbour_core::Error;
use saveharbour_core::store::DeviceFile;
use saveharbour_core::sync::Syncer;
use serde_json::json;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use time::format_description::well_known::Rfc3339;

/// Text of other devices, safe to print.
pub fn plain(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(64).collect()
}

/// Run one action.
pub fn devices(app: &App, action: Option<Devices>) -> Result<Output> {
    // Asked without holding the engine.
    let remote = app.remote().and_then(|r| match r {
        Some(r) => Syncer::devices(r.backend()).map(Some),
        None => Ok(None),
    });
    if app.interrupt.raised() {
        return crate::backend::interrupted();
    }
    match action {
        None => list(app, remote),
        Some(Devices::Adopt { id }) => adopt(app, remote, &id),
    }
}

type Known = Vec<(String, DeviceFile)>;

fn list(app: &App, remote: saveharbour_core::Result<Option<Known>>) -> Result<Output> {
    let engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let store = engine.store();
    let (me, my_name) = (store.device_id(), engine.device_name());
    let mut all: BTreeMap<String, Option<DeviceFile>> = BTreeMap::new();
    all.insert(me.to_owned(), None);
    all.extend(store.devices()?.into_iter().map(|(id, d)| (id, Some(d))));
    let (found, error) = match remote {
        Ok(r) => (r.unwrap_or_default(), None),
        Err(e) => (Vec::new(), Some(e)),
    };
    for (id, d) in found {
        let newer = |old: &DeviceFile| old.last_seen < d.last_seen;
        if all.get(&id).is_none_or(|o| o.as_ref().is_none_or(newer)) {
            all.insert(id, Some(d));
        }
    }
    let (mut text, mut out) = (String::new(), Vec::new());
    for (id, d) in &all {
        let this = id == me;
        let name = match d {
            Some(d) if !this => d.name.as_str(),
            _ => my_name,
        };
        let platform = d.as_ref().map(|d| d.platform.as_str());
        let seen = d.as_ref().map(|d| d.last_seen.format(&Rfc3339)).transpose()?;
        let mark = if this { '*' } else { ' ' };
        write!(text, "{mark} {id}  {}", plain(name))?;
        if let Some(p) = platform {
            write!(text, "  {}", plain(p))?;
        }
        if let Some(s) = &seen {
            write!(text, "  last seen {s}")?;
        }
        text.push_str(if this { "  (this device)\n" } else { "\n" });
        out.push(json!({ "id": id, "name": name, "platform": platform, "last_seen": seen,
            "clock_skew_ms": d.as_ref().map(|d| d.clock_skew_ms), "this": this }));
    }
    // An incomplete list must not pass for a complete one.
    let code = error.as_ref().map_or(0, crate::core_code);
    if let Some(e) = &error {
        eprintln!("error: the list is incomplete: {e}");
    }
    let error = error.map(|e| json!({ "code": code, "message": e.to_string() }));
    let json = json!({ "this": { "id": me, "name": my_name }, "devices": out, "error": error,
        "recovered": recovered });
    let mut o = Output::ok(text, json)?;
    o.code = code;
    Ok(o)
}

fn adopt(app: &App, remote: saveharbour_core::Result<Option<Known>>, id: &str) -> Result<Output> {
    let mut engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let old = engine.store().device_id().to_owned();
    let mut known = engine.store().devices()?;
    if id != old && !known.iter().any(|(k, _)| k == id) {
        // Not here, so the backend has to know it. A typing error would become a
        // new identity.
        known.extend(remote?.unwrap_or_default());
        if !known.iter().any(|(k, _)| k == id) {
            return Err(Error::NotFound(format!("device {id:?}; see `saveharbour devices`")).into());
        }
    }
    engine.adopt_device(id)?;
    let text = match old == id {
        true => format!("this device is {id} already"),
        false => format!("this device is {id} now; it was {old}\nNo other device may use that id"),
    };
    Output::ok(text, json!({ "id": id, "previous": old, "recovered": recovered }))
}
