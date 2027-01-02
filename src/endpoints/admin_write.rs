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
//! writes nothing. A mount write edits the manifest with `toml_edit`, so comments, order,
//! line ends, a byte order mark and the other mounts stay byte for byte.
//!
//! A refusal's kind is where [`Host::change`] raised it ([`ChangeKind`]), never read from its
//! words: a stale revision is Conflict, another writer Unavailable, a body the check refuses
//! InvalidArgument on `content`, and a failure of the host itself Endpoint.

use super::*;

use crate::change::{ChangeError, ChangeKind, Outcome};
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
    // The token first: without it, a refusal names nothing but the capability it needs. A
    // holder's refusals can name layers, participants and the configuration directory's path.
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
                detail: said(&format!(
                    "if={a} and the piped revision {b} differ: give one"
                )),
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
                detail: said(&format!("`{other}` is neither true nor false")),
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

/// The host's sentence, as the kind of refusal it is, given where it was raised.
fn refusal(e: ChangeError) -> Error {
    let message = said(&e.message);
    match e.kind {
        ChangeKind::Stale => Error::Conflict(message),
        ChangeKind::Busy => Error::Unavailable(message),
        ChangeKind::Refused => bad_body(message),
        ChangeKind::Host => Error::Endpoint(message),
    }
}

fn bad_body(detail: impl AsRef<str>) -> Error {
    Error::InvalidArgument {
        name: "content".into(),
        detail: said(detail.as_ref()),
    }
}

/// The longest line a refusal repeats, as the shape refusals cut theirs.
const SAID_LINE: usize = 500;

/// The most lines a refusal shows: what the caller sent may be nothing but line ends.
const SAID_LINES: usize = 20;

/// A refusal as it may be shown: control characters and the invisible characters that
/// reorder or hide text written as `\u{…}`, each line cut at [`SAID_LINE`] characters and the
/// whole at [`SAID_LINES`] lines.
/// A refusal repeats what the caller sent, which may be any length and hold any character.
fn said(text: &str) -> String {
    let mut lines: Vec<String> = text
        .split('\n')
        .take(SAID_LINES)
        .map(|line| {
            let mut out = String::new();
            for (shown, c) in line.chars().enumerate() {
                if shown == SAID_LINE {
                    out.push('…');
                    break;
                }
                if (c.is_control() && c != '\t') || invisible(c) {
                    out.push_str(&format!("\\u{{{:x}}}", c as u32));
                } else {
                    out.push(c);
                }
            }
            out
        })
        .collect();
    if text.split('\n').nth(SAID_LINES).is_some() {
        lines.push("…".into());
    }
    lines.join("\n")
}

/// The format characters that change how the text around them reads without being seen:
/// bidirectional marks, embeddings, overrides and isolates, zero-width characters, the byte
/// order mark and the soft hyphen.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// Whether a body is JSON (an object) rather than TOML.
fn is_json(text: &str) -> bool {
    text.trim_start().starts_with('{')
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
    if nesting(text, !is_json(text)) > MAX_WRITE_NESTING {
        return Err(bad_body(format!(
            "the body nests arrays and tables deeper than {MAX_WRITE_NESTING} \
             (MAX_WRITE_NESTING): a manifest nests two deep"
        )));
    }
    Ok(text)
}

/// How deep brackets and braces nest outside strings and, for TOML, outside comments: the
/// bound checked before any parser runs. A TOML string is `"…"` or `'…'`, or either tripled
/// over several lines, and a comment runs from `#` to the end of its line; a JSON string is
/// `"…"` alone.
fn nesting(text: &str, toml: bool) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    // The open string's quote, and whether it is tripled.
    let mut quote: Option<(char, bool)> = None;
    let mut comment = false;
    let mut escaped = false;
    let chars: Vec<char> = text.chars().collect();
    let tripled =
        |i: usize, q: char| toml && chars.get(i + 1) == Some(&q) && chars.get(i + 2) == Some(&q);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if comment {
            comment = c != '\n';
        } else if let Some((q, triple)) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '"' {
                escaped = true;
            } else if c == q && (!triple || tripled(i, q)) {
                quote = None;
                if triple {
                    i += 2;
                    // TOML allows one or two more of the quote just inside the closing three.
                    for _ in 0..2 {
                        if chars.get(i + 1) == Some(&q) {
                            i += 1;
                        }
                    }
                }
            }
        } else {
            match c {
                '#' if toml => comment = true,
                '"' => quote = Some((c, false)),
                '\'' if toml => quote = Some((c, false)),
                '[' | '{' => {
                    depth += 1;
                    deepest = deepest.max(depth);
                }
                ']' | '}' => depth = depth.saturating_sub(1),
                _ => (),
            }
            if let Some((q, _)) = quote {
                if tripled(i, q) {
                    quote = Some((q, true));
                    i += 2;
                }
            }
        }
        i += 1;
    }
    deepest
}

