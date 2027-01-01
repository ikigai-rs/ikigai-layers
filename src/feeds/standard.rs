//! The `site.standard` faces of a feed layer (ledger #5047): a `site.standard.publication`
//! view of the feed, `urn:layer:{layer}:publication`, and a `site.standard.document` face of
//! each entry, the entry's own name with `:document` at the end. Faces to look at: nothing here
//! publishes, signs or reaches the network.
//!
//! The record shapes are the ones vendored, unchanged, under `lexicons/site.standard/` (MIT, see
//! its `SOURCE.md`). [`check_document`] and [`check_publication`] check OUR output against
//! those two shapes only (required fields, and both limits where the lexicon states two:
//! UTF-8 bytes and grapheme clusters); this is not a general lexicon engine.
//!
//! An answer is `{"value": <record>, "notes": [<sentence>, …]}`: `value` is the record, the
//! name `com.atproto.repo.getRecord` gives a record in its answer, and `notes` says what the
//! record itself has no field for (a title cut to the limit). No blank nodes: the faces are
//! JSON, not graphs.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation;

/// `$type` of a document record.
pub const DOCUMENT: &str = "site.standard.document";
/// `$type` of a publication record.
pub const PUBLICATION: &str = "site.standard.publication";

/// `title` of a document and `name` of a publication: at most 5000 bytes and 500 graphemes.
pub const TITLE_MAX_BYTES: usize = 5000;
/// See [`TITLE_MAX_BYTES`].
pub const TITLE_MAX_GRAPHEMES: usize = 500;
/// `description` of either record: at most 30000 bytes and 3000 graphemes.
pub const DESCRIPTION_MAX_BYTES: usize = 30000;
/// See [`DESCRIPTION_MAX_BYTES`].
pub const DESCRIPTION_MAX_GRAPHEMES: usize = 3000;
/// Each of a document's `tags`: at most 1280 bytes and 128 graphemes.
pub const TAG_MAX_BYTES: usize = 1280;
/// See [`TAG_MAX_BYTES`].
pub const TAG_MAX_GRAPHEMES: usize = 128;

/// The sortable base32 alphabet of an atproto TID.
const TID_ALPHABET: &[u8; 32] = b"234567abcdefghijklmnopqrstuvwxyz";

/// The record key of the document of entry `name`, issued at `issued` (an `xsd:dateTime`):
/// an atproto TID (13 characters) whose 53-bit timestamp is `issued` in microseconds since
/// the Unix epoch and whose 10-bit clock identifier is the top ten bits of the SHA-256 of
/// `name` (decision 4: derived TIDs). The same entry always has the same key.
///
/// The document record has no field for its own key (it lives in the record's `at://`
/// address), so the key is shown by this function, not on the face.
///
/// ```
/// use ikigai_layers::feeds::standard::tid;
/// let key = tid("2026-11-10T12:00:00Z", "urn:layer:news:entry:x").unwrap();
/// assert_eq!(key.len(), 13);
/// assert!(tid("not a time", "urn:layer:news:entry:x").is_err());
/// ```
pub fn tid(issued: &str, name: &str) -> Result<String, String> {
    let micros = micros_since_epoch(issued)?;
    if micros >= 1 << 53 {
        return Err(format!(
            "`{issued}` is past what a record key can hold (2255-06-05): give the entry a \
             dcterms:issued before then"
        ));
    }
    let digest = Sha256::digest(name.as_bytes());
    let clock = (u64::from(digest[0]) << 2) | (u64::from(digest[1]) >> 6);
    let value = (micros << 10) | clock;
    let mut key = String::with_capacity(13);
    for shift in (0..13).rev() {
        key.push(TID_ALPHABET[((value >> (shift * 5)) & 31) as usize] as char);
    }
    Ok(key)
}

fn micros_since_epoch(issued: &str) -> Result<u64, String> {
    use oxsdatatypes::DateTime;
    let refused = |why: &str| {
        format!("`{issued}` {why}: a record key needs dcterms:issued as an xsd:dateTime with a time zone, at or after 1970-01-01T00:00:00Z")
    };
    let at: DateTime = issued
        .parse()
        .map_err(|_| refused("is not an xsd:dateTime"))?;
    if at.timezone_offset().is_none() {
        return Err(refused("has no time zone"));
    }
    let epoch: DateTime = "1970-01-01T00:00:00Z".parse().expect("a constant dateTime");
    let seconds = at
        .checked_sub(epoch)
        .ok_or_else(|| refused("is out of range"))?
        .as_seconds()
        .to_string();
    if seconds.starts_with('-') {
        return Err(refused("is before the Unix epoch"));
    }
    let (whole, fraction) = seconds.split_once('.').unwrap_or((&seconds, ""));
    let whole: u64 = whole.parse().map_err(|_| refused("is out of range"))?;
    let mut digits: String = fraction.chars().take(6).collect();
    while digits.len() < 6 {
        digits.push('0');
    }
    let fraction: u64 = digits.parse().map_err(|_| refused("is out of range"))?;
    whole
        .checked_mul(1_000_000)
        .and_then(|m| m.checked_add(fraction))
        .ok_or_else(|| refused("is out of range"))
}

