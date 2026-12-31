//! The `channel` model: append-only entries, one graph per author.
//!
//! An entry is ONE subject, written by `say` and never changed again:
//!
//! - the author sends a graph about `<urn:layer:new>` (or one blank node) and nothing else;
//! - the host names it `urn:layer:{layer}:entry:{id}` and stamps who said it
//!   (`prov:wasAttributedTo`, the principal its door minted), when (`dcterms:created`, the
//!   kernel clock) and its place in the feed (`ik:seq`), refusing any of the three if sent;
//! - the stamped graph must conform to the layer's closed shapes;
//! - it is written once to `<state>/{layer}/graphs/{author slug}/{id}.ttl`, sealed at rest
//!   ([`crate::at_rest`]: the file is age ciphertext of the Turtle), and never rewritten
//!   (but for [`crate::Migration::Reseal`], which seals it again with the same Turtle): there is no edit and no delete, and a correction is a new entry that
//!   `ik:supersedes` the old one (the same author's, in the same layer).
//!
//! An entry said under `idempotency-key=` (ledger #4060) carries its replay record IN THE SAME
//! FILE, so the record and the entry are one store update: the file is renamed into place
//! whole or not at all, and there is never an entry without its record or a record without
//! its entry. The record is one Turtle comment line before the entry's Turtle,
//! `#ik:replay <base64 of ikigai-core's Replay encoding>`, which no reader is answered:
//! [`Channel::turtle`] answers the entry without it.
//!
//! This module holds the entries and their index; the endpoints in [`crate::endpoints`]
//! compose admission (the host's own call to ikigai-shacl's validator) around it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use ikigai_core::idempotency::{IdempotencyKey, Replay};
use ikigai_core::Error;
use ikigai_rdf::ParsedBytes;
use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use oxrdfio::{RdfFormat, RdfParser};

use crate::at_rest::{self, Sealer};
use crate::config::LayerDef;
use crate::id;
use crate::name::Participant;
use crate::rdf::{self, node, object_iri, subject_iri};

/// The subject an author writes for the entry the host is about to name (defined in
/// [`crate::name`], where a participant built without the host links it too).
pub use crate::name::NEW_SUBJECT;

/// The suffix of an entry file still being written (`.{id}.ttl.partial`, beside where it
/// will be stored): never read as an entry, and cleared on open.
pub const PARTIAL: &str = ".partial";

/// The line an entry file's replay record is written on, before the entry's Turtle: a Turtle
/// comment, so the file is still Turtle.
const REPLAY_LINE: &str = "#ik:replay ";

/// Split an entry file's text into its replay record's line (if any) and the entry's Turtle.
fn split_replay(text: &str) -> (Option<&str>, &str) {
    match text.strip_prefix(REPLAY_LINE) {
        Some(rest) => match rest.split_once('\n') {
            Some((record, turtle)) => (Some(record), turtle),
            None => (Some(rest), ""),
        },
        None => (None, text),
    }
}

fn decode_replay(line: &str) -> Result<Replay, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(line.trim_end())
        .map_err(|e| format!("a replay record that is not base64: {e}"))?;
    Replay::from_bytes(&bytes).map_err(|e| e.to_string())
}

/// What the index knows about one entry.
#[derive(Clone, Debug)]
pub struct EntryMeta {
    /// Its feed sequence number.
    pub seq: u64,
    /// Its id (the last segment of its IRI).
    pub id: String,
    /// `urn:layer:{layer}:entry:{id}`.
    pub iri: String,
    /// Who said it (the principal).
    pub author: String,
    /// The author's graph name.
    pub slug: String,
    /// When, as `xsd:dateTime`.
    pub created: String,
    /// The entry IRIs it replies to.
    pub in_reply_to: BTreeSet<String>,
    /// Its `rdf:type`s.
    pub types: BTreeSet<String>,
    /// The objects of the layer's `about` predicate.
    pub about: BTreeSet<String>,
    /// The entries it supersedes.
    pub supersedes: BTreeSet<String>,
}

