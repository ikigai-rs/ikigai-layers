//! The first configuration writes (ledger #4309; `docs/design/runtime-layers.md` section 10,
//! follow-up 3): a collaboration's manifest and its mounts, written while the host runs.
//!
//! ```text
//! urn:layers:collab:name:{collab}                       Sink           the whole manifest
//! urn:layers:collab:name:{collab}:mount:layer:{layer}   Sink, Delete   one [[mount]] table
//! ```
//!
//! Each needs `urn:cap:layers:admin:collab:name:{collab}` ([`admin_collab_cap`]), which only
//! the `[admin]` table of `layers.toml` gives, names `if=<revision>` and goes through
//! [`Host::change`], the staged check [`Host::apply_change`] runs, with no check of its own:
//! a refusal is the host's own sentence. `check=true` runs every step up to the writing and
//! writes nothing. A mount write edits the manifest with `toml_edit`, so comments, order and
//! the other mounts stay byte for byte.

use super::*;

use crate::change::Outcome;
use crate::config::{admin_collab_cap, CAP_ADMIN_COLLAB_PREFIX};

use super::admin::{collab_resource, mount_resource, REVISION};

/// The family every write here declares; the collaboration's own is checked on invoke.
pub(super) fn write_family() -> String {
    format!("{CAP_ADMIN_COLLAB_PREFIX}*")
}

/// The largest body a write takes: a manifest is a few kilobytes.
pub const MAX_WRITE_BYTES: usize = 256 * 1024;

/// The deepest a body may nest arrays and tables: a manifest nests two deep.
pub const MAX_WRITE_NESTING: usize = 16;

/// What a write names.
#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    /// `urn:layers:collab:name:{collab}`.
    Manifest,
    /// `urn:layers:collab:name:{collab}:mount:layer:{layer}`.
    Mount,
}

/// The actions a write resource declares beside its Source.
pub(super) fn actions(target: Target) -> Vec<ActionSpec> {
    let common = |action: ActionSpec| {
        action
            .input(
                ArgSpec::new("if")
                    .summary(
                        "the revision the write was prepared against, as urn:layers:revision \
                         answers it; required (a Delete may pipe it as content instead)",
                    )
                    .class(xsd("string"))
                    .optional(),
            )
            .input(
                ArgSpec::new("check")
                    .summary("true: check the write and answer it, writing nothing")
                    .class(xsd("boolean"))
                    .default_value("false"),
            )
            .input(as_spec(&[TEXT, JSON]))
            .output(TEXT)
            .output(JSON)
            .requires(write_family())
    };
    let content = |summary: &str| {
        ArgSpec::new("content")
            .summary(summary.to_string())
            .class(xsd("string"))
    };
    match target {
        Target::Manifest => vec![common(
            ActionSpec::new(Verb::Sink)
                .summary(
                    "replace this collaboration's manifest, checked as the host checks its \
                     configuration; needs urn:cap:layers:admin:collab:name:{collab}",
                )
                .input(content(
                    "the whole manifest, as TOML or as JSON with the same keys",
                )),
        )],
        Target::Mount => vec![
            common(
                ActionSpec::new(Verb::Sink)
                    .summary(
                        "replace this layer's mount, or add one; the rest of the manifest stays \
                         as it is. Needs urn:cap:layers:admin:collab:name:{collab}",
                    )
                    .input(content(
                        "one [[mount]] table as the Source answers it, as TOML or JSON",
                    )),
            ),
            common(
                ActionSpec::new(Verb::Delete)
                    .summary(
                        "remove this layer's mount; the rest of the manifest stays as it is. \
                         Needs urn:cap:layers:admin:collab:name:{collab}",
                    )
                    .input(
                        content(
                            "the revision, as urn:layers:revision answers it, in place of \
                             if= (so a read of the revision pipes into this); optional",
                        )
                        .optional(),
                    ),
            ),
        ],
    }
}