/// `text` cut to at most `max_graphemes` grapheme clusters and `max_bytes` UTF-8 bytes, never
/// inside a cluster, and whether it was cut.
///
/// ```
/// use ikigai_layers::feeds::standard::cut;
/// // "é" written as e + U+0301 is one grapheme of three bytes.
/// let (text, was_cut) = cut("ae\u{301}b", 2, 100);
/// assert_eq!((text.as_str(), was_cut), ("ae\u{301}", true));
/// let (text, was_cut) = cut("ae\u{301}b", 2, 2);
/// assert_eq!((text.as_str(), was_cut), ("a", true));
/// assert_eq!(cut("ab", 2, 2), ("ab".to_string(), false));
/// ```
pub fn cut(text: &str, max_graphemes: usize, max_bytes: usize) -> (String, bool) {
    let mut end = 0;
    for (count, (at, cluster)) in text.grapheme_indices(true).enumerate() {
        if count == max_graphemes || at + cluster.len() > max_bytes {
            return (text[..end].to_string(), true);
        }
        end = at + cluster.len();
    }
    (text.to_string(), false)
}

/// The number of grapheme clusters in `text`.
pub fn graphemes(text: &str) -> usize {
    text.graphemes(true).count()
}

/// What a document or publication face is built from: the feed's part of its graph.
#[derive(Clone, Debug, Default)]
pub struct FeedFacts {
    /// The feed's `url` (no trailing slash).
    pub url: String,
    /// Its label (`rdfs:label`).
    pub name: String,
    /// Its `dc:rights`, if stated.
    pub rights: Option<String>,
    /// Its `iana:license` IRI, if stated.
    pub license: Option<String>,
}

impl FeedFacts {
    /// The line a document's `textContent` ends with when the feed states rights or a license
    /// (the record has no field for either).
    pub fn license_line(&self) -> Option<String> {
        match (&self.rights, &self.license) {
            (None, None) => None,
            (Some(rights), None) => Some(rights.clone()),
            (None, Some(license)) => Some(format!("License: {license}")),
            (Some(rights), Some(license)) => Some(format!("{rights} License: {license}")),
        }
    }
}

/// One entry, as the feed's graph states it.
#[derive(Clone, Debug, Default)]
pub struct EntryFacts {
    /// Its name, `urn:layer:{layer}:entry:{id}`.
    pub name: String,
    /// `rss:title`.
    pub title: Option<String>,
    /// `dcterms:issued`, as written.
    pub issued: Option<String>,
    /// Its text (`content:encoded` in the graph, the entry's `ik:body`).
    pub text: Option<String>,
}

/// An answer: the record, and sentences about it that the record has no field for.
pub fn answer(record: Value, notes: Vec<String>) -> Value {
    json!({ "value": record, "notes": notes })
}

/// The publication view of a feed: `url`, `name` (cut like a title), and
/// `preferences.showInDiscover` true (decision 10).
pub fn publication(layer: &str, feed: &FeedFacts) -> Result<(Value, Vec<String>), String> {
    let mut notes = Vec::new();
    let (name, was_cut) = cut(&feed.name, TITLE_MAX_GRAPHEMES, TITLE_MAX_BYTES);
    if was_cut {
        notes.push(cut_note("name", &feed.name, &name));
    }
    let record = json!({
        "$type": PUBLICATION,
        "url": feed.url,
        "name": name,
        "preferences": { "showInDiscover": true },
    });
    check_publication(&record).map_err(|e| format!("feed `{layer}`: {e}"))?;
    Ok((record, notes))
}