/// A channel layer's entries.
pub struct Channel {
    sealer: Sealer,
    layer: String,
    about: String,
    graphs: PathBuf,
    entries: Vec<EntryMeta>,
    by_id: HashMap<String, usize>,
    superseded: HashSet<String>,
    /// Each entry said under a token, by (author, token): its replay record. A later entry
    /// under the same token (said after the first's window) replaces it.
    replays: HashMap<(String, IdempotencyKey), Replay>,
}

/// The IRI of `layer`'s `say`: the endpoint resource a replay record is scoped to.
pub fn say_iri(layer: &str) -> String {
    format!("urn:layer:{layer}:say")
}

/// The prefix of every entry IRI in `layer`.
pub fn entry_prefix(layer: &str) -> String {
    format!("urn:layer:{layer}:entry:")
}

pub(crate) fn invalid(detail: impl Into<String>) -> Error {
    Error::InvalidArgument {
        name: "content".into(),
        detail: detail.into(),
    }
}

impl Channel {
    /// Open the entries under `dir` (`<state>/{layer}`), each opened with `sealer`,
    /// rebuilding the index from the files themselves: they are the record, and the index is
    /// only ever derived.
    pub fn open(def: &LayerDef, dir: &Path, sealer: &Sealer) -> Result<Channel, String> {
        let graphs = dir.join("graphs");
        at_rest::private_dir(&graphs)?;
        let mut channel = Channel {
            sealer: sealer.clone(),
            layer: def.name.clone(),
            about: def.about.clone(),
            graphs: graphs.clone(),
            entries: Vec::new(),
            by_id: HashMap::new(),
            superseded: HashSet::new(),
            replays: HashMap::new(),
        };
        let mut found = Vec::new();
        for slug_dir in read_dir(&graphs)? {
            if !slug_dir.is_dir() {
                continue;
            }
            for file in read_dir(&slug_dir)? {
                if file.extension().is_none_or(|x| x != "ttl") {
                    // An entry write that never completed (see `append`): never a record.
                    let partial = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with('.') && n.ends_with(PARTIAL));
                    if partial {
                        let _ = std::fs::remove_file(&file);
                    }
                    continue;
                }
                let text = channel.sealer.read_text(&file)?;
                let (record, turtle) = split_replay(&text);
                let triples =
                    rdf::parse_turtle(turtle).map_err(|e| format!("{}: {e}", file.display()))?;
                let meta = channel
                    .meta(&triples)
                    .map_err(|e| format!("{}: {e}", file.display()))?;
                let replay = record
                    .map(|line| {
                        decode_replay(line)
                            .and_then(|r| channel.check_replay(&r, &meta).map(|()| r))
                            .map_err(|e| format!("{}: {e}", file.display()))
                    })
                    .transpose()?;
                let expected = slug_dir.join(format!("{}.ttl", meta.id));
                if expected != file {
                    return Err(format!(
                        "{}: holds {} by {}, which belongs at {}",
                        file.display(),
                        meta.iri,
                        meta.author,
                        expected.display()
                    ));
                }
                found.push((meta, replay));
            }
        }
        found.sort_by_key(|(m, _)| m.seq);
        for (meta, replay) in found {
            channel.index(meta, replay)?;
        }
        Ok(channel)
    }

    fn index(&mut self, meta: EntryMeta, replay: Option<Replay>) -> Result<(), String> {
        if self.by_id.contains_key(&meta.id) {
            return Err(format!("{} is stored twice", meta.iri));
        }
        if let Some(replay) = replay {
            self.replays
                .insert((meta.author.clone(), replay.scope.key.clone()), replay);
        }
        self.superseded.extend(meta.supersedes.iter().cloned());
        self.by_id.insert(meta.id.clone(), self.entries.len());
        self.entries.push(meta);
        Ok(())
    }

    /// Read an entry's facts from its stored (stamped) graph.
    fn meta(&self, triples: &[Triple]) -> Result<EntryMeta, String> {
        let prefix = entry_prefix(&self.layer);
        let mut subject = None;
        for t in triples {
            let s = subject_iri(&t.subject).ok_or("a blank-node subject")?;
            match subject {
                None => subject = Some(s.to_string()),
                Some(ref one) if one != s => return Err("more than one subject".into()),
                _ => {}
            }
        }
        let iri = subject.ok_or("no entry")?;
        let id = iri
            .strip_prefix(&prefix)
            .filter(|id| id::is_id(id))
            .ok_or_else(|| format!("{iri} is not an entry of layer `{}`", self.layer))?
            .to_string();
        let (mut author, mut created, mut seq) = (None, None, None);
        let (mut types, mut about, mut supersedes) =
            (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let mut in_reply_to = BTreeSet::new();
        let seq_p = rdf::ik_seq();
        let supersedes_p = rdf::ik_supersedes();
        let in_reply_to_p = rdf::ik_in_reply_to();
        for t in triples {
            let p = t.predicate.as_str();
            if p == rdf::PROV_ATTRIBUTED {
                author = object_iri(&t.object).map(str::to_string);
            } else if p == rdf::DCT_CREATED {
                if let Term::Literal(l) = &t.object {
                    created = Some(l.value().to_string());
                }
            } else if p == seq_p {
                if let Term::Literal(l) = &t.object {
                    seq = l.value().parse::<u64>().ok();
                }
            } else if p == rdf::RDF_TYPE {
                types.extend(object_iri(&t.object).map(str::to_string));
            } else if p == supersedes_p {
                supersedes.extend(object_iri(&t.object).map(str::to_string));
            } else if p == in_reply_to_p {
                in_reply_to.extend(object_iri(&t.object).map(str::to_string));
            }
            if p == self.about {
                about.extend(object_iri(&t.object).map(str::to_string));
            }
        }
        let author = author.ok_or("no prov:wasAttributedTo")?;
        let slug = Participant::parse(&author)?.slug().to_string();
        let seq = seq.ok_or("no ik:seq")?;
        if id::seq_of(&id) != Some(seq) {
            return Err(format!("{iri} carries ik:seq {seq}, which its id does not"));
        }
        Ok(EntryMeta {
            seq,
            id,
            iri,
            author,
            slug,
            created: created.ok_or("no dcterms:created")?,
            in_reply_to,
            types,
            about,
            supersedes,
        })
    }

    /// A replay record belongs to the entry it is stored with: its scope is this layer's
    /// `say` and the entry's author, and its answer names the entry.
    fn check_replay(&self, replay: &Replay, meta: &EntryMeta) -> Result<(), String> {
        let endpoint = say_iri(&self.layer);
        if replay.scope.endpoint != endpoint
            || replay.scope.principal.as_deref() != Some(meta.author.as_str())
        {
            return Err(format!(
                "the replay record of {} is scoped to {} by {}, not to {endpoint} by {}",
                meta.iri,
                replay.scope.endpoint,
                replay.scope.principal.as_deref().unwrap_or("nobody"),
                meta.author
            ));
        }
        if !String::from_utf8_lossy(&replay.bytes).contains(&meta.iri) {
            return Err(format!(
                "the replay record of {} answers another entry",
                meta.iri
            ));
        }
        Ok(())
    }

    /// The replay record of the entry `author` said under `key`, if any (live or not: the
    /// caller asks [`Replay::is_live`] with the layer's window).
    pub fn replay(&self, author: &str, key: &IdempotencyKey) -> Option<&Replay> {
        self.replays.get(&(author.to_string(), key.clone()))
    }

    /// The highest sequence number among the stored entries (0 for none).
    pub fn last_seq(&self) -> u64 {
        self.entries.last().map_or(0, |m| m.seq)
    }

    /// Every entry, in sequence order.
    pub fn entries(&self) -> &[EntryMeta] {
        &self.entries
    }

    /// One entry, by id.
    pub fn get(&self, id: &str) -> Option<&EntryMeta> {
        self.by_id.get(id).map(|i| &self.entries[*i])
    }

    /// The newest entry whose `about` names `iri` and that no entry supersedes.
    pub fn latest(&self, iri: &str) -> Option<&EntryMeta> {
        self.entries
            .iter()
            .rev()
            .find(|m| m.about.contains(iri) && !self.superseded.contains(&m.iri))
    }

    /// The stored Turtle of one entry, without its replay record.
    pub fn turtle(&self, meta: &EntryMeta) -> Result<String, String> {
        let text = self.sealer.read_text(&self.path_of(meta))?;
        Ok(match split_replay(&text) {
            (None, _) => text,
            (Some(_), turtle) => turtle.to_string(),
        })
    }

    /// Seal again, to the current identity, every entry that is plaintext or sealed only to
    /// an older identity ([`crate::Migration::Reseal`]), each replaced whole. Answers how many.
    pub(crate) fn reseal(&self) -> Result<usize, String> {
        let mut resealed = 0;
        for meta in &self.entries {
            let path = self.path_of(meta);
            let bytes =
                std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            if self.sealer.is_current(&bytes) {
                continue;
            }
            let opened = self.sealer.open(&bytes).map_err(|why| why.about(&path))?;
            at_rest::replace(&path, &self.sealer.seal(&opened)?)?;
            resealed += 1;
        }
        Ok(resealed)
    }

    fn path_of(&self, meta: &EntryMeta) -> PathBuf {
        self.graphs
            .join(&meta.slug)
            .join(format!("{}.ttl", meta.id))
    }

    /// Store a stamped, admitted entry: written whole and synced under a name the index never
    /// reads ([`PARTIAL`]), then renamed into place, never over an existing entry; then
    /// indexed.
    ///
    /// So an entry file is whole or absent (ledger #1221). A write that fails part-way
    /// removes what it began, and if that removal fails too, or the host stops mid-write,
    /// what is left is a `.partial` file that the next open ignores and clears, never a
    /// torn entry it would refuse the layer over. Nothing carrying the entry's number was
    /// stored, so the next write takes that number.
    pub fn append(&mut self, triples: &[Triple]) -> Result<EntryMeta, String> {
        self.append_with(triples, None)
    }

    /// [`append`](Self::append) an entry said under an idempotency key, with its replay
    /// record in the same file: one rename stores both, or neither.
    pub fn append_with(
        &mut self,
        triples: &[Triple],
        replay: Option<Replay>,
    ) -> Result<EntryMeta, String> {
        let meta = self.meta(triples)?;
        if let Some(r) = &replay {
            self.check_replay(r, &meta)?;
        }
        let path = self.path_of(&meta);
        let dir = path.parent().expect("a graph directory");
        at_rest::private_dir(dir)
            .map_err(|e| format!("create the graph of {}: {e}", meta.author))?;
        let mut text = String::new();
        if let Some(r) = &replay {
            text.push_str(REPLAY_LINE);
            text.push_str(&base64::engine::general_purpose::STANDARD.encode(r.to_bytes()));
            text.push('\n');
        }
        text.push_str(&rdf::to_turtle(triples));
        let sealed = self.sealer.seal(text.as_bytes())?;
        let partial = dir.join(format!(".{}.ttl{PARTIAL}", meta.id));
        let written = at_rest::private_file()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&partial)
            .and_then(|mut file| {
                file.write_all(&sealed)?;
                file.sync_all()
            })
            .map_err(|e| format!("write {}: {e}", partial.display()))
            .and_then(|()| {
                // The rename replaces silently, so the check is what keeps an entry from
                // ever being overwritten: one host per state directory, and this runs under
                // the layer's write lock, so nothing can appear between the two.
                if path.exists() {
                    return Err(format!(
                        "{} exists: an entry is never overwritten",
                        path.display()
                    ));
                }
                std::fs::rename(&partial, &path)
                    .map_err(|e| format!("store {}: {e}", path.display()))
            });
        if let Err(e) = written {
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
        self.index(meta.clone(), replay)?;
        Ok(meta)
    }

    /// Check what an entry may supersede: only an existing entry of THIS layer by the SAME
    /// author. `latest` answers "the newest entry about X that nothing supersedes", so a
    /// supersedes pointing at someone else's entry would let any writer retire it.
    pub fn check_supersedes(&self, draft: &Draft, author: &str) -> Result<(), Error> {
        for target in &draft.supersedes {
            let mine = target
                .strip_prefix(&entry_prefix(&self.layer))
                .and_then(|id| self.get(id))
                .map(|m| m.author == author);
            match mine {
                Some(true) => {}
                Some(false) => {
                    return Err(Error::Denied(
                        format!(
                            "{target} is another participant's entry: an entry supersedes only \
                         its own author's"
                        )
                        .into(),
                    ))
                }
                None => {
                    return Err(invalid(format!(
                        "ik:supersedes {target}, which is no entry of layer `{}`",
                        self.layer
                    )))
                }
            }
        }
        Ok(())
    }
}