/// Serve one write.
pub(super) async fn invoke(
    host: &Arc<Host>,
    target: Target,
    inv: &Invocation<'_>,
) -> Result<Representation> {
    let binding = |name: &str| inv.bindings.get(name).unwrap_or_default().to_string();
    let collab = binding("collab");
    // The token first: a refusal names nothing the caller may not read.
    let cap = admin_collab_cap(&collab);
    if !inv.capability.allows(&cap) {
        return Err(Error::Denied(
            format!("writing collaboration `{collab}` needs {cap}").into(),
        ));
    }
    if !crate::name::is_short_name(&collab) {
        return Err(Error::InvalidArgument {
            name: "collab".into(),
            detail: format!("`{collab}` is not a collaboration name"),
        });
    }
    let face = face(inv, &[TEXT, JSON])?.to_string();
    let named = optional_str(inv, "if")?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // A Delete has no body, so its content may carry the revision, as the revision's text
    // face answers it (`revision <digest>`) or bare.
    let piped = match inv.request.verb {
        Verb::Delete if inv.request.args.contains_key("content") => {
            let text = inv.inline_str("content")?.trim();
            Some(text.strip_prefix("revision ").unwrap_or(text).trim()).filter(|s| !s.is_empty())
        }
        _ => None,
    };
    if let (Some(a), Some(b)) = (named, piped) {
        if a != b {
            return Err(Error::InvalidArgument {
                name: "if".into(),
                detail: format!("if={a} and the piped revision {b} differ: give one"),
            });
        }
    }
    let expected = named
        .or(piped)
        .ok_or_else(|| Error::InvalidArgument {
            name: "if".into(),
            detail: format!(
                "every configuration write names the revision it was prepared against: read \
                 {REVISION} and give it as if=<revision>"
            ),
        })?
        .to_string();
    let check = match optional_str(inv, "check")?.map(str::trim) {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => {
            return Err(Error::InvalidArgument {
                name: "check".into(),
                detail: format!("`{other}` is neither true nor false"),
            })
        }
    };
    let file = format!("collabs/{collab}.toml");
    let path = host.config_dir().join(&file);
    let current = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::NotFound(format!(
                "no collaboration `{collab}`: {file} does not exist. A collaboration is not \
                 created here: nobody can hold {cap} for one that does not exist yet, so the \
                 operator writes its manifest and names it under [admin] collab"
            )))
        }
        Err(e) => return Err(Error::Endpoint(format!("read {file}: {e}"))),
    };
    let (resource, text) = match (target, inv.request.verb) {
        (Target::Manifest, Verb::Sink) => (collab_resource(&collab), manifest_text(inv)?),
        (Target::Mount, Verb::Sink) => {
            let layer = binding("layer");
            let body = body_table(inv)?;
            (
                mount_resource(&collab, &layer),
                put_mount(&file, &current, &layer, body)?,
            )
        }
        (Target::Mount, Verb::Delete) => {
            let layer = binding("layer");
            (
                mount_resource(&collab, &layer),
                delete_mount(&collab, &file, &current, &layer)?,
            )
        }
        (_, verb) => {
            return Err(Error::Endpoint(format!(
                "this resource answers Source and Meta, and Sink (and Delete for a mount); \
                 {verb:?} is not one of them"
            )))
        }
    };
    let outcome = host
        .change(&expected, &[(file.as_str(), text.as_str())], check)
        .await
        .map_err(refusal)?;
    Ok(answer(&face, &resource, &outcome, check))
}

/// The host's sentence, as the kind of refusal it is.
fn refusal(e: crate::config::ConfigError) -> Error {
    let message = e.0;
    if message.contains("is stale")
        || message.contains("changed on disk")
        || message.contains("changed while staging")
        || message.contains("another program is writing")
    {
        Error::Conflict(message)
    } else {
        Error::InvalidArgument {
            name: "content".into(),
            detail: message,
        }
    }
}

fn bad_body(detail: impl Into<String>) -> Error {
    Error::InvalidArgument {
        name: "content".into(),
        detail: detail.into(),
    }
}