/// The document face of `entry`: `site` (the feed's `url`), `title` (cut at a grapheme
/// boundary when over the limit, and said so in the notes), `publishedAt` and `textContent`
/// (the entry's text, then the feed's license line). No `path` (an entry has no page of its
/// own under `url`) and no `contributors` (they need a DID), so no author, and never a
/// principal, is in the record.
pub fn document(
    layer: &str,
    feed: &FeedFacts,
    entry: &EntryFacts,
) -> Result<(Value, Vec<String>), String> {
    let Some(full_title) = entry.title.as_deref().filter(|t| !t.trim().is_empty()) else {
        return Err(format!(
            "entry <{}> of feed `{layer}` has no title, and a site.standard.document requires \
             one (`title`), so this entry has no document: say a new entry with a dcterms:title \
             that ik:supersedes it",
            entry.name
        ));
    };
    let Some(issued) = entry.issued.as_deref() else {
        return Err(format!(
            "entry <{}> of feed `{layer}` has no dcterms:issued, which a \
             site.standard.document requires (`publishedAt`)",
            entry.name
        ));
    };
    let mut notes = Vec::new();
    let (title, was_cut) = cut(full_title, TITLE_MAX_GRAPHEMES, TITLE_MAX_BYTES);
    if was_cut {
        notes.push(cut_note("title", full_title, &title));
    }
    let mut record = Map::new();
    record.insert("$type".into(), json!(DOCUMENT));
    record.insert("site".into(), json!(feed.url));
    record.insert("title".into(), json!(title));
    record.insert("publishedAt".into(), json!(issued));
    let mut text = entry.text.clone().unwrap_or_default();
    if let Some(line) = feed.license_line() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&line);
    }
    if !text.is_empty() {
        record.insert("textContent".into(), json!(text));
    }
    let record = Value::Object(record);
    check_document(&record).map_err(|e| format!("entry <{}>: {e}", entry.name))?;
    Ok((record, notes))
}

fn cut_note(field: &str, full: &str, kept: &str) -> String {
    format!(
        "The {field} is {} graphemes ({} bytes), over the lexicon's limit of \
         {TITLE_MAX_GRAPHEMES} graphemes and {TITLE_MAX_BYTES} bytes: `{field}` holds its first \
         {} graphemes, cut at a grapheme boundary. The whole {field} is in the feed's graph.",
        graphemes(full),
        full.len(),
        graphemes(kept)
    )
}

/// The record keys of `entries` (name and `dcterms:issued`), refusing two entries with the
/// same key: the second would overwrite the first's record.
pub fn keys<'a>(
    layer: &str,
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<BTreeMap<String, String>, String> {
    let mut by_key: BTreeMap<String, &str> = BTreeMap::new();
    let mut keys = BTreeMap::new();
    for (name, issued) in entries {
        let key = tid(issued, name).map_err(|e| format!("entry <{name}>: {e}"))?;
        if let Some(other) = by_key.insert(key.clone(), name) {
            return Err(format!(
                "entries <{other}> and <{name}> of feed `{layer}` have the same record key \
                 `{key}` (the same dcterms:issued microsecond and clock identifier), so their \
                 documents would overwrite each other and neither has one. A feed keeps every \
                 entry, so say both again: each new entry gets a key of its own"
            ));
        }
        keys.insert(name.to_string(), key);
    }
    Ok(keys)
}

/// Check a `site.standard.document` record we built: `$type`, the required `site`, `title`
/// and `publishedAt`, string types, and the byte and grapheme limits of `title`,
/// `description` and each of `tags`.
pub fn check_document(record: &Value) -> Result<(), String> {
    let fields = object(record, DOCUMENT)?;
    for required in ["site", "title", "publishedAt"] {
        required_string(fields, DOCUMENT, required)?;
    }
    for name in ["path", "textContent", "updatedAt"] {
        optional_string(fields, DOCUMENT, name)?;
    }
    limit(
        fields,
        DOCUMENT,
        "title",
        TITLE_MAX_BYTES,
        TITLE_MAX_GRAPHEMES,
    )?;
    limit(
        fields,
        DOCUMENT,
        "description",
        DESCRIPTION_MAX_BYTES,
        DESCRIPTION_MAX_GRAPHEMES,
    )?;
    if let Some(tags) = fields.get("tags") {
        let tags = tags.as_array().ok_or_else(|| {
            format!("{DOCUMENT}: `tags` must be an array of strings; give an array or omit it")
        })?;
        for tag in tags {
            let tag = tag
                .as_str()
                .ok_or_else(|| format!("{DOCUMENT}: every one of `tags` must be a string"))?;
            within(DOCUMENT, "tags", tag, TAG_MAX_BYTES, TAG_MAX_GRAPHEMES)?;
        }
    }
    Ok(())
}

/// Check a `site.standard.publication` record we built: `$type`, the required `url` and
/// `name`, and the byte and grapheme limits of `name` and `description`.
pub fn check_publication(record: &Value) -> Result<(), String> {
    let fields = object(record, PUBLICATION)?;
    for required in ["url", "name"] {
        required_string(fields, PUBLICATION, required)?;
    }
    limit(
        fields,
        PUBLICATION,
        "name",
        TITLE_MAX_BYTES,
        TITLE_MAX_GRAPHEMES,
    )?;
    limit(
        fields,
        PUBLICATION,
        "description",
        DESCRIPTION_MAX_BYTES,
        DESCRIPTION_MAX_GRAPHEMES,
    )?;
    if let Some(preferences) = fields.get("preferences") {
        let show = preferences.get("showInDiscover");
        if !preferences.is_object() || show.is_some_and(|s| !s.is_boolean()) {
            return Err(format!(
                "{PUBLICATION}: `preferences` must be an object whose `showInDiscover` is a \
                 boolean"
            ));
        }
    }
    Ok(())
}