fn read_dir(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))? {
        paths.push(
            entry
                .map_err(|e| format!("read {}: {e}", dir.display()))?
                .path(),
        );
    }
    paths.sort();
    Ok(paths)
}

/// An entry as its author sent it, checked for shape but not yet named or stamped.
#[derive(Debug)]
pub struct Draft {
    /// Its triples, every one about [`NEW_SUBJECT`].
    triples: Vec<Triple>,
    /// The entries it says it supersedes.
    pub supersedes: BTreeSet<String>,
    /// The subject its author wrote, when it was not `<urn:layer:new>` or a blank node (a
    /// lobby's `urn:iki:onboard:request:{fingerprint}`).
    pub(crate) posted: Option<String>,
}

/// Parse and check what an author sent to `say`: Turtle, or JSON-LD when it starts with
/// `{` or `[`.
///
/// Refused (as a bad `content`): more than the layer's `entry_max` bytes; JSON-LD nested
/// deeper than [`MAX_JSON_DEPTH`], a JSON-LD context whose terms lead to one another more than
/// [`ikigai_rdf::MAX_JSON_LD_CONTEXT_DEPTH`] deep, or Turtle triple terms deeper than [`ikigai_rdf::MAX_TURTLE_NESTING`]; more than
/// [`parsed_max`] bytes once parsed; a parse error;
/// a named graph; anything but exactly one
/// subject, `<urn:layer:new>` or one blank node; a
/// blank node or a quoted triple anywhere else; any of the three stamps
/// (`prov:wasAttributedTo`, `dcterms:created`, `ik:seq`); no `rdf:type`, or a type no shape
/// of the layer targets (SHACL conforms vacuously for what nothing targets).
pub fn draft(def: &LayerDef, content: &[u8]) -> Result<Draft, Error> {
    let triples = parse_content(def, content)?;
    let new = node(NEW_SUBJECT);
    let mut blank = None;
    let mut placeholder = false;
    // A lobby also takes the subject the onboarding contract names a request by,
    // `urn:iki:onboard:request:{fingerprint}`, as the placeholder: the host still names the
    // entry, and the fingerprint in the name is checked against the entry's own
    // (`onboard::check_request`).
    let mut posted: Option<oxrdf::NamedNode> = None;
    for t in &triples {
        match &t.subject {
            NamedOrBlankNode::NamedNode(n) if n.as_str() == NEW_SUBJECT => placeholder = true,
            NamedOrBlankNode::NamedNode(n)
                if def.lobby
                    && (crate::onboard::request_subject_fingerprint(n.as_str()).is_some()
                        || (def.join
                            && crate::onboard::join_subject_fingerprint(n.as_str()).is_some())) =>
            {
                match &posted {
                    None => posted = Some(n.clone()),
                    Some(one) if one == n => {}
                    Some(_) => {
                        return Err(invalid("more than one subject: an entry is one subject"))
                    }
                }
            }
            NamedOrBlankNode::BlankNode(b) => match &blank {
                None => blank = Some(b.clone()),
                Some(one) if one == b => {}
                Some(_) => return Err(invalid("more than one subject: an entry is one subject")),
            },
            other => {
                return Err(invalid(format!(
                    "subject {other}: write about <{NEW_SUBJECT}> (or one blank node), and the \
                     host names the entry"
                )))
            }
        }
    }
    if [placeholder, blank.is_some(), posted.is_some()]
        .iter()
        .filter(|b| **b)
        .count()
        > 1
    {
        return Err(invalid("more than one subject: an entry is one subject"));
    }
    let supersedes_p = rdf::ik_supersedes();
    let mut checked = Vec::with_capacity(triples.len());
    let mut types = BTreeSet::new();
    let mut supersedes = BTreeSet::new();
    for t in triples {
        let p = t.predicate.as_str();
        refuse_stamp(p)?;
        let object = match t.object {
            Term::BlankNode(ref b) if Some(b) == blank.as_ref() => Term::NamedNode(new.clone()),
            Term::NamedNode(ref n) if Some(n) == posted.as_ref() => Term::NamedNode(new.clone()),
            Term::NamedNode(_) | Term::Literal(_) => t.object.clone(),
            _ => {
                return Err(invalid(
                    "a blank node or a quoted triple as an object: an entry is one subject, \
                     and every other node is named by an IRI",
                ))
            }
        };
        if p == rdf::RDF_TYPE {
            types.insert(admitted_type(def, &object)?);
        }
        if p == supersedes_p {
            match object_iri(&object) {
                Some(target) => {
                    supersedes.insert(target.to_string());
                }
                None => return Err(invalid("ik:supersedes names an entry by its IRI")),
            }
        }
        checked.push(Triple::new(new.clone(), t.predicate, object));
    }
    require_type(def, &types)?;
    Ok(Draft {
        triples: checked,
        supersedes,
        posted: posted.map(|n| n.into_string()),
    })
}