/// The body, bounded in size and nesting before any parser sees it.
fn body<'a>(inv: &'a Invocation<'_>) -> Result<&'a str> {
    if !inv.request.args.contains_key("content") {
        return Err(bad_body("the body is missing: give it as content="));
    }
    let bytes = inv.inline_arg("content")?;
    if bytes.len() > MAX_WRITE_BYTES {
        return Err(bad_body(format!(
            "the body is {} bytes, more than a configuration write takes \
             ({MAX_WRITE_BYTES} bytes, MAX_WRITE_BYTES): a manifest is a few kilobytes",
            bytes.len()
        )));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| bad_body("the body is not UTF-8"))?;
    if nesting(text) > MAX_WRITE_NESTING {
        return Err(bad_body(format!(
            "the body nests arrays and tables deeper than {MAX_WRITE_NESTING} \
             (MAX_WRITE_NESTING): a manifest nests two deep"
        )));
    }
    Ok(text)
}

/// How deep brackets and braces nest outside strings: the bound checked before parsing.
fn nesting(text: &str) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in text.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '"' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            ']' | '}' => depth = depth.saturating_sub(1),
            _ => (),
        }
    }
    deepest
}

/// The body as TOML: TOML itself, or JSON with the same keys.
fn body_table(inv: &Invocation<'_>) -> Result<toml::Table> {
    let text = body(inv)?;
    if text.trim_start().starts_with('{') {
        let json: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| bad_body(format!("the body is not JSON: {e}")))?;
        toml::Table::try_from(json).map_err(|e| bad_body(format!("the body has no TOML form: {e}")))
    } else {
        text.parse::<toml::Table>()
            .map_err(|e| bad_body(format!("the body is not TOML: {e}")))
    }
}

/// A whole manifest's new text: a TOML body unchanged, a JSON body as TOML.
fn manifest_text(inv: &Invocation<'_>) -> Result<String> {
    let text = body(inv)?;
    let table = body_table(inv)?;
    if text.trim_start().starts_with('{') {
        toml::to_string(&table).map_err(|e| bad_body(format!("the body has no TOML form: {e}")))
    } else {
        Ok(text.to_string())
    }
}

fn parse_document(file: &str, text: &str) -> Result<toml_edit::DocumentMut> {
    text.parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Endpoint(format!("{file} does not parse as TOML: {e}")))
}

fn mount_layer(table: &toml_edit::Table) -> Option<&str> {
    table.get("layer").and_then(toml_edit::Item::as_str)
}

/// `current` with `layer`'s mount replaced by `body`, or `body` added as the last mount.
fn put_mount(file: &str, current: &str, layer: &str, mut body: toml::Table) -> Result<String> {
    match body.remove("layer") {
        None => (),
        Some(toml::Value::String(named)) if named == layer => (),
        Some(other) => {
            return Err(bad_body(format!(
                "the body's layer is {other}, and this resource is layer `{layer}`'s mount: \
                 leave layer out, or name `{layer}`"
            )))
        }
    }
    // The mount as it is already: nothing to change, so the file stays as it is.
    let mut whole = body.clone();
    whole.insert("layer".into(), toml::Value::String(layer.into()));
    let same = current
        .parse::<toml::Table>()
        .ok()
        .and_then(|t| t.get("mount").and_then(toml::Value::as_array).cloned())
        .into_iter()
        .flatten()
        .any(|m| m.as_table() == Some(&whole));
    if same {
        return Ok(current.to_string());
    }
    // The mount's keys in the body's order, after its layer; a participant key is quoted
    // when it has to be.
    let mut text = format!("layer = {}\n", toml::Value::String(layer.into()));
    for (key, value) in &body {
        let mut one = toml::Table::new();
        one.insert(key.clone(), value.clone());
        text.push_str(
            &toml::to_string(&one)
                .map_err(|e| bad_body(format!("the body has no TOML form: {e}")))?,
        );
    }
    let parsed = parse_document(file, &text)?;
    let mut table = parsed.as_table().clone();
    table.set_implicit(false);
    let mut document = parse_document(file, current)?;
    let root = document.as_table_mut();
    // Where a new mount goes: after every table the file has now.
    let last = root
        .iter()
        .flat_map(|(_, item)| match item {
            toml_edit::Item::Table(t) => vec![t.position()],
            toml_edit::Item::ArrayOfTables(a) => a.iter().map(toml_edit::Table::position).collect(),
            _ => vec![],
        })
        .flatten()
        .max();
    let mounts = root
        .entry("mount")
        .or_insert_with(|| toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new()));
    let Some(mounts) = mounts.as_array_of_tables_mut() else {
        return Err(Error::Endpoint(format!(
            "{file}: `mount` is not an array of [[mount]] tables"
        )));
    };
    let index = mounts.iter().position(|t| mount_layer(t) == Some(layer));
    match index.and_then(|index| mounts.get_mut(index)) {
        Some(existing) => {
            // Keep the comments before its header, and its place in the file.
            *table.decor_mut() = existing.decor().clone();
            if let Some(position) = existing.position() {
                table.set_position(position);
            }
            *existing = table;
        }
        None => {
            table.set_position(last.map_or(0, |p| p + 1));
            if !current.is_empty() && !current.ends_with("\n\n") {
                table.decor_mut().set_prefix("\n");
            }
            mounts.push(table);
        }
    }
    Ok(document.to_string())
}