/// A JSON value whose every object names each key once: JSON itself allows a repeated key
/// and keeps the last, where TOML refuses one.
struct Unique(serde_json::Value);

impl<'de> serde::Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(UniqueVisitor)
    }
}

struct UniqueVisitor;

impl<'de> serde::de::Visitor<'de> for UniqueVisitor {
    type Value = Unique;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E>(self, v: bool) -> std::result::Result<Unique, E> {
        Ok(Unique(v.into()))
    }
    fn visit_i64<E>(self, v: i64) -> std::result::Result<Unique, E> {
        Ok(Unique(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> std::result::Result<Unique, E> {
        Ok(Unique(v.into()))
    }
    fn visit_f64<E>(self, v: f64) -> std::result::Result<Unique, E> {
        Ok(Unique(v.into()))
    }
    fn visit_str<E>(self, v: &str) -> std::result::Result<Unique, E> {
        Ok(Unique(v.into()))
    }
    fn visit_unit<E>(self) -> std::result::Result<Unique, E> {
        Ok(Unique(serde_json::Value::Null))
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<Unique, A::Error> {
        let mut items = Vec::new();
        while let Some(Unique(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(Unique(items.into()))
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Unique, A::Error> {
        let mut object = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(serde::de::Error::custom(format!(
                    "an object names the key `{key}` twice; name each key once"
                )));
            }
            let Unique(value) = map.next_value()?;
            object.insert(key, value);
        }
        Ok(Unique(object.into()))
    }
}

/// The body as TOML: TOML itself, or JSON with the same keys, each named once.
fn body_table(inv: &Invocation<'_>) -> Result<toml::Table> {
    let text = body(inv)?;
    if is_json(text) {
        let Unique(json) = serde_json::from_str(text)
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
    if is_json(text) {
        toml::to_string(&table).map_err(|e| bad_body(format!("the body has no TOML form: {e}")))
    } else {
        Ok(text.to_string())
    }
}

/// How a manifest's text is written around its TOML: a byte order mark, and CRLF line ends
/// on every line. A mount write puts both back.
struct Form {
    bom: bool,
    crlf: bool,
}

impl Form {
    fn of(text: &str) -> (Self, String) {
        let bom = text.starts_with('\u{feff}');
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let lines = text.matches('\n').count();
        let crlf = lines > 0 && text.matches("\r\n").count() == lines;
        let text = if crlf {
            text.replace("\r\n", "\n")
        } else {
            text.to_string()
        };
        (Self { bom, crlf }, text)
    }

    fn put_back(&self, text: String) -> String {
        let text = if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text
        };
        if self.bom {
            format!("\u{feff}{text}")
        } else {
            text
        }
    }
}

/// Every table's position in the document, each of an array of tables' included.
fn positions(root: &toml_edit::Table) -> Vec<usize> {
    root.iter()
        .flat_map(|(_, item)| match item {
            toml_edit::Item::Table(t) => vec![t.position()],
            toml_edit::Item::ArrayOfTables(a) => a.iter().map(toml_edit::Table::position).collect(),
            _ => vec![],
        })
        .flatten()
        .collect()
}

fn prefix_of(decor: &toml_edit::Decor) -> String {
    decor
        .prefix()
        .and_then(toml_edit::RawString::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The text of `prefix` up to and including its last blank line: what heads the file, and not
/// the table under it. `None` when nothing is written there.
fn heading_of(prefix: &str) -> Option<String> {
    let mut end = 0;
    let mut at = 0;
    for line in prefix.split_inclusive('\n') {
        at += line.len();
        if line.ends_with('\n') && line.trim().is_empty() {
            end = at;
        }
    }
    Some(prefix[..end].to_string()).filter(|heading| !heading.trim().is_empty())
}

/// Put `heading` above the document's first table, or at its end when it has none.
fn head_tables(document: &mut toml_edit::DocumentMut, heading: &str) {
    let root = document.as_table_mut();
    let first = positions(root).into_iter().min();
    for (_, item) in root.iter_mut() {
        let tables: Vec<&mut toml_edit::Table> = match item {
            toml_edit::Item::Table(t) => vec![t],
            toml_edit::Item::ArrayOfTables(a) => a.iter_mut().collect(),
            _ => vec![],
        };
        for table in tables {
            if table.position().is_some() && table.position() == first {
                let own = prefix_of(table.decor());
                let own = own.trim_start_matches('\n');
                table.decor_mut().set_prefix(format!("{heading}{own}"));
                return;
            }
        }
    }
    let trailing = document.trailing().as_str().unwrap_or_default().to_string();
    document.set_trailing(format!("{heading}{trailing}"));
}

/// The manifest as a document to edit, its mounts as `[[mount]]` tables. The host also
/// accepts `mount = []`, which becomes no `mount` (the comment above it stays), and a list of
/// inline tables, which become `[[mount]]` tables after the file's other tables, the comment
/// above `mount` heading the first.
fn parse_document(file: &str, text: &str) -> Result<toml_edit::DocumentMut> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Endpoint(said(&format!("{file} does not parse as TOML: {e}"))))?;
    let root = document.as_table_mut();
    let Some((key, toml_edit::Item::Value(toml_edit::Value::Array(array)))) =
        root.get_key_value("mount")
    else {
        return Ok(document);
    };
    let mut tables = Vec::new();
    for value in array.iter() {
        let Some(inline) = value.as_inline_table() else {
            return Err(Error::Endpoint(format!(
                "{file}: `mount` is neither [[mount]] tables nor a list of inline tables"
            )));
        };
        tables.push(inline.clone().into_table());
    }
    let heading = prefix_of(key.leaf_decor());
    let after = positions(root).into_iter().max().map_or(0, |p| p + 1);
    let next = root
        .iter()
        .skip_while(|(key, _)| *key != "mount")
        .skip(1)
        .find(|(_, item)| item.is_value())
        .map(|(key, _)| key.to_string());
    root.remove("mount");
    if tables.is_empty() {
        if heading.trim().is_empty() {
            return Ok(document);
        }
        match next.and_then(|key| root.key_mut(&key)) {
            Some(mut key) => {
                let own = prefix_of(key.leaf_decor());
                key.leaf_decor_mut().set_prefix(format!("{heading}{own}"));
            }
            None => head_tables(&mut document, &heading),
        }
        return Ok(document);
    }
    let alone = root.is_empty();
    let mut mounts = toml_edit::ArrayOfTables::new();
    for (i, mut table) in tables.into_iter().enumerate() {
        table.set_implicit(false);
        table.set_position(after + i);
        let prefix = match i {
            0 if !heading.is_empty() => heading.clone(),
            0 if alone => String::new(),
            _ => "\n".into(),
        };
        table.decor_mut().set_prefix(prefix);
        mounts.push(table);
    }
    root.insert("mount", toml_edit::Item::ArrayOfTables(mounts));
    Ok(document)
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
    for (key, value) in &body {
        let verbs = value
            .as_array()
            .is_some_and(|list| list.iter().all(toml::Value::is_str));
        if !verbs {
            return Err(bad_body(format!(
                "`{key}` in the body is not a list of verbs: each key of a mount but `layer` \
                 names a participant and takes a list of verbs, such as {key} = [\"read\"]"
            )));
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
    let (form, current) = Form::of(current);
    // The mount's layer first, then its keys sorted by name, as the body's table holds them;
    // a participant key is quoted when it has to be.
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
    let mut document = parse_document(file, &current)?;
    // In a file that holds comments alone, a new mount goes under them.
    let root_empty = document.as_table().is_empty();
    if root_empty {
        let mut above = document.trailing().as_str().unwrap_or_default().to_string();
        if !above.trim().is_empty() && heading_of(&above).as_deref() != Some(above.as_str()) {
            above.push_str(if above.ends_with('\n') { "\n" } else { "\n\n" });
        }
        document.set_trailing("");
        table.decor_mut().set_prefix(above);
    }
    let root = document.as_table_mut();
    // Where a new mount goes: after every table the file has now.
    let last = positions(root).into_iter().max();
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
            if !root_empty && !current.ends_with("\n\n") {
                table.decor_mut().set_prefix("\n");
            }
            mounts.push(table);
        }
    }
    Ok(form.put_back(document.to_string()))
}

/// `current` without `layer`'s mount. When that mount is the first thing in the file, the
/// text above it up to its last blank line heads the whole file, and stays.
fn delete_mount(collab: &str, file: &str, current: &str, layer: &str) -> Result<String> {
    let (form, current) = Form::of(current);
    let mut document = parse_document(file, &current)?;
    let absent = || {
        Error::NotFound(format!(
            "collaboration `{collab}` mounts no layer `{layer}`: {file} has no [[mount]] with \
             layer = \"{layer}\", so there is nothing to remove"
        ))
    };
    let root = document.as_table_mut();
    let has_values = root.iter().any(|(_, item)| item.is_value());
    let first = positions(root).into_iter().min();
    let mounts = root
        .get_mut("mount")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
        .ok_or_else(absent)?;
    let index = mounts
        .iter()
        .position(|t| mount_layer(t) == Some(layer))
        .ok_or_else(absent)?;
    let removed = mounts.get(index).expect("the mount found");
    let heading = if !has_values && removed.position().is_some() && removed.position() == first {
        heading_of(&prefix_of(removed.decor()))
    } else {
        None
    };
    mounts.remove(index);
    if mounts.is_empty() {
        document.remove("mount");
    }
    if let Some(heading) = heading {
        head_tables(&mut document, &heading);
    }
    Ok(form.put_back(document.to_string()))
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
    use super::{nesting, said};

    #[test]
    fn nesting_counts_brackets_outside_strings_and_comments() {
        assert_eq!(nesting("a = [\"[[[\"]", true), 1);
        assert_eq!(nesting("[[mount]]\nx = [1]", true), 2);
        assert_eq!(nesting(&"[".repeat(100), true), 100);
        // A TOML comment hides no bracket after its line, whatever quote it holds.
        let deep = format!("# it's\nx = {}{}", "[".repeat(20), "]".repeat(20));
        assert_eq!(nesting(&deep, true), 20);
        assert_eq!(nesting("x = ['[[']  # [[[\ny = [1]", true), 1);
        // A tripled string ends at its tripled quote, not at a lone one inside.
        assert_eq!(nesting("x = \"\"\"a\"[[\"\"\"\ny = [[1]]", true), 2);
        assert_eq!(nesting("x = '''it's [[ '''\ny = [[1]]", true), 2);
        // One or two more quotes just inside the closing three belong to the string.
        for q in ["\"", "'"] {
            for more in 0..3 {
                let end = q.repeat(3 + more);
                let text = format!("x = {0}a{end}\ny = [[1]]", q.repeat(3));
                assert_eq!(nesting(&text, true), 2, "{text}");
                let text = format!("x = {0}a{end} # \"[[[[", q.repeat(3));
                assert_eq!(nesting(&text, true), 0, "{text}");
            }
        }
        assert_eq!(nesting("x = \"\"\"\"\"\"\ny = [[1]]", true), 2);
        // In JSON, `#` and `'` are no syntax.
        assert_eq!(nesting("{\"#\": [[1]], \"'\": [2]}", false), 3);
        assert_eq!(nesting("{\"a\": [[1]]} # '", false), 3);
    }

    #[test]
    fn said_escapes_and_cuts() {
        assert_eq!(said("a\u{202e}b\u{7}c\td"), "a\\u{202e}b\\u{7}c\td");
        assert_eq!(said("x\ny"), "x\ny");
        let long = said(&"x".repeat(1000));
        assert_eq!(long.chars().count(), 501);
        assert!(long.ends_with('…'));
        let tall = said(&"\n".repeat(60_000));
        assert_eq!(tall.lines().count(), 21);
        assert!(tall.ends_with('…'));
        assert_eq!(said(&"a\n".repeat(19)).lines().count(), 19);
    }
}