/// Parse what a writer sent: Turtle, or JSON-LD when it starts with `{` or `[`, at most the
/// layer's `entry_max` bytes (and at most [`MAX_JSON_DEPTH`] or [`ikigai_rdf::MAX_TURTLE_NESTING`] triple-term levels
/// deep, with JSON-LD context terms leading to one another at most
/// [`ikigai_rdf::MAX_JSON_LD_CONTEXT_DEPTH`] deep, before anything is parsed; and at most
/// [`parsed_max`] bytes once parsed), in the default graph only. What the triples may say is the
/// caller's (each model's) to check.
pub(crate) fn parse_content(def: &LayerDef, content: &[u8]) -> Result<Vec<Triple>, Error> {
    if content.len() > def.entry_max {
        return Err(invalid(format!(
            "{} bytes, over layer `{}`'s bound of {}",
            content.len(),
            def.name,
            def.entry_max
        )));
    }
    let first = content.iter().find(|b| !b.is_ascii_whitespace());
    let json = matches!(first, Some(b'{') | Some(b'['));
    let max = parsed_max(def.entry_max);
    let mut held = if json {
        // One pass with no recursion, before anything is parsed: objects and arrays at most
        // MAX_JSON_DEPTH deep, a context whose terms lead to one another at most
        // ikigai_rdf::MAX_JSON_LD_CONTEXT_DEPTH deep, and nothing but well-formed JSON (one
        // document, nothing after it).
        ikigai_rdf::check_json_nesting(content, "content").map_err(|e| match e {
            Error::InvalidArgument { detail, .. } => invalid(detail),
            other => invalid(other.to_string()),
        })?;
        // What JSON-LD holds is bounded from its text; Turtle's triples are counted below.
        ikigai_rdf::check_json_ld_expansion(content, None, max, "content").map_err(too_much)?;
        ParsedBytes::new(max)
    } else {
        let text = std::str::from_utf8(content).map_err(|e| invalid(format!("not Turtle: {e}")))?;
        rdf::check_turtle_nesting(text, "content").map_err(|message| {
            invalid(format!(
                "{message}: an entry is one subject, and no entry needs more"
            ))
        })?;
        ParsedBytes::for_turtle(text, None, max, "content").map_err(too_much)?
    };
    let format = if json {
        RdfFormat::from_media_type("application/ld+json").expect("a known format")
    } else {
        RdfFormat::Turtle
    };
    let mut triples = Vec::new();
    for quad in RdfParser::from_format(format).for_slice(content) {
        let quad = quad.map_err(|e| invalid(format!("not {}: {e}", format.name())))?;
        if !quad.graph_name.is_default_graph() {
            return Err(invalid("a named graph: an entry is one graph"));
        }
        held.add_quad(&quad).map_err(too_much)?;
        triples.push(Triple::new(quad.subject, quad.predicate, quad.object));
    }
    if triples.is_empty() {
        return Err(invalid("an empty graph"));
    }
    Ok(triples)
}