/// `current` without `layer`'s mount.
fn delete_mount(collab: &str, file: &str, current: &str, layer: &str) -> Result<String> {
    let mut document = parse_document(file, current)?;
    let absent = || {
        Error::NotFound(format!(
            "collaboration `{collab}` mounts no layer `{layer}`: {file} has no [[mount]] with \
             layer = \"{layer}\", so there is nothing to remove"
        ))
    };
    let mounts = document
        .get_mut("mount")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
        .ok_or_else(absent)?;
    let index = mounts
        .iter()
        .position(|t| mount_layer(t) == Some(layer))
        .ok_or_else(absent)?;
    mounts.remove(index);
    if mounts.is_empty() {
        document.remove("mount");
    }
    Ok(document.to_string())
}

/// What one grant gained and lost.
fn grant_changes(outcome: &Outcome) -> Vec<(String, Vec<String>, Vec<String>)> {
    let names: std::collections::BTreeSet<&String> = outcome
        .grants_before
        .keys()
        .chain(outcome.grants_after.keys())
        .collect();
    let empty = Vec::new();
    names
        .into_iter()
        .filter_map(|name| {
            let before = outcome.grants_before.get(name).unwrap_or(&empty);
            let after = outcome.grants_after.get(name).unwrap_or(&empty);
            let added: Vec<String> = after
                .iter()
                .filter(|s| !before.contains(s))
                .cloned()
                .collect();
            let removed: Vec<String> = before
                .iter()
                .filter(|s| !after.contains(s))
                .cloned()
                .collect();
            (!added.is_empty() || !removed.is_empty()).then(|| (name.clone(), added, removed))
        })
        .collect()
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        "none".into()
    } else {
        items.join(",")
    }
}

/// The write's answer: plain text first, one fact per line, or the same facts as JSON.
fn answer(face: &str, resource: &str, outcome: &Outcome, check: bool) -> Representation {
    let state = if outcome.changed.is_empty() {
        "unchanged"
    } else {
        "changed"
    };
    let grants = grant_changes(outcome);
    if face == JSON {
        return json_repr(serde_json::json!({
            "resources": [{ "resource": resource, "state": state }],
            "grants": grants.iter().map(|(grant, added, removed)| serde_json::json!({
                "grant": grant,
                "added": added,
                "removed": removed,
            })).collect::<Vec<_>>(),
            "revision": outcome.revision,
            "restart": outcome.restart_needed,
            "check": check,
            "written": outcome.written,
        }));
    }
    let mut text = format!("{state} {resource}\n");
    for (grant, added, removed) in &grants {
        text.push_str(&format!(
            "grant {grant} added={} removed={}\n",
            list(added),
            list(removed)
        ));
    }
    text.push_str(&format!("revision {}\n", outcome.revision));
    if outcome.restart_needed {
        text.push_str("restart the door to serve the changed layers\n");
    }
    if check {
        text.push_str("check passed; nothing written\n");
    }
    Representation::new(ReprType::new(TEXT), text.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::nesting;

    #[test]
    fn nesting_counts_brackets_outside_strings() {
        assert_eq!(nesting("a = [\"[[[\"]"), 1);
        assert_eq!(nesting("[[mount]]\nx = [1]"), 2);
        assert_eq!(nesting(&"[".repeat(100)), 100);
    }
}