fn object<'a>(record: &'a Value, kind: &str) -> Result<&'a Map<String, Value>, String> {
    let fields = record
        .as_object()
        .ok_or_else(|| format!("{kind}: a record is a JSON object"))?;
    if fields.get("$type").and_then(Value::as_str) != Some(kind) {
        return Err(format!("{kind}: `$type` must be `{kind}`"));
    }
    Ok(fields)
}

fn required_string(fields: &Map<String, Value>, kind: &str, name: &str) -> Result<(), String> {
    match fields.get(name) {
        None => Err(format!(
            "{kind}: the required field `{name}` is missing; a record without it is refused"
        )),
        Some(Value::String(s)) if !s.is_empty() => Ok(()),
        Some(_) => Err(format!(
            "{kind}: the required field `{name}` must be a nonempty string"
        )),
    }
}

fn optional_string(fields: &Map<String, Value>, kind: &str, name: &str) -> Result<(), String> {
    match fields.get(name) {
        None | Some(Value::String(_)) => Ok(()),
        Some(_) => Err(format!(
            "{kind}: `{name}` must be a string; give a string or omit it"
        )),
    }
}

fn limit(
    fields: &Map<String, Value>,
    kind: &str,
    name: &str,
    max_bytes: usize,
    max_graphemes: usize,
) -> Result<(), String> {
    match fields.get(name) {
        Some(Value::String(s)) => within(kind, name, s, max_bytes, max_graphemes),
        Some(_) => Err(format!("{kind}: `{name}` must be a string")),
        None => Ok(()),
    }
}

fn within(
    kind: &str,
    name: &str,
    text: &str,
    max_bytes: usize,
    max_graphemes: usize,
) -> Result<(), String> {
    let count = graphemes(text);
    if text.len() > max_bytes || count > max_graphemes {
        return Err(format!(
            "{kind}: `{name}` is {} bytes and {count} graphemes, over the lexicon's limit of \
             {max_bytes} bytes and {max_graphemes} graphemes: cut it at a grapheme boundary \
             (feeds::standard::cut)",
            text.len()
        ));
    }
    Ok(())
}

/// The feed `layer_iri` and its entries as the feed's graph (`urn:layer:{layer}:graph`,
/// Turtle) states them, with the feed's configured `url`. A scheme's own label is not the
/// feed's: only the feed's subject names it.
pub fn facts_from_graph(
    graph: &str,
    layer_iri: &str,
    url: &str,
) -> Result<(FeedFacts, BTreeMap<String, EntryFacts>), String> {
    let triples = crate::rdf::parse_turtle(graph).map_err(|e| {
        format!("the feed graph does not parse: {e}. Check the layer's scheme and entries.")
    })?;
    let mut feed = FeedFacts {
        url: url.to_string(),
        ..FeedFacts::default()
    };
    let mut entries: BTreeMap<String, EntryFacts> = BTreeMap::new();
    let literal = |t: &oxrdf::Term| match t {
        oxrdf::Term::Literal(l) => Some(l.value().to_string()),
        _ => None,
    };
    for t in &triples {
        let Some(subject) = crate::rdf::subject_iri(&t.subject) else {
            continue;
        };
        let predicate = t.predicate.as_str();
        let is_type = |class: &str| {
            predicate == crate::rdf::RDF_TYPE && crate::rdf::object_iri(&t.object) == Some(class)
        };
        if is_type("http://purl.org/rss/1.0/item") {
            entries.entry(subject.to_string()).or_default().name = subject.to_string();
            continue;
        }
        let of_feed = subject == layer_iri;
        match predicate {
            "http://www.w3.org/2000/01/rdf-schema#label" if of_feed => {
                if let Some(label) = literal(&t.object) {
                    feed.name = label;
                }
            }
            "http://purl.org/dc/elements/1.1/rights" if of_feed => feed.rights = literal(&t.object),
            "http://www.iana.org/assignments/relation/license" if of_feed => {
                feed.license = crate::rdf::object_iri(&t.object).map(str::to_string);
            }
            "http://purl.org/rss/1.0/title" => {
                entries.entry(subject.to_string()).or_default().title = literal(&t.object);
            }
            "http://purl.org/dc/terms/issued" => {
                entries.entry(subject.to_string()).or_default().issued = literal(&t.object);
            }
            "http://purl.org/rss/1.0/modules/content/encoded" => {
                entries.entry(subject.to_string()).or_default().text = literal(&t.object);
            }
            _ => {}
        }
    }
    // Only subjects typed rss:item are entries; a concept's label is not one.
    entries.retain(|_, e| !e.name.is_empty());
    Ok((feed, entries))
}