/// The most bytes a write may come to once parsed, on a layer whose `entry_max` is this: 512
/// times it, at least 8 MiB and at most 32 MiB.
///
/// Every name counts in full wherever a prefix or a term wrote it short, as
/// [`ikigai_rdf::ParsedBytes`] and [`ikigai_rdf::check_json_ld_expansion`] count. Ordinary
/// entries at `entry_max` come to less (`tests/parsed_max.rs`). JSON-LD is counted high, so a
/// large entry of very many short values that is refused in JSON-LD may be written in Turtle.
///
/// ```
/// use ikigai_layers::channel::parsed_max;
///
/// assert_eq!(parsed_max(16 << 10), 8 << 20);
/// assert_eq!(parsed_max(32 << 10), 16 << 20);
/// assert_eq!(parsed_max(1 << 20), 32 << 20);
/// ```
pub fn parsed_max(entry_max: usize) -> usize {
    entry_max.saturating_mul(512).clamp(8 << 20, 32 << 20)
}

/// The most bytes an entry or a tuple may come to stored, on a layer whose `entry_max` is this:
/// 8 times it, and never less than 64 KiB.
///
/// `entry_max` counts what a writer sends. The host stores it stamped, with literals escaped (a
/// body of control characters grows about 6 times) and names it has no prefix for written in
/// full, and every answer that holds the entry holds that. Only a write is held to this: what a
/// layer already stores is read whatever its size.
///
/// ```
/// use ikigai_layers::channel::stored_max;
///
/// assert_eq!(stored_max(512), 64 << 10);
/// assert_eq!(stored_max(16 << 10), 128 << 10);
/// assert_eq!(stored_max(1 << 20), 8 << 20);
/// ```
pub fn stored_max(entry_max: usize) -> usize {
    entry_max.saturating_mul(8).max(64 << 10)
}

/// A write past [`parsed_max`], as a refusal of its content.
fn too_much(error: Error) -> Error {
    match error {
        Error::OverBudget { detail } => invalid(format!("{detail}. Nothing was written")),
        other => invalid(other.to_string()),
    }
}

/// The deepest JSON-LD a write may nest (objects and arrays together, the `@context`
/// included).
///
/// JSON-LD's parser recurses once per nested object, and a stack overflow ABORTS the
/// process, so depth is bounded BEFORE anything is parsed, whatever the size bound allows:
/// 1500 nested objects (12 KB, under the default 16 KiB `entry_max`) overflowed a 2 MiB
/// thread, the stack a door's runtime gives each worker (the audit of 2026-10-11). An entry
/// is one subject whose other nodes are IRIs, so real entries nest a handful of levels; 64
/// is the bound ikigai-store puts on SPARQL nesting, for the same reason.
///
/// Writes are checked with [`ikigai_rdf::check_json_nesting`], whose bound,
/// [`ikigai_rdf::MAX_JSON_NESTING`], is this number; it also bounds how deep a context's terms
/// lead to one another.
pub const MAX_JSON_DEPTH: usize = ikigai_rdf::MAX_JSON_NESTING;

/// The deepest nesting of objects and arrays in `json`, read byte by byte with no
/// recursion, outside strings (an escaped quote does not end one). Not a validator: the
/// parser judges the rest. Kept for callers; writes are checked with
/// [`ikigai_rdf::check_json_nesting`], which also bounds JSON-LD context chains.
///
/// ```
/// use ikigai_layers::channel::json_depth;
///
/// assert_eq!(json_depth(b"{}"), 1);
/// assert_eq!(json_depth(br#"{"a": [{"b": "{[\"{["}]}"#), 3);
/// assert_eq!(json_depth(&b"[".repeat(100_000)), 100_000);
/// ```
pub fn json_depth(json: &[u8]) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for &b in json {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// Deprecated compatibility names for the former Turtle nesting rule.
#[allow(deprecated)]
pub use crate::rdf::{turtle_depth, MAX_TURTLE_DEPTH};

/// The predicates the host stamps (who, when, and the feed position), refused if sent.
pub(crate) fn refuse_stamp(predicate: &str) -> Result<(), Error> {
    if predicate == rdf::PROV_ATTRIBUTED
        || predicate == rdf::DCT_CREATED
        || predicate == rdf::ik_seq()
    {
        return Err(invalid(format!(
            "<{predicate}> is stamped by the host (who, when, and the feed position) and \
             refused if sent"
        )));
    }
    Ok(())
}

/// An `rdf:type` object, admitted only when a shape of the layer targets it: SHACL conforms
/// vacuously for what nothing targets.
pub(crate) fn admitted_type(def: &LayerDef, object: &Term) -> Result<String, Error> {
    match object_iri(object) {
        Some(class) if def.target_classes.contains(class) => Ok(class.to_string()),
        _ => Err(invalid(format!(
            "rdf:type {object}: layer `{}` admits only {}",
            def.name,
            list(&def.target_classes)
        ))),
    }
}

/// At least one admitted `rdf:type`.
pub(crate) fn require_type(def: &LayerDef, types: &BTreeSet<String>) -> Result<(), Error> {
    if types.is_empty() {
        return Err(invalid(format!(
            "no rdf:type: layer `{}` admits {}",
            def.name,
            list(&def.target_classes)
        )));
    }
    Ok(())
}

fn list(classes: &BTreeSet<String>) -> String {
    classes
        .iter()
        .map(|c| format!("<{c}>"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl Draft {
    /// Its triples, about [`NEW_SUBJECT`], as the author sent them.
    pub(crate) fn triples(&self) -> &[Triple] {
        &self.triples
    }

    /// The subject its author wrote, when it was a lobby's request name.
    pub(crate) fn posted(&self) -> Option<&str> {
        self.posted.as_deref()
    }

    /// The entry as it will be stored: named `iri`, attributed to `author`, created at
    /// `created` (`xsd:dateTime`) and numbered `seq`.
    pub fn stamp(&self, iri: &str, author: &str, created: &str, seq: u64) -> Vec<Triple> {
        let subject = node(iri);
        let new = node(NEW_SUBJECT);
        let rename = |term: &Term| match term {
            Term::NamedNode(n) if *n == new => Term::NamedNode(subject.clone()),
            other => other.clone(),
        };
        let mut stamped: Vec<Triple> = self
            .triples
            .iter()
            .map(|t| Triple::new(subject.clone(), t.predicate.clone(), rename(&t.object)))
            .collect();
        stamped.push(Triple::new(
            subject.clone(),
            node(rdf::PROV_ATTRIBUTED),
            node(author),
        ));
        stamped.push(Triple::new(
            subject.clone(),
            node(rdf::DCT_CREATED),
            Literal::new_typed_literal(created, node(rdf::XSD_DATE_TIME)),
        ));
        stamped.push(Triple::new(
            subject,
            NamedNode::new(rdf::ik_seq()).expect("a constant IRI"),
            Literal::new_typed_literal(seq.to_string(), node(rdf::XSD_INTEGER)),
        ));
        stamped
    }
}
