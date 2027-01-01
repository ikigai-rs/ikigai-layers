//! The host's configuration: layer definitions, the participants graph and the
//! collaboration manifests, read from one directory (the layer host's config home).
//!
//! ```text
//! <config dir>/
//!   layers/{layer}.toml          a layer's definition (model, shapes, context, options)
//!   layers/{file}.ttl, .jsonld   the shapes and context a definition names
//!   participants.ttl             who each principal is (served at urn:layers:participants)
//!   collabs/{name}.toml          a collaboration's manifest (served at urn:collab:{name})
//!   enrollment.toml              certificate fingerprints, read by the grants generator
//!                                and onboarding
//!   entitlements.toml            WRITTEN by the host: what verified entitlements grant
//!                                (crate::onboard), read by the grants generator beside the
//!                                manifests
//!   layers.toml                  optional: the host's own options ([`load_match_budget`],
//!                                [`load_entries_budget`])
//!   deny.txt                     optional: fingerprints the public join refuses
//!   joined/                      WRITTEN by the host: who joined (crate::onboard::join)
//! ```
//!
//! Everything is checked when it is read, and a broken file is the OPERATOR's error: it is
//! reported as the host's ([`ConfigError`]), never as a caller's bad argument.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use ikigai_store::budget::TimeBudget;
use oxrdf::{Term, Triple};
use serde::Deserialize;

use crate::name::{is_layer_name, is_plain_file_name, is_short_name, Participant};
use crate::rdf::{self, object_iri, subject_iri};

/// A configuration the host cannot serve, with the file it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "layer host configuration: {}", self.0)
    }
}

impl std::error::Error for ConfigError {}

fn err<T>(message: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(message.into()))
}

/// The default bound on one entry's content: 16 KiB.
pub const DEFAULT_ENTRY_MAX: usize = 16 * 1024;
/// The largest bound a definition may set: 1 MiB.
pub const MAX_ENTRY_MAX: usize = 1024 * 1024;

/// The largest entries budget `layers.toml` may set: 16 MiB.
pub const MAX_ENTRIES_MAX_BYTES: usize = 16 * 1024 * 1024;

/// What the host adds to an entry when it stores it, at most (ledger #4749): its prefix
/// header, the entry's IRI and the three stamps (`ik:seq`, `prov:wasAttributedTo`,
/// `dcterms:created`), for content written with full IRIs or the host's own prefixes whose
/// literals need no escaping. An entries budget must be at least `entry_max` plus this. It
/// does not bound escaping: the host stores a literal's newlines, quotes and control
/// characters escaped (`\n`, `\"`, `\u0001`), which can grow an entry several times over,
/// and it writes full IRIs in place of a writer's own prefixes. With a budget configured,
/// `say` refuses an entry whose stored form passes the budget, so every accepted entry still
/// fits in one answer.
pub const ENTRY_STORED_OVERHEAD: usize = 2048;

/// An access model: what a layer's write verbs do and what state it holds. A model is
/// code and a layer is configuration, so this set is closed and small.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Model {
    /// Append-only entries, one graph per author: `say`, and reads.
    Channel,
    /// A tuplespace fronting an ikigai-intray space: `out` drops a tuple, `take` removes
    /// one atomically and leaves a receipt naming its taker, and reads.
    Tuplespace,
}

impl Model {
    /// The word a definition and `ik:layerModel` use.
    pub fn as_str(self) -> &'static str {
        match self {
            Model::Channel => "channel",
            Model::Tuplespace => "tuplespace",
        }
    }

    /// The verbs a manifest may grant on a layer of this model, each the `{verb}` of
    /// `urn:cap:layer:{verb}:{layer}`.
    pub fn verbs(self) -> &'static [&'static str] {
        match self {
            Model::Channel => &["read", "read-metadata", "feed", "say"],
            Model::Tuplespace => &["read", "feed", "out", "take"],
        }
    }

    fn parse(word: &str) -> Result<Model, String> {
        match word {
            "channel" => Ok(Model::Channel),
            "tuplespace" => Ok(Model::Tuplespace),
            // Named by the design and not built in this version: refused loudly rather than
            // served as something it is not.
            "graph" => {
                Err("model `graph` is not built in this version (ledger #1170, arc 14)".into())
            }
            other => Err(format!(
                "unknown model `{other}` (this version builds: channel, tuplespace)"
            )),
        }
    }
}

/// A layer's KIND: what it is for, one concept of ikigai-core's scheme `ik:LayerKinds`
/// (ledger #3881), so that a reader can group layers, for example into a UI's tabs. A
/// definition names it by the concept's `skos:notation` (`kind = "talk"`), and the
/// layer's definition publishes it as `ik:layerKind <concept>`. Declared, never inferred
/// from the model, the shapes or the flags: two layers of one model may serve different
/// purposes.
///
/// ```
/// use ikigai_layers::config::LayerKind;
/// use ikigai_layers::rdf;
///
/// let kind = LayerKind::parse("task").unwrap();
/// assert_eq!(kind.notation(), "task");
/// assert_eq!(kind.iri(), "https://ikigai-rs.dev/ns#TaskKind");
///
/// // The triple a layer's definition carries: the concept is an IRI, never a literal.
/// let turtle = rdf::to_turtle(&[kind.triple("urn:layer:tasks-bobby")]);
/// assert_eq!(turtle.trim().lines().last(), Some("<urn:layer:tasks-bobby> ik:layerKind ik:TaskKind ."));
///
/// assert!(LayerKind::parse("tasks").unwrap_err().contains("talk, task, feed, inquiry, join"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LayerKind {
    /// `talk` (`ik:TalkKind`): conversation.
    Talk,
    /// `task` (`ik:TaskKind`): work addressed to someone.
    Task,
    /// `feed` (`ik:FeedKind`): announcements.
    Feed,
    /// `inquiry` (`ik:InquiryKind`): inquiries sent through a contact form.
    Inquiry,
    /// `join` (`ik:JoinKind`): requests to join.
    Join,
}

impl LayerKind {
    /// Every kind, in the order ikigai-core's `ik:LayerKindOrder` lists them.
    pub const ALL: [LayerKind; 5] = [
        LayerKind::Talk,
        LayerKind::Task,
        LayerKind::Feed,
        LayerKind::Inquiry,
        LayerKind::Join,
    ];

    /// The key a definition names it by: the concept's `skos:notation`.
    pub fn notation(self) -> &'static str {
        match self {
            LayerKind::Talk => "talk",
            LayerKind::Task => "task",
            LayerKind::Feed => "feed",
            LayerKind::Inquiry => "inquiry",
            LayerKind::Join => "join",
        }
    }

    /// The concept's IRI in `ik:LayerKinds`.
    pub fn iri(self) -> String {
        let local = match self {
            LayerKind::Talk => "TalkKind",
            LayerKind::Task => "TaskKind",
            LayerKind::Feed => "FeedKind",
            LayerKind::Inquiry => "InquiryKind",
            LayerKind::Join => "JoinKind",
        };
        format!("{}{local}", crate::rdf::IK)
    }

    /// `<layer> ik:layerKind <concept>`, the triple a layer's definition carries.
    pub fn triple(self, layer: &str) -> oxrdf::Triple {
        oxrdf::Triple::new(
            oxrdf::NamedNode::new_unchecked(layer),
            oxrdf::NamedNode::new_unchecked(crate::rdf::ik_layer_kind()),
            oxrdf::NamedNode::new_unchecked(self.iri()),
        )
    }

    /// The kind a definition's key names, or a refusal that names the keys it accepts.
    pub fn parse(key: &str) -> Result<LayerKind, String> {
        LayerKind::ALL
            .into_iter()
            .find(|kind| kind.notation() == key)
            .ok_or_else(|| {
                let keys: Vec<&str> = LayerKind::ALL.iter().map(|k| k.notation()).collect();
                format!(
                    "unknown kind `{key}`: a layer's kind is one of {}",
                    keys.join(", ")
                )
            })
    }
}

/// One layer, as its definition file says.
#[derive(Clone, Debug)]
pub struct LayerDef {
    /// The layer's name: the file's stem.
    pub name: String,
    /// Its access model.
    pub model: Model,
    /// A human label, if the definition gives one.
    pub label: Option<String>,
    /// What the layer is for (`kind = "<key>"`, ledger #3882), if the definition says.
    pub kind: Option<LayerKind>,
    /// The closed SHACL shapes every write must conform to, as Turtle.
    pub shapes: String,
    /// The classes the shapes target (`sh:targetClass`): an entry must be typed with one,
    /// and only with these, so a shape always applies to it.
    pub target_classes: BTreeSet<String>,
    /// The egress context: this layer's own allowlist of terms, as JSON-LD.
    pub context: String,
    /// The bound on one entry's (or tuple's) content, in bytes.
    pub entry_max: usize,
    /// Taken receipts expire after this duration. None keeps them indefinitely.
    pub retain: Option<std::time::Duration>,
    /// A tuplespace's only: the longest lease a `take lease=` may ask for. None takes no
    /// lease: every take is final.
    pub lease_max: Option<std::time::Duration>,
    /// A tuplespace's only: whether every take must specify a lease. Defaults to false.
    pub lease_required: bool,
    /// A channel's only: how long a `say` under `idempotency-key=` is remembered (ledger
    /// #4060), so a repeat within it answers the first answer and stores nothing. At least
    /// 24 hours ([`ikigai_core::idempotency::MIN_WINDOW`], the default), published as
    /// `ik:resendWindow`.
    pub resend_window: std::time::Duration,
    /// The predicate `latest about=` reads (default `dcterms:subject`). A channel's only.
    pub about: String,
    /// A tuplespace's only: whether a tuple carrying `ik:addressedTo` may be taken only by a
    /// participant it names (default `false`).
    pub addressed: bool,
    /// A tuplespace's only: whether `rd` takes a `match=` template (default `false`).
    ///
    /// Off unless the definition says `match = true`, because a template is the CALLER's
    /// SPARQL ASK, evaluated against every pending tuple: the store's limits bound its size
    /// and nesting, and a cross join of a few triple patterns is small and shallow and still
    /// runs for minutes (ledger #1327). The host's time budget ([`load_match_budget`])
    /// answers its caller in time, but what the evaluator cannot stop goes on holding a core
    /// until it ends. So a layer whose readers include anyone it would not hand a thread to
    /// keeps it off; `rd` without a template, `out` and `take` are the same either way.
    pub matching: bool,
    /// The collaborations this layer is declared shared with. `None` means private: at
    /// most one manifest may mount it.
    pub shared: Option<BTreeSet<String>>,
    /// A channel's only: whether this layer is an enrollment LOBBY (`lobby = true`, ledger
    /// #2009). A door may admit a certificate nobody enrolled to `say` on a lobby and nothing
    /// else ([`crate::onboard::lobby_capability`]); the host accepts a lobby entry from a
    /// principal the participants graph does not name, so long as its name carries its
    /// certificate's fingerprint, and holds every lobby to the bounds in [`crate::onboard`]:
    /// at most [`crate::onboard::LOBBY_ENTRY_MAX`] bytes an entry, and a rate.
    pub lobby: bool,
    /// A lobby's only: whether it is the host's public JOIN lobby (`join = "public"`, ledger
    /// #3290): a request on it is answered by policy, with no person deciding
    /// ([`crate::onboard::join`]).
    pub join: bool,
    /// A channel's only: what makes it a feed layer (`feed = true`, ledger #3284).
    pub feed: Option<FeedDef>,
    /// A channel's only: the reference checks every `say` must pass (`[[reference]]`,
    /// ledger #4274), each naming a predicate whose every object must be an entry of a
    /// channel layer, of a class, that the writer can read.
    pub references: Vec<Reference>,
    /// A leased tuplespace's only: what a `settle=done result=` must name (`[result]`,
    /// ledger #4274). None checks only that the result is an IRI.
    pub result: Option<ResultCheck>,
}

/// One reference check of a channel's `say` (`[[reference]]`): every object of `path` in the
/// submitted entry must be an existing entry of channel layer `layer`, typed `class`, read under
/// the WRITER's grants, so the check reveals nothing the writer could not read itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The predicate whose objects are checked.
    pub path: String,
    /// The channel layer each object must be an entry of.
    pub layer: String,
    /// The class each target entry must be typed with.
    pub class: String,
    /// Whether the target must have been written by someone other than the writer
    /// (`independent = true`): an approval of another participant's answer, say.
    pub independent: bool,
}

/// What a tuplespace's `settle=done` must name (`[result]`): a `result=` that is an existing
/// entry of channel layer `layer`, written by the receipt's taker, and typed `class` if one is
/// given, read under the taker's grants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultCheck {
    /// The channel layer the result must be an entry of.
    pub layer: String,
    /// The class the result entry must be typed with, if any.
    pub class: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReferenceToml {
    path: String,
    layer: String,
    class: String,
    independent: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultToml {
    layer: String,
    class: Option<String>,
}

impl LayerDef {
    /// Whether this layer is a feed.
    pub fn is_feed(&self) -> bool {
        self.feed.is_some()
    }
}

/// A feed layer's own options.
#[derive(Clone, Debug)]
pub struct FeedDef {
    /// Who may `say` on it, by IRI: nobody else, whatever a grant holds.
    pub publishers: BTreeSet<String>,
    /// Publisher IRI to chosen display name, only for authors who opted in on this feed.
    pub public_authors: BTreeMap<String, String>,
    /// Channel-level dc:rights text.
    pub rights: Option<String>,
    /// Channel-level iana:license IRI.
    pub license: Option<oxrdf::NamedNode>,
    /// The feed's public web address (`url`, ledger #5047): an absolute `https` address with
    /// no query, fragment or user name, its trailing slashes removed. The `site.standard`
    /// faces need it; without it they are refused, and nothing else changes.
    pub url: Option<String>,
    /// Whether a certificate nobody enrolled may join it without a person approving
    /// (`public = true`, ledger #3290): [`crate::onboard::join`] grants read and feed on it.
    pub public: bool,
    /// The SKOS scheme its entries' `dcterms:subject` values come from.
    pub scheme: Scheme,
}

/// A feed's SKOS scheme, read and checked from the file its definition names.
#[derive(Clone, Debug)]
pub struct Scheme {
    /// The `skos:ConceptScheme`'s IRI.
    pub iri: String,
    /// Its `rdfs:label` or `skos:prefLabel`, else the IRI.
    pub label: String,
    /// The scheme as Turtle, skolemized like a layer's shapes.
    pub turtle: String,
    /// Its concepts, sorted by notation.
    pub concepts: Vec<Concept>,
}

/// One concept of a [`Scheme`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Concept {
    /// Its IRI.
    pub iri: String,
    /// `skos:prefLabel`.
    pub pref_label: String,
    /// `skos:notation`.
    pub notation: String,
    /// `skos:broader`, each a concept of this scheme.
    pub broader: BTreeSet<String>,
}

impl Scheme {
    /// Whether `iri` is a concept of this scheme.
    pub fn has(&self, iri: &str) -> bool {
        self.concepts.iter().any(|c| c.iri == iri)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayerToml {
    model: String,
    shapes: String,
    context: String,
    label: Option<String>,
    kind: Option<String>,
    entry_max: Option<toml::Value>,
    retain: Option<String>,
    lease_max: Option<String>,
    lease_required: Option<bool>,
    resend_window: Option<String>,
    about: Option<String>,
    addressed: Option<bool>,
    #[serde(rename = "match")]
    matching: Option<bool>,
    shared: Option<Vec<String>>,
    lobby: Option<bool>,
    join: Option<String>,
    feed: Option<bool>,
    publishers: Option<Vec<String>>,
    public_authors: Option<BTreeMap<String, String>>,
    rights: Option<String>,
    license: Option<String>,
    url: Option<String>,
    scheme: Option<String>,
    public: Option<bool>,
    #[serde(default, rename = "reference")]
    references: Vec<ReferenceToml>,
    result: Option<ResultToml>,
}

/// Read every `layers/*.toml` under `dir`. No `layers/` directory is a host with no
/// layers, not an error.
pub fn load_layers(dir: &Path) -> Result<BTreeMap<String, LayerDef>, ConfigError> {
    let layers_dir = dir.join("layers");
    let mut layers = BTreeMap::new();
    for path in toml_files(&layers_dir)? {
        let def = load_layer(&layers_dir, &path)?;
        layers.insert(def.name.clone(), def);
    }
    check_targets(&layers)?;
    Ok(layers)
}

/// Every layer a `[[reference]]` or `[result]` names must be a channel this host defines, and
/// a class it names one that channel's shapes target: a check that could never pass is the
/// operator's mistake, refused when the host opens rather than on every write.
fn check_targets(layers: &BTreeMap<String, LayerDef>) -> Result<(), ConfigError> {
    for def in layers.values() {
        let targets = def
            .references
            .iter()
            .map(|r| ("reference", &r.layer, Some(&r.class)))
            .chain(
                def.result
                    .iter()
                    .map(|r| ("result", &r.layer, r.class.as_ref())),
            );
        for (what, layer, class) in targets {
            let at = format!("layer `{}`: its {what} check", def.name);
            let Some(target) = layers.get(layer) else {
                return err(format!(
                    "{at} names layer `{layer}`, which this host does not define"
                ));
            };
            if target.model != Model::Channel {
                return err(format!(
                    "{at} names layer `{layer}`, a {}: a check reads entries, which only a \
                     channel holds",
                    target.model.as_str()
                ));
            }
            if let Some(class) = class.filter(|c| !target.target_classes.contains(*c)) {
                return err(format!(
                    "{at} names class <{class}>, which layer `{layer}`'s shapes do not target, \
                     so no entry there could pass it"
                ));
            }
        }
    }
    Ok(())
}

fn toml_files(dir: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return err(format!("read {}: {e}", dir.display())),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|e| ConfigError(format!("read {}: {e}", dir.display())))?
            .path();
        if path.extension().is_some_and(|x| x == "toml") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read(path: &Path) -> Result<String, ConfigError> {
    std::fs::read_to_string(path).map_err(|e| ConfigError(format!("read {}: {e}", path.display())))
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn load_layer(layers_dir: &Path, path: &Path) -> Result<LayerDef, ConfigError> {
    let name = stem(path);
    let at = path.display();
    if !is_layer_name(&name) {
        return err(format!(
            "{at}: `{name}` is not a layer name (lowercase [a-z0-9-], at most {} characters, \
             so its longest MCP tool name fits in 64, and no Windows device name, since it \
             names a directory)",
            crate::name::MAX_LAYER_NAME
        ));
    }
    let parsed: LayerToml =
        toml::from_str(&read(path)?).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let model = Model::parse(&parsed.model).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let kind = parsed
        .kind
        .as_deref()
        .map(LayerKind::parse)
        .transpose()
        .map_err(|e| ConfigError(format!("{at}: {e}")))?;
    // An option of another model is a definition saying something it does not mean, so it
    // is refused like a typo'd key rather than ignored.
    match model {
        Model::Channel if parsed.addressed.is_some() => {
            return err(format!(
                "{at}: `addressed` is a tuplespace option; a channel has no take"
            ))
        }
        Model::Channel if parsed.matching.is_some() => {
            return err(format!(
                "{at}: `match` is a tuplespace option (its `rd match=` template); a channel \
                 has no rd"
            ))
        }
        Model::Channel if parsed.lease_required.is_some() => {
            return err(format!(
                "{at}: lease_required is a tuplespace option. A channel has no take."
            ))
        }
        Model::Tuplespace if parsed.lobby.is_some() => {
            return err(format!(
                "{at}: `lobby` is a channel option: an enrollment request is an entry someone \
                 says"
            ))
        }
        Model::Tuplespace if parsed.about.is_some() => {
            return err(format!(
                "{at}: `about` is a channel option (its `latest about=` read); a tuplespace \
                 has no latest"
            ))
        }
        Model::Tuplespace if parsed.feed.is_some() => {
            return err(format!(
                "{at}: `feed` is a channel option: a feed's entries are said, not dropped and \
                 taken"
            ))
        }
        _ => {}
    }
    let retain = parsed
        .retain
        .as_deref()
        .map(|value| {
            let millis = value
                .strip_suffix('d')
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<u64>().ok())
                .filter(|n| *n > 0)
                .and_then(|n| n.checked_mul(86_400_000));
            millis.map(std::time::Duration::from_millis).ok_or_else(|| {
                ConfigError(format!(
                    "{at}: retain must be a positive whole number of days, such as \"30d\", \
                     within the millisecond clock's range"
                ))
            })
        })
        .transpose()?;
    if retain.is_some() && model != Model::Tuplespace {
        return err(format!(
            "{at}: retain is a tuplespace option: it expires taken receipts"
        ));
    }
    let lease_max = parsed
        .lease_max
        .as_deref()
        .map(|value| {
            parse_lease(value).map_err(|why| ConfigError(format!("{at}: lease_max {why}")))
        })
        .transpose()?;
    if lease_max.is_some() && model != Model::Tuplespace {
        return err(format!(
            "{at}: lease_max is a tuplespace option: it bounds a take's lease"
        ));
    }
    let lease_required = parsed.lease_required.unwrap_or(false);
    if lease_required && lease_max.is_none() {
        return err(format!(
            "{at}: lease_required = true needs lease_max to set the longest allowed lease."
        ));
    }
    let resend_window = parsed
        .resend_window
        .as_deref()
        .map(|value| {
            parse_lease(value)
                // The lease's own words, about a window.
                .map_err(|why| {
                    ConfigError(format!(
                        "{at}: resend_window {}",
                        why.replace("lease", "window")
                    ))
                })
                .and_then(|window| {
                    let min = ikigai_core::idempotency::MIN_WINDOW;
                    if window < min {
                        Err(ConfigError(format!(
                            "{at}: resend_window `{value}` is shorter than 24h: a token is \
                             remembered for at least a day"
                        )))
                    } else {
                        Ok(window)
                    }
                })
        })
        .transpose()?;
    if resend_window.is_some() && model != Model::Channel {
        return err(format!(
            "{at}: resend_window is a channel option: it bounds how long a say's \
             idempotency-key= is remembered"
        ));
    }
    let resend_window = resend_window.unwrap_or(ikigai_core::idempotency::MIN_WINDOW);
    let feed_options = parsed.feed.unwrap_or(false);
    if !feed_options {
        let stray = [
            ("publishers", parsed.publishers.is_some()),
            ("public_authors", parsed.public_authors.is_some()),
            ("rights", parsed.rights.is_some()),
            ("license", parsed.license.is_some()),
            ("url", parsed.url.is_some()),
            ("scheme", parsed.scheme.is_some()),
            ("public", parsed.public.is_some()),
        ]
        .into_iter()
        .find(|(_, set)| *set);
        if let Some((option, _)) = stray {
            return err(format!(
                "{at}: `{option}` is a feed option, and this definition does not say \
                 `feed = true`. Remove `{option}` or configure a feed."
            ));
        }
    } else if parsed.lobby == Some(true) {
        return err(format!(
            "{at}: a layer cannot be both a lobby and a feed: a lobby admits certificates \
             nobody enrolled, and a feed is written only by its publishers"
        ));
    }
    let shapes = read(&beside(layers_dir, &parsed.shapes, path)?)?;
    let target_classes = check_shapes(&shapes)
        .map_err(|e| ConfigError(format!("{at}: shapes `{}`: {e}", parsed.shapes)))?;
    let shapes = skolemize(
        &shapes,
        &format!("{}:shapes:", crate::name::layer_iri(&name)),
    )
    .map_err(|e| ConfigError(format!("{at}: shapes `{}`: {e}", parsed.shapes)))?;
    let context = read(&beside(layers_dir, &parsed.context, path)?)?;
    check_context(&context)
        .map_err(|e| ConfigError(format!("{at}: context `{}`: {e}", parsed.context)))?;
    let entry_max = match &parsed.entry_max {
        None => DEFAULT_ENTRY_MAX,
        Some(value) => {
            parse_size(value).map_err(|e| ConfigError(format!("{at}: entry_max {e}")))?
        }
    };
    let feed = if feed_options {
        Some(load_feed(layers_dir, path, &name, &parsed)?)
    } else {
        None
    };
    let about = match parsed.about {
        None => rdf::DCT_SUBJECT.to_string(),
        Some(iri) => {
            oxrdf::NamedNode::new(&iri)
                .map_err(|e| ConfigError(format!("{at}: about `{iri}` is not an IRI: {e}")))?;
            iri
        }
    };
    let lobby = parsed.lobby.unwrap_or(false);
    if lobby && entry_max > crate::onboard::LOBBY_ENTRY_MAX {
        return err(format!(
            "{at}: a lobby admits certificates nobody enrolled, so its entry_max is at most \
             {} bytes, and this says {entry_max}",
            crate::onboard::LOBBY_ENTRY_MAX
        ));
    }
    let join = match parsed.join.as_deref() {
        None => false,
        Some("public") if !lobby => {
            return err(format!(
                "{at}: `join` is a lobby option, and this definition does not say `lobby = true`"
            ))
        }
        Some("public") => true,
        Some(other) => {
            return err(format!(
                "{at}: `join` is `{other}`; the one join this version builds is \"public\""
            ))
        }
    };
    if join && (target_classes.len() != 1 || !target_classes.contains(crate::onboard::JOIN_REQUEST))
    {
        return err(format!(
            "{at}: a join lobby's shapes target one class, <{}>, and these target {}",
            crate::onboard::JOIN_REQUEST,
            target_classes
                .iter()
                .map(|c| format!("<{c}>"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if model != Model::Channel && !parsed.references.is_empty() {
        return err(format!(
            "{at}: `reference` is a channel option: it checks what a `say` names"
        ));
    }
    if parsed.result.is_some() && (model != Model::Tuplespace || lease_max.is_none()) {
        return err(format!(
            "{at}: `result` is an option of a tuplespace with a lease_max: it checks what a \
             settle names"
        ));
    }
    let iri = |what: &str, value: &str| {
        oxrdf::NamedNode::new(value)
            .map(|_| ())
            .map_err(|e| ConfigError(format!("{at}: {what} `{value}` is not an IRI: {e}")))
    };
    let mut references = Vec::new();
    for r in parsed.references {
        iri("reference path", &r.path)?;
        iri("reference class", &r.class)?;
        if !is_layer_name(&r.layer) {
            return err(format!(
                "{at}: reference layer `{}` is not a layer name",
                r.layer
            ));
        }
        references.push(Reference {
            path: r.path,
            layer: r.layer,
            class: r.class,
            independent: r.independent.unwrap_or(false),
        });
    }
    let result = match parsed.result {
        None => None,
        Some(r) => {
            if let Some(class) = &r.class {
                iri("result class", class)?;
            }
            if !is_layer_name(&r.layer) {
                return err(format!(
                    "{at}: result layer `{}` is not a layer name",
                    r.layer
                ));
            }
            Some(ResultCheck {
                layer: r.layer,
                class: r.class,
            })
        }
    };
    let shared = match parsed.shared {
        None => None,
        Some(names) => {
            if let Some(bad) = names.iter().find(|n| !is_short_name(n)) {
                return err(format!(
                    "{at}: shared names `{bad}`, which is no collaboration name"
                ));
            }
            Some(names.into_iter().collect())
        }
    };
    Ok(LayerDef {
        name,
        model,
        label: parsed.label,
        kind,
        shapes,
        target_classes,
        context,
        entry_max,
        retain,
        lease_max,
        lease_required,
        resend_window,
        about,
        addressed: parsed.addressed.unwrap_or(false),
        matching: parsed.matching.unwrap_or(false),
        shared,
        lobby,
        join,
        feed,
        references,
        result,
    })
}

/// A lease's length, as `lease_max` and `take lease=` write it: a positive whole number of
/// seconds, minutes, hours or days (`90s`, `15m`, `2h`, `1d`).
///
/// ```
/// use std::time::Duration;
/// use ikigai_layers::config::parse_lease;
///
/// assert_eq!(parse_lease("90s"), Ok(Duration::from_secs(90)));
/// assert_eq!(parse_lease("2h"), Ok(Duration::from_secs(7200)));
/// assert!(parse_lease("0m").is_err());
/// assert!(parse_lease("10").is_err());
/// ```
pub fn parse_lease(value: &str) -> Result<std::time::Duration, String> {
    let unit = match value.chars().last() {
        Some('s') => 1_000,
        Some('m') => 60_000,
        Some('h') => 3_600_000,
        Some('d') => 86_400_000,
        _ => 0,
    };
    let digits = if unit > 0 {
        &value[..value.len() - 1]
    } else {
        ""
    };
    let number = (unit > 0 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse::<u64>().ok())
        .flatten();
    match number {
        Some(0) => Err(format!("`{value}` is not positive: a lease is at least 1s")),
        Some(n) => n
            .checked_mul(unit)
            .map(std::time::Duration::from_millis)
            .ok_or_else(|| format!("`{value}` is beyond the millisecond clock's range")),
        None => Err(format!(
            "`{value}` is not a lease length: write a whole number of seconds, minutes, hours \
             or days, such as \"90s\", \"15m\", \"2h\" or \"1d\""
        )),
    }
}

/// A feed's `url`, checked: an absolute `https` address with a host and no query, fragment,
/// user name or whitespace, its trailing slashes removed.
fn feed_url(value: &str) -> Result<String, String> {
    let Some(rest) = value.strip_prefix("https://") else {
        return Err(format!("`{value}` is not an absolute https address"));
    };
    if value.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(format!("`{value}` holds whitespace"));
    }
    if value.contains('?') || value.contains('#') {
        return Err(format!(
            "`{value}` has a query or a fragment, which a publication address does not"
        ));
    }
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.contains('@') {
        return Err(format!(
            "`{value}` has a user name, which a public address must not carry"
        ));
    }
    if authority.is_empty() || authority.starts_with(':') {
        return Err(format!("`{value}` has no host"));
    }
    oxrdf::NamedNode::new(value).map_err(|e| format!("`{value}` is not an IRI ({e})"))?;
    Ok(value.trim_end_matches('/').to_string())
}

/// A feed layer's own options: its publishers (required, at least one, by a manifest's names)
/// and its scheme (required).
fn load_feed(
    layers_dir: &Path,
    path: &Path,
    layer: &str,
    parsed: &LayerToml,
) -> Result<FeedDef, ConfigError> {
    let at = path.display();
    let names = parsed
        .publishers
        .as_ref()
        .filter(|names| !names.is_empty())
        .ok_or_else(|| {
            ConfigError(format!(
            "{at}: a feed needs `publishers = [\"name\", ...]`, naming at least one participant: \
             nobody else can say on it"
        ))
        })?;
    let mut iris = BTreeSet::new();
    for name in names {
        let publisher = Participant::from_manifest_key(name)
            .map_err(|e| ConfigError(format!("{at}: publishers `{name}`: {e}")))?;
        iris.insert(publisher.iri().to_string());
    }
    let mut display_names = BTreeMap::new();
    for (key, display) in parsed.public_authors.iter().flatten() {
        let author = Participant::from_manifest_key(key).map_err(|e| {
            ConfigError(format!(
                "{at}: public_authors key `{key}`: {e}. Use a name from publishers."
            ))
        })?;
        if !iris.contains(author.iri()) || display.trim().is_empty() {
            return err(format!(
                "{at}: public_authors entry `{key}` needs a publisher and a nonempty display name. Give the publisher's chosen name after opt-in or omit this entry."
            ));
        }
        display_names.insert(author.iri().to_string(), display.trim().to_string());
    }
    if let Some(rights) = &parsed.rights {
        // XML 1.0 excludes most C0 controls and two noncharacters. Rust excludes surrogates.
        let invalid = |c| matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}');
        if rights.trim().is_empty() || rights.contains(invalid) {
            return err(format!(
                "{at}: `rights` needs nonempty text valid in XML. Correct the notice or omit `rights`."
            ));
        }
    }
    let license = parsed.license.as_deref().map(oxrdf::NamedNode::new).transpose()
        .map_err(|e| ConfigError(format!(
            "{at}: `license` needs an absolute IRI ({e}). Give the full license URL or omit `license`."
        )))?;
    let url = parsed
        .url
        .as_deref()
        .map(feed_url)
        .transpose()
        .map_err(|why| {
            ConfigError(format!(
                "{at}: `url` {why}. Give the feed's public address, like \
                 `url = \"https://example.org/news\"`, or omit `url` (layer `{layer}` then has no \
                 site.standard faces)."
            ))
        })?;
    let Some(file) = &parsed.scheme else {
        return err(format!(
            "{at}: a feed needs `scheme = \"<file>.ttl\"`: a skos:ConceptScheme its entries' \
             dcterms:subject values come from"
        ));
    };
    let text = read(&beside(layers_dir, file, path)?)?;
    let scheme = load_scheme(layer, &text)
        .map_err(|e| ConfigError(format!("{at}: scheme `{file}`: {e}")))?;
    Ok(FeedDef {
        publishers: iris,
        public_authors: display_names,
        rights: parsed.rights.clone(),
        license,
        url,
        public: parsed.public.unwrap_or(false),
        scheme,
    })
}

/// Read a scheme: exactly one `skos:ConceptScheme`, at least one `skos:Concept`, every concept
/// with a `skos:prefLabel` and a `skos:notation`, and every `skos:broader` naming a concept of
/// the same scheme. Blank nodes are named as a layer's shapes are ([`skolemize`]), so the Turtle
/// served is the scheme that judges entries.
pub fn load_scheme(layer: &str, text: &str) -> Result<Scheme, String> {
    let turtle = skolemize_with(
        text,
        &format!("{}:scheme:", crate::name::layer_iri(layer)),
        &[("skos", "http://www.w3.org/2004/02/skos/core#")],
    )?;
    let triples = rdf::parse_turtle(&turtle)?;
    let mut schemes = BTreeSet::new();
    let mut labels: BTreeMap<&str, String> = BTreeMap::new();
    let mut found: BTreeMap<&str, Concept> = BTreeMap::new();
    for t in &triples {
        let Some(s) = subject_iri(&t.subject) else {
            continue;
        };
        match t.predicate.as_str() {
            rdf::RDF_TYPE if object_iri(&t.object) == Some(rdf::SKOS_CONCEPT_SCHEME) => {
                schemes.insert(s);
            }
            rdf::RDF_TYPE if object_iri(&t.object) == Some(rdf::SKOS_CONCEPT) => {
                found.entry(s).or_insert_with(|| Concept {
                    iri: s.to_string(),
                    pref_label: String::new(),
                    notation: String::new(),
                    broader: BTreeSet::new(),
                });
            }
            _ => {}
        }
    }
    for t in &triples {
        let Some(s) = subject_iri(&t.subject) else {
            continue;
        };
        let literal = match &t.object {
            Term::Literal(l) => Some(l.value().to_string()),
            _ => None,
        };
        match t.predicate.as_str() {
            rdf::RDFS_LABEL | rdf::SKOS_PREF_LABEL if schemes.contains(s) => {
                labels.extend(literal.map(|l| (s, l)));
            }
            rdf::SKOS_PREF_LABEL => {
                if let (Some(concept), Some(l)) = (found.get_mut(s), literal) {
                    concept.pref_label = l;
                }
            }
            rdf::SKOS_NOTATION => {
                if let (Some(concept), Some(l)) = (found.get_mut(s), literal) {
                    concept.notation = l;
                }
            }
            rdf::SKOS_BROADER => {
                if let (Some(concept), Some(broader)) = (found.get_mut(s), object_iri(&t.object)) {
                    concept.broader.insert(broader.to_string());
                }
            }
            _ => {}
        }
    }
    let mut schemes = schemes.into_iter();
    let (Some(iri), None) = (schemes.next(), schemes.next()) else {
        return Err("it must define exactly one skos:ConceptScheme".into());
    };
    if found.is_empty() {
        return Err("it defines no skos:Concept, so no entry could name one".into());
    }
    for concept in found.values() {
        if concept.pref_label.is_empty() {
            return Err(format!("concept <{}> has no skos:prefLabel", concept.iri));
        }
        if concept.notation.is_empty() {
            return Err(format!(
                "concept <{}> has no skos:notation, the order concepts are listed in",
                concept.iri
            ));
        }
        if let Some(outside) = concept
            .broader
            .iter()
            .find(|b| !found.contains_key(b.as_str()))
        {
            return Err(format!(
                "concept <{}> has skos:broader <{outside}>, which is no skos:Concept of this \
                 scheme",
                concept.iri
            ));
        }
    }
    let label = labels.remove(iri).unwrap_or_else(|| iri.to_string());
    let iri = iri.to_string();
    let mut concepts: Vec<Concept> = found.into_values().collect();
    concepts.sort_by(|a, b| (&a.notation, &a.iri).cmp(&(&b.notation, &b.iri)));
    Ok(Scheme {
        iri,
        label,
        turtle,
        concepts,
    })
}

/// A file a definition names, which must sit in `layers/` itself: a bare file name
/// ([`is_plain_file_name`]: no separator, no drive prefix, no device name), so a definition
/// cannot read anything outside the host's own configuration on any platform.
fn beside(layers_dir: &Path, file: &str, def: &Path) -> Result<PathBuf, ConfigError> {
    if !is_plain_file_name(file) {
        return err(format!(
            "{}: `{file}` must be a file name in layers/, not a path",
            def.display()
        ));
    }
    Ok(layers_dir.join(file))
}

/// `16384`, `"16KiB"`, `"1MiB"` or `"512B"`, at most [`MAX_ENTRY_MAX`].
fn parse_size(value: &toml::Value) -> Result<usize, String> {
    parse_size_within(value, MAX_ENTRY_MAX)
}

/// A size as [`parse_size`] reads it, at most `max` bytes.
fn parse_size_within(value: &toml::Value, max: usize) -> Result<usize, String> {
    let bytes = match value {
        toml::Value::Integer(n) if *n > 0 => *n as u64,
        toml::Value::String(s) => {
            let s = s.trim();
            let (digits, unit) = s
                .find(|c: char| !c.is_ascii_digit())
                .map(|i| s.split_at(i))
                .unwrap_or((s, ""));
            let n: u64 = digits
                .parse()
                .map_err(|_| format!("`{s}` is not a size (e.g. 16KiB)"))?;
            let factor = match unit.trim() {
                "" | "B" => 1,
                "KiB" => 1024,
                "MiB" => 1024 * 1024,
                other => return Err(format!("unit `{other}` (use B, KiB or MiB)")),
            };
            n.saturating_mul(factor)
        }
        _ => return Err("must be a positive integer or a size string".into()),
    };
    if bytes == 0 || bytes > max as u64 {
        return Err(format!("{bytes} is outside 1..={max} bytes"));
    }
    Ok(bytes as usize)
}

/// The shapes must parse, every node shape must be CLOSED (`sh:closed true`), and at least
/// one must target a class. Returns the targeted classes.
///
/// Why closed, and why a class: admission is "the entry conforms to the layer's shapes",
/// and SHACL answers `conforms` for anything no shape targets or constrains. An open shape
/// admits every predicate it does not mention, and an entry of a class no shape targets is
/// checked by nothing. So the host refuses both shapes at load and entries at `say`.
pub fn check_shapes(turtle: &str) -> Result<BTreeSet<String>, String> {
    let triples = rdf::parse_turtle(turtle)?;
    let mut node_shapes = BTreeSet::new();
    let mut closed = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for t in &triples {
        // A blank-node shape is still a shape: name every subject by its Turtle form.
        let s = t.subject.to_string();
        match t.predicate.as_str() {
            rdf::RDF_TYPE if object_iri(&t.object) == Some(rdf::SH_NODE_SHAPE) => {
                node_shapes.insert(s);
            }
            rdf::SH_TARGET_CLASS => {
                node_shapes.insert(s.clone());
                match object_iri(&t.object) {
                    Some(class) => {
                        targets.insert(class.to_string());
                    }
                    None => return Err(format!("{s}: sh:targetClass must be an IRI")),
                }
            }
            rdf::SH_CLOSED => {
                if let Term::Literal(l) = &t.object {
                    if l.value() == "true" {
                        closed.insert(s);
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(open) = node_shapes.iter().find(|s| !closed.contains(*s)) {
        return Err(format!(
            "node shape {open} is not closed (`sh:closed true`): an open shape admits every \
             predicate it does not mention"
        ));
    }
    if targets.is_empty() {
        return Err(
            "no node shape targets a class (`sh:targetClass`), so nothing could be \
                    admitted"
                .into(),
        );
    }
    Ok(targets)
}

/// The shapes with every blank node named `{prefix}n{i}`, in order of first appearance.
///
/// SHACL is written with blank nodes (property shapes, `sh:in` and `sh:ignoredProperties`
/// lists), and a graph this host serves carries none. The SAME skolemized text is what
/// `urn:layer:{layer}:shapes` serves and what admission validates against, so the shapes a
/// participant reads are exactly the shapes that judged its entry. Naming a node changes
/// nothing SHACL means: a property shape or a list cell may be an IRI.
pub fn skolemize(turtle: &str, prefix: &str) -> Result<String, String> {
    skolemize_with(turtle, prefix, &[("sh", "http://www.w3.org/ns/shacl#")])
}

/// [`skolemize`], serialized with `extra` prefixes.
fn skolemize_with(turtle: &str, prefix: &str, extra: &[(&str, &str)]) -> Result<String, String> {
    use oxrdf::{NamedNode, NamedOrBlankNode};
    let mut names: BTreeMap<String, NamedNode> = BTreeMap::new();
    let mut name = |b: &oxrdf::BlankNode| -> NamedNode {
        let next = names.len();
        names
            .entry(b.as_str().to_string())
            .or_insert_with(|| rdf::node(&format!("{prefix}n{next}")))
            .clone()
    };
    let triples: Vec<Triple> = rdf::parse_turtle(turtle)?
        .into_iter()
        .map(|t| {
            let subject = match t.subject {
                NamedOrBlankNode::BlankNode(b) => NamedOrBlankNode::NamedNode(name(&b)),
                other => other,
            };
            let object = match t.object {
                Term::BlankNode(b) => Term::NamedNode(name(&b)),
                other => other,
            };
            Triple::new(subject, t.predicate, object)
        })
        .collect();
    Ok(rdf::to_turtle_with(&triples, extra))
}

/// A layer's context must be an inline JSON-LD context with no `@vocab`, `@base` or
/// `@import` anywhere and no remote context: it is an ALLOWLIST, and each of those would
/// let terms through that the document does not define.
pub fn check_context(json: &str) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("not JSON: {e}"))?;
    let context = value.get("@context").ok_or("no `@context` member")?;
    check_context_value(context)
}

fn check_context_value(value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::Object(map) => {
            for (key, inner) in map {
                if matches!(key.as_str(), "@vocab" | "@base" | "@import") {
                    return Err(format!(
                        "`{key}` is refused: a layer context is an allowlist, and `{key}` would \
                         admit terms it does not define"
                    ));
                }
                if key == "@context" {
                    check_context_value(inner)?;
                } else if let serde_json::Value::Object(term) = inner {
                    if let Some(scoped) = term.get("@context") {
                        check_context_value(scoped)?;
                    }
                }
            }
            Ok(())
        }
        serde_json::Value::Array(items) => items.iter().try_for_each(check_context_value),
        serde_json::Value::String(remote) => Err(format!(
            "remote context `{remote}` is refused: a layer context is inline, so what crosses \
             is what this file says"
        )),
        serde_json::Value::Null => Ok(()),
        _ => Err("a context is an object, an array of objects, or null".into()),
    }
}

/// One participant in the participants graph.
#[derive(Clone, Debug)]
pub struct Member {
    /// Its name.
    pub participant: Participant,
    /// Its `rdf:type`s (at least one).
    pub types: BTreeSet<String>,
    /// Its `rdfs:label`, if any.
    pub label: Option<String>,
}

/// The participants graph: who each principal is.
#[derive(Clone, Debug, Default)]
pub struct Participants {
    /// Every triple, as read (no blank nodes).
    pub triples: Vec<Triple>,
    /// The participants, by IRI.
    pub members: BTreeMap<String, Member>,
}

impl Participants {
    /// Whether `iri` is a participant.
    pub fn names(&self, iri: &str) -> bool {
        self.members.contains_key(iri)
    }
}

/// Read `participants.ttl` under `dir`. Absent is an empty graph (nobody may write).
///
/// Every subject must be a participant IRI ([`Participant::parse`]) with at least one
/// `rdf:type`, and no blank node may appear: the graph is served as it is read.
pub fn load_participants(dir: &Path) -> Result<Participants, ConfigError> {
    let path = dir.join("participants.ttl");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Participants::default()),
        Err(e) => return err(format!("read {}: {e}", path.display())),
    };
    let at = path.display();
    let triples = rdf::parse_turtle(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let mut members: BTreeMap<String, Member> = BTreeMap::new();
    for t in &triples {
        if rdf::has_blank_node(t) {
            return err(format!("{at}: a blank node; name every node by an IRI"));
        }
        let Some(subject) = subject_iri(&t.subject) else {
            continue;
        };
        if !members.contains_key(subject) {
            let participant =
                Participant::parse(subject).map_err(|e| ConfigError(format!("{at}: {e}")))?;
            members.insert(
                subject.to_string(),
                Member {
                    participant,
                    types: BTreeSet::new(),
                    label: None,
                },
            );
        }
        let member = members.get_mut(subject).expect("inserted above");
        match t.predicate.as_str() {
            rdf::RDF_TYPE => {
                if let Some(class) = object_iri(&t.object) {
                    member.types.insert(class.to_string());
                }
            }
            rdf::RDFS_LABEL => {
                if let Term::Literal(l) = &t.object {
                    member.label = Some(l.value().to_string());
                }
            }
            _ => {}
        }
    }
    if let Some((iri, _)) = members.iter().find(|(_, m)| m.types.is_empty()) {
        return err(format!("{at}: participant {iri} has no rdf:type"));
    }
    Ok(Participants { triples, members })
}

/// Every feed's publishers must be participants: a publisher nobody can be is a typo.
fn check_publishers(
    layers: &BTreeMap<String, LayerDef>,
    participants: &Participants,
) -> Result<(), ConfigError> {
    for def in layers.values() {
        for publisher in def.feed.iter().flat_map(|f| &f.publishers) {
            if !participants.names(publisher) {
                return err(format!(
                    "layer `{}` names publisher {publisher}, whom participants.ttl does not name",
                    def.name
                ));
            }
        }
    }
    Ok(())
}

/// A feed's publishers, when `verbs` include `say` on that feed.
fn feed_says<'a>(def: &'a LayerDef, verbs: &BTreeSet<String>) -> Option<&'a BTreeSet<String>> {
    def.feed
        .as_ref()
        .filter(|_| verbs.contains("say"))
        .map(|feed| &feed.publishers)
}

/// One layer a manifest mounts, and who holds which verbs on it.
#[derive(Clone, Debug)]
pub struct Mount {
    /// The layer.
    pub layer: String,
    /// Each participant's verbs: the per-identity grants of one `[[mount]]` table. A key is
    /// one peer's view of a principal, this host's (a name, or `urn:iki:host:{host}:client:`
    /// and a fingerprint): treat it as opaque, never assume another peer sees the same string,
    /// and never make it a table services in another sector read (ledger #4556).
    pub grants: BTreeMap<Participant, BTreeSet<String>>,
}

/// A collaboration's manifest.
#[derive(Clone, Debug)]
pub struct Manifest {
    /// Its name: the file's stem.
    pub name: String,
    /// A human label, if the manifest gives one.
    pub label: Option<String>,
    /// The layers it mounts, in file order.
    pub mounts: Vec<Mount>,
}

/// Read every `collabs/*.toml` under `dir`, checked against the layers and participants,
/// and the ISOLATION rule (Brian, 2026-10-10: separate channels, separate workflows, no
/// overlap unless decided):
///
/// - a layer that declares no `shared` list may be mounted by at most ONE manifest;
/// - a layer that declares `shared = [..]` may be mounted only by manifests it lists.
///
/// So two collaborations share a layer only when that layer's own definition records the
/// decision, and the grants generator, which reads only what this function accepts, can
/// never grant one collaboration's participant anything on another's layer.
pub fn load_collabs(
    dir: &Path,
    layers: &BTreeMap<String, LayerDef>,
    participants: &Participants,
) -> Result<BTreeMap<String, Manifest>, ConfigError> {
    let collabs_dir = dir.join("collabs");
    let mut manifests = BTreeMap::new();
    for path in toml_files(&collabs_dir)? {
        let manifest = load_manifest(&path, layers, participants)?;
        manifests.insert(manifest.name.clone(), manifest);
    }
    check_isolation(&manifests, layers)?;
    Ok(manifests)
}

fn load_manifest(
    path: &Path,
    layers: &BTreeMap<String, LayerDef>,
    participants: &Participants,
) -> Result<Manifest, ConfigError> {
    let name = stem(path);
    let at = path.display();
    if !is_short_name(&name) {
        return err(format!(
            "{at}: `{name}` is not a collaboration name (lowercase [a-z0-9-])"
        ));
    }
    let table: toml::Table =
        toml::from_str(&read(path)?).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let mut label = None;
    let mut mounts: Vec<Mount> = Vec::new();
    for (key, value) in &table {
        match (key.as_str(), value) {
            ("label", toml::Value::String(s)) => label = Some(s.clone()),
            ("mount", toml::Value::Array(items)) => {
                for item in items {
                    let toml::Value::Table(mount) = item else {
                        return err(format!("{at}: each [[mount]] is a table"));
                    };
                    let mount = load_mount(&at.to_string(), mount, layers, participants)?;
                    if mounts.iter().any(|m| m.layer == mount.layer) {
                        return err(format!("{at}: layer `{}` is mounted twice", mount.layer));
                    }
                    mounts.push(mount);
                }
            }
            ("admin", _) => return err(no_admin_in_manifest(&at.to_string(), "`admin`")),
            (other, _) => {
                return err(format!(
                    "{at}: unknown key `{other}` (a manifest has `label` and [[mount]] tables)"
                ))
            }
        }
    }
    Ok(Manifest {
        name,
        label,
        mounts,
    })
}

fn load_mount(
    at: &str,
    mount: &toml::Table,
    layers: &BTreeMap<String, LayerDef>,
    participants: &Participants,
) -> Result<Mount, ConfigError> {
    let layer = match mount.get("layer") {
        Some(toml::Value::String(layer)) => layer.clone(),
        _ => return err(format!("{at}: a [[mount]] names its `layer`")),
    };
    let Some(def) = layers.get(&layer) else {
        return err(format!(
            "{at}: mounts layer `{layer}`, which no definition defines"
        ));
    };
    let mut grants = BTreeMap::new();
    for (key, value) in mount.iter().filter(|(k, _)| *k != "layer") {
        let participant =
            Participant::from_manifest_key(key).map_err(|e| ConfigError(format!("{at}: {e}")))?;
        if !participants.names(participant.iri()) {
            return err(format!(
                "{at}: layer `{layer}` grants {}, whom participants.ttl does not name",
                participant.iri()
            ));
        }
        let toml::Value::Array(items) = value else {
            return err(format!("{at}: `{key}` is a list of verbs"));
        };
        let mut verbs = BTreeSet::new();
        for item in items {
            let Some(verb) = item.as_str() else {
                return err(format!("{at}: `{key}` lists a verb that is not a string"));
            };
            if is_admin_word(verb) {
                return err(no_admin_in_manifest(
                    at,
                    &format!("`{key}` holding `{verb}` on `{layer}`"),
                ));
            }
            if !def.model.verbs().contains(&verb) {
                return err(format!(
                    "{at}: `{key}` holds `{verb}` on `{layer}`, a {} layer, whose verbs are {}",
                    def.model.as_str(),
                    def.model.verbs().join(", ")
                ));
            }
            verbs.insert(verb.to_string());
        }
        if let Some(publishers) = feed_says(def, &verbs) {
            if !publishers.contains(participant.iri()) {
                return err(format!(
                    "{at}: `{key}` holds `say` on feed `{layer}`, and {} is no publisher of \
                     it; a feed is written only by its publishers ({})",
                    participant.iri(),
                    publishers.iter().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        if grants.insert(participant.clone(), verbs).is_some() {
            return err(format!(
                "{at}: {} is named twice on `{layer}`",
                participant.iri()
            ));
        }
    }
    Ok(Mount { layer, grants })
}

/// Whether a word a manifest wrote names an administrative capability
/// (`urn:cap:layers:admin:*`, or `admin` and `admin:*` as a verb would be written).
fn is_admin_word(word: &str) -> bool {
    word == "admin" || word.starts_with("admin:") || word.starts_with(ADMIN_CAP_PREFIX)
}

/// The refusal of a manifest naming an administrative capability (ledger #4307): taking part
/// never confers administration, so only [`HOST_FILE`]'s `[admin]` table grants one.
fn no_admin_in_manifest(at: &str, what: &str) -> String {
    format!(
        "{at}: {what} names an administrative capability, and no manifest grants one: \
         administering a host is not taking part in a layer. Name the participant in the \
         [admin] table of {HOST_FILE} instead, such as read = [\"brian\"]; nothing written"
    )
}

fn check_isolation(
    manifests: &BTreeMap<String, Manifest>,
    layers: &BTreeMap<String, LayerDef>,
) -> Result<(), ConfigError> {
    let mut mounted_by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for manifest in manifests.values() {
        for mount in &manifest.mounts {
            mounted_by
                .entry(mount.layer.as_str())
                .or_default()
                .insert(manifest.name.as_str());
        }
    }
    for (layer, by) in mounted_by {
        let def = &layers[layer];
        match &def.shared {
            None if by.len() > 1 => {
                return err(format!(
                    "layer `{layer}` is mounted by {} but declares no `shared` list: a layer \
                     belongs to one collaboration unless its definition says \
                     `shared = [..]` naming every collaboration that mounts it",
                    list(&by)
                ))
            }
            Some(shared) => {
                let outside: BTreeSet<&str> = by
                    .iter()
                    .copied()
                    .filter(|m| !shared.contains(*m))
                    .collect();
                if !outside.is_empty() {
                    return err(format!(
                        "layer `{layer}` is shared with {} only, and is mounted by {} too",
                        list(&shared.iter().map(String::as_str).collect()),
                        list(&outside)
                    ));
                }
            }
            None => {}
        }
    }
    Ok(())
}

fn list(names: &BTreeSet<&str>) -> String {
    names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The host's own options, beside `layers/` in the config dir. Optional: without it every
/// option has its default.
pub const HOST_FILE: &str = "layers.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostToml {
    #[serde(rename = "match")]
    matching: Option<MatchToml>,
    onboard: Option<OnboardToml>,
    join: Option<JoinToml>,
    entries: Option<EntriesToml>,
    /// Read and checked by [`load_admins`]; named here so the host's strict read of the file
    /// accepts it.
    #[allow(dead_code)]
    admin: Option<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinToml {
    host_key: Option<String>,
    join_idle_days: Option<u64>,
    per_certificate: Option<usize>,
    per_address: Option<usize>,
    ipv6_prefix: Option<u32>,
    per_hour: Option<usize>,
    max_joined: Option<usize>,
    /// Read and checked by [`load_count_readers`]; named here so the host's strict read of the
    /// table accepts it.
    #[allow(dead_code)]
    count_readers: Option<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OnboardToml {
    grants: Option<String>,
    controller: Option<String>,
    controller_key: Option<String>,
    trust_dir: Option<String>,
    trust_reload: Option<String>,
}

/// When the door this host's enrollment feeds reads its client trust list
/// ([`OnboardConfig::trust_reload`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustReload {
    /// At every handshake (cli's `serve quic://` since ledger #1825): a certificate written
    /// to the trust directory is trusted at its next connection, so applying an entitlement
    /// needs no restart. The default.
    Live,
    /// Only when the door starts: after the host applies an entitlement, the door must be
    /// restarted before the new certificate can connect, and the host says so (in its log and
    /// at [`crate::onboard::STATUS`]). It never restarts anything itself.
    Start,
}

/// The host's onboarding (ledger #2009): the `[onboard]` table of [`HOST_FILE`].
///
/// ```toml
/// # layers.toml
/// [onboard]
/// grants         = "grants"             # the channel layer entitlements are said on
/// controller     = "brian"              # the ONE participant who may say on it
/// controller_key = "controller.pub.pem" # the controller's Ed25519 public key (SPKI PEM),
///                                       # a file beside layers.toml
/// trust_dir      = "/home/door/.ikigai/quic/clients"  # where an entitled certificate goes
/// trust_reload   = "live"               # or "start": the door reads trust_dir only at start
/// ```
///
/// Without the table nothing is applied. With it, `grants`, `controller`, `controller_key` and
/// `trust_dir` are required, because each names something the host would otherwise have to
/// guess: the layer it trusts, who alone may say on it, the key that decides, and the directory
/// the door trusts certificates from.
///
/// **Only the controller says on the grants layer**, held three ways: the host refuses to open
/// when a manifest grants `say` on it to anyone else, refuses an entitlement that grants more
/// than `read` or `feed` on it, and refuses a `say` on it from any other principal. A node
/// reads its own entitlement there without verifying the signature, so this is what it relies
/// on.
#[derive(Clone, Debug)]
pub struct OnboardConfig {
    /// The channel layer whose entries are entitlements.
    pub grants: String,
    /// The one participant who may say on it, by IRI.
    pub controller: String,
    /// The controller's public key, as the SPKI PEM the file holds.
    pub controller_key: String,
    /// The directory an entitled certificate is written to (`{fingerprint}.crt`). Relative
    /// paths are resolved against the config directory.
    pub trust_dir: PathBuf,
    /// When the door reads `trust_dir`.
    pub trust_reload: TrustReload,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntriesToml {
    max_bytes: Option<toml::Value>,
}

/// The byte budget of every entries answer on this host, from the `[entries]` table of
/// [`HOST_FILE`] (ledger #4749):
///
/// ```toml
/// # layers.toml
/// [entries]
/// max_bytes = "64KiB"   # or 65536; "512B", "KiB" and "MiB" units, at most 16MiB
/// ```
///
/// Absent (the file, the table or the key), there is no budget: answers are bounded by count
/// only, exactly as before this key existed. It is off by default because readers built before
/// it page forward until a page is shorter than `limit=` and then stop, so a page cut short by
/// bytes would look to them like the end of the layer. A later release turns a default on.
/// When set, it must be at least the largest `entry_max` of any layer plus
/// [`ENTRY_STORED_OVERHEAD`], so an entry sent at `entry_max` fits once stored; a smaller one is
/// refused here, naming the values. `say` also refuses an entry whose stored form would pass
/// the budget (content relying on its own prefixes can grow more), so every entry this host
/// accepts fits in one answer. It bounds
/// `entries`, `graph:{slug}` and `entry-metadata` on top of their count (`limit=` or `last=`):
/// it counts each entry's own Turtle document, an answer ends at the last whole entry that
/// fits and says where to continue (`layers:continueAfter`), and an entry larger than the
/// whole budget (stored under an older, larger `entry_max`) is refused as `OverBudget` with
/// its size, never cut.
pub fn load_entries_budget(
    dir: &Path,
    layers: &BTreeMap<String, LayerDef>,
) -> Result<Option<usize>, ConfigError> {
    let path = dir.join(HOST_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return err(format!("read {}: {e}", path.display())),
    };
    let at = path.display();
    let parsed: HostToml = toml::from_str(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let Some(value) = parsed.entries.and_then(|entries| entries.max_bytes) else {
        return Ok(None);
    };
    let max_bytes = parse_size_within(&value, MAX_ENTRIES_MAX_BYTES)
        .map_err(|e| ConfigError(format!("{at}: `entries.max_bytes` {e}")))?;
    if let Some(def) = layers.values().max_by_key(|d| d.entry_max) {
        let needed = def.entry_max + ENTRY_STORED_OVERHEAD;
        if max_bytes < needed {
            return err(format!(
                "{at}: `entries.max_bytes` is {max_bytes} bytes, less than the entry_max of \
                 layer `{}`, {} bytes, plus the {ENTRY_STORED_OVERHEAD} bytes the host adds when \
                 it stores an entry, so an entry this host accepts could not fit in one answer; \
                 raise max_bytes to at least {needed} or lower that layer's entry_max",
                def.name, def.entry_max
            ));
        }
    }
    Ok(Some(max_bytes))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatchToml {
    budget_ms: Option<u64>,
    max_overdue: Option<usize>,
}

/// The time budget every `rd match=` on this host runs within, from the `[match]` table of
/// [`HOST_FILE`] (ledger #1362):
///
/// ```toml
/// # layers.toml
/// [match]
/// budget_ms   = 2000   # how long one template may run before its caller gets OverBudget
/// max_overdue = 1      # how many may run on past that, host-wide, before rd match= refuses
/// ```
///
/// Absent (the file, the table or a key), each is ikigai-store's default: a 5 s budget, and
/// a quarter of this machine's cores overdue (at least one). The host builds ONE
/// [`EvaluationBudget`](ikigai_store::budget::EvaluationBudget) from this and hands it to
/// every tuplespace layer, so `max_overdue` caps the cores the templates of ALL its layers
/// can hold, not each layer's.
///
/// A template is evaluated under the host's own authority, never the caller's, so a
/// `urn:cap:store:budget:<ms>` grant a participant holds does not raise it: `budget_ms` is
/// what every caller gets. Zero for either is refused (no template could run, or none could
/// be abandoned), never rounded up.
pub fn load_match_budget(dir: &Path) -> Result<TimeBudget, ConfigError> {
    let path = dir.join(HOST_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(TimeBudget::default()),
        Err(e) => return err(format!("read {}: {e}", path.display())),
    };
    let at = path.display();
    let parsed: HostToml = toml::from_str(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let Some(matching) = parsed.matching else {
        return Ok(TimeBudget::default());
    };
    let mut budget = TimeBudget::default();
    match matching.budget_ms {
        Some(0) => {
            return err(format!(
                "{at}: `match.budget_ms` is 0, so no template could ever answer; give a \
                 positive number of milliseconds, or leave it out for the default"
            ))
        }
        Some(ms) => {
            budget = TimeBudget::new(std::time::Duration::from_millis(ms))
                .with_max_overdue(budget.max_overdue())
        }
        None => {}
    }
    match matching.max_overdue {
        Some(0) => {
            return err(format!(
                "{at}: `match.max_overdue` is 0; the least is 1 (one template still running \
                 after its caller was answered refuses the next until it ends)"
            ))
        }
        Some(n) => budget = budget.with_max_overdue(n),
        None => {}
    }
    Ok(budget)
}

/// The `[onboard]` table of [`HOST_FILE`] under `dir`, checked against `layers`: `None` when
/// there is no such table. See [`OnboardConfig`].
pub fn load_onboard(
    dir: &Path,
    layers: &BTreeMap<String, LayerDef>,
) -> Result<Option<OnboardConfig>, ConfigError> {
    let path = dir.join(HOST_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return err(format!("read {}: {e}", path.display())),
    };
    let at = path.display();
    let parsed: HostToml = toml::from_str(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let Some(onboard) = parsed.onboard else {
        return Ok(None);
    };
    let required = |value: Option<String>, key: &str, what: &str| {
        value
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| ConfigError(format!("{at}: `onboard.{key}` is required: {what}")))
    };
    let grants = required(
        onboard.grants,
        "grants",
        "the channel layer whose entries are entitlements",
    )?;
    match layers.get(&grants) {
        Some(def) if def.model == Model::Channel && !def.lobby => {}
        Some(_) => {
            return err(format!(
                "{at}: `onboard.grants` names `{grants}`, which is not a channel (or is a \
                 lobby): an entitlement is an entry the controller says"
            ))
        }
        None => {
            return err(format!(
                "{at}: `onboard.grants` names `{grants}`, which no definition defines"
            ))
        }
    }
    let controller = required(
        onboard.controller,
        "controller",
        "the one participant who may say on the grants layer (a manifest key: `brian`, or an IRI)",
    )?;
    let controller = Participant::from_manifest_key(&controller)
        .map_err(|e| ConfigError(format!("{at}: `onboard.controller`: {e}")))?
        .iri()
        .to_string();
    let key_file = required(
        onboard.controller_key,
        "controller_key",
        "the file (beside layers.toml) holding the controller's Ed25519 public key, SPKI PEM",
    )?;
    if !is_plain_file_name(&key_file) {
        return err(format!(
            "{at}: `onboard.controller_key` is `{key_file}`; it names a file beside \
             layers.toml, not a path"
        ));
    }
    let controller_key = read(&dir.join(&key_file))?;
    crate::onboard::check_public_key_pem(&controller_key)
        .map_err(|e| ConfigError(format!("{at}: `onboard.controller_key` `{key_file}`: {e}")))?;
    let trust_dir = required(
        onboard.trust_dir,
        "trust_dir",
        "the directory the door trusts client certificates from",
    )?;
    let trust_dir = dir.join(trust_dir);
    let trust_reload = match onboard.trust_reload.as_deref() {
        None | Some("live") => TrustReload::Live,
        Some("start") => TrustReload::Start,
        Some(other) => {
            return err(format!(
                "{at}: `onboard.trust_reload` is `{other}`; it is `live` (the door reads its \
                 trust list at every handshake) or `start` (only when it starts)"
            ))
        }
    };
    Ok(Some(OnboardConfig {
        grants,
        controller,
        controller_key,
        trust_dir,
        trust_reload,
    }))
}

/// Only the controller says entitlements: a manifest that grants `say` on `onboard.grants` to
/// anyone else is the operator's error. [`crate::Host::open`] refuses to open on it, and
/// `ikigai-layers onboard setup --check` reports it, both through this one check.
pub fn check_controller_says(
    onboard: &OnboardConfig,
    collabs: &BTreeMap<String, Manifest>,
) -> Result<(), ConfigError> {
    for manifest in collabs.values() {
        for mount in manifest.mounts.iter().filter(|m| m.layer == onboard.grants) {
            for (who, verbs) in &mount.grants {
                if verbs.contains("say") && who.iri() != onboard.controller {
                    return err(format!(
                        "collabs/{}.toml grants `say` on `{}` to {}, and only \
                         onboard.controller ({}) says entitlements",
                        manifest.name,
                        onboard.grants,
                        who.iri(),
                        onboard.controller
                    ));
                }
            }
        }
    }
    Ok(())
}

/// How long a joined identity stays without a read, by default (ledger #3290).
pub const DEFAULT_JOIN_IDLE_DAYS: u64 = 90;

/// The public join's options: the `[join]` table of [`HOST_FILE`] (ledger #3290).
///
/// ```toml
/// # layers.toml
/// [join]
/// host_key        = "/run/credentials/layers/join.pem" # the host's Ed25519 private key (PKCS8)
/// join_idle_days  = 90     # a joined identity lapses after this long without a read
/// per_certificate = 5      # requests an hour from one certificate
/// per_address     = 20     # requests an hour from one source address, where the door says it
/// ipv6_prefix     = 64     # how many leading bits of an IPv6 address count as one address
/// per_hour        = 120    # requests an hour from everyone together
/// max_joined      = 10000  # live joined identities the host holds
/// count_readers   = ["brian", "hub"] # participants who may read the join count
/// ```
///
/// Required when a layer says `join = "public"`, and refused when none does: a table with no
/// lobby to answer means an operator expected a join this host cannot make. `host_key` signs
/// every entitlement; give a path outside the configuration's git tree. A relative path is
/// resolved against the config directory. `count_readers` is read by the grants generator, not
/// here: [`load_count_readers`].
#[derive(Clone, Debug)]
pub struct JoinConfig {
    /// The join lobby's name.
    pub lobby: String,
    /// The host's private signing key, as the PEM the file holds.
    pub host_key: String,
    /// `join_idle_days`.
    pub idle_days: u64,
    /// Requests an hour from one certificate.
    pub per_certificate: usize,
    /// Requests an hour from one source address.
    pub per_address: usize,
    /// The leading bits of an IPv6 address that count as one address, 1 to 128.
    pub ipv6_prefix: u8,
    /// Requests an hour from everyone together.
    pub per_hour: usize,
    /// Live joined identities the host holds.
    pub max_joined: usize,
}

/// The `[join]` table of [`HOST_FILE`] under `dir`, checked against `layers`: `None` when no
/// layer says `join = "public"`. See [`JoinConfig`].
pub fn load_join(
    dir: &Path,
    layers: &BTreeMap<String, LayerDef>,
) -> Result<Option<JoinConfig>, ConfigError> {
    let lobbies: Vec<&str> = layers
        .values()
        .filter(|d| d.join)
        .map(|d| d.name.as_str())
        .collect();
    if lobbies.len() > 1 {
        return err(format!(
            "layers {} all say `join = \"public\"`, and a host has one join lobby",
            lobbies
                .iter()
                .map(|l| format!("`{l}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let path = dir.join(HOST_FILE);
    let at = path.display();
    let table = match std::fs::read_to_string(&path) {
        Ok(text) => {
            toml::from_str::<HostToml>(&text)
                .map_err(|e| ConfigError(format!("{at}: {e}")))?
                .join
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return err(format!("read {at}: {e}")),
    };
    let (lobby, table) = match (lobbies.first(), table) {
        (None, None) => return Ok(None),
        (None, Some(_)) => {
            return err(format!(
                "{at}: a `[join]` table, and no layer says `join = \"public\"`: nothing would \
                 answer a join"
            ))
        }
        (Some(lobby), None) => {
            return err(format!(
                "layer `{lobby}` says `join = \"public\"` and {at} has no `[join]` table: the \
                 host needs `join.host_key` to sign what it grants"
            ))
        }
        (Some(lobby), Some(table)) => (lobby.to_string(), table),
    };
    let key_file = table
        .host_key
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| {
            ConfigError(format!(
                "{at}: `join.host_key` is required: the file holding the host's Ed25519 private \
                 key (PKCS8 PEM), which signs every entitlement a join grants"
            ))
        })?;
    let host_key = read(&dir.join(&key_file))?;
    let positive = |key: &str, value: Option<usize>, default: usize| match value {
        Some(0) => err(format!(
            "{at}: `join.{key}` is 0, so no one could ever join; give a positive number, or \
             leave it out for the default"
        )),
        Some(n) => Ok(n),
        None => Ok(default),
    };
    let idle_days = positive(
        "join_idle_days",
        table.join_idle_days.map(|d| d as usize),
        DEFAULT_JOIN_IDLE_DAYS as usize,
    )? as u64;
    let ipv6_prefix = match table.ipv6_prefix {
        Some(bits @ 1..=128) => bits as u8,
        Some(bits) => {
            return err(format!(
                "{at}: `join.ipv6_prefix` is {bits}, and an IPv6 prefix here is 1 to 128 bits; \
                 give one in that range, or leave it out for the default of 64"
            ))
        }
        None => 64,
    };
    Ok(Some(JoinConfig {
        lobby,
        host_key,
        idle_days,
        per_certificate: positive("per_certificate", table.per_certificate, 5)?,
        per_address: positive("per_address", table.per_address, 20)?,
        ipv6_prefix,
        per_hour: positive("per_hour", table.per_hour, 120)?,
        max_joined: positive("max_joined", table.max_joined, 10_000)?,
    }))
}

/// `join.count_readers` in [`HOST_FILE`] under `dir`: the participants the operator names to
/// read the join count, `urn:layers:join:count` (ledger #3670). The grants generator gives
/// each of them `urn:cap:layers:read:join-count`, and nobody else holds it.
///
/// ```toml
/// # layers.toml
/// [join]
/// count_readers = ["brian", "hub"]   # as a manifest names a participant
/// ```
///
/// Absent, nobody is named, and no generated grant holds the capability. Refused, so nothing is
/// written: an entry that is no participant in `participants.ttl`, any entry naming a joined
/// identity (one with a record in `joined/identities/`, which never holds it), and the key on a
/// host where no layer says `join = "public"`, which has no count to read. Only this key is read
/// here; the rest of the table is [`load_join`]'s, when the host opens.
pub fn load_count_readers(
    dir: &Path,
    layers: &BTreeMap<String, LayerDef>,
    participants: &Participants,
) -> Result<BTreeSet<Participant>, ConfigError> {
    let path = dir.join(HOST_FILE);
    let at = path.display();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return err(format!("read {at}: {e}")),
    };
    let table: toml::Table =
        toml::from_str(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let Some(value) = table
        .get("join")
        .and_then(toml::Value::as_table)
        .and_then(|join| join.get("count_readers"))
    else {
        return Ok(BTreeSet::new());
    };
    let not_a_list = || {
        ConfigError(format!(
            "{at}: `join.count_readers` is a list of participant names, such as \
             count_readers = [\"brian\"]; nothing written"
        ))
    };
    let names: Vec<&str> = value
        .as_array()
        .ok_or_else(not_a_list)?
        .iter()
        .map(|v| v.as_str().ok_or_else(not_a_list))
        .collect::<Result<_, _>>()?;
    if !layers.values().any(|d| d.join) {
        return err(format!(
            "{at}: `join.count_readers`, and no layer says `join = \"public\"`: this host has no \
             join count to read; remove the key; nothing written"
        ));
    }
    let joined = dir
        .join(crate::onboard::join::JOINED_DIR)
        .join(crate::onboard::join::IDENTITIES);
    let mut readers = BTreeSet::new();
    for name in names {
        let participant = Participant::from_manifest_key(name).map_err(|e| {
            ConfigError(format!("{at}: `join.count_readers`: {e}; nothing written"))
        })?;
        if let Some(fp) = participant.fingerprint() {
            if joined.join(format!("{fp}.json")).exists() {
                return err(format!(
                    "{at}: `join.count_readers` names `{name}`, a joined identity, and a joined \
                     identity never reads the join count: name a participant from \
                     participants.ttl instead; nothing written"
                ));
            }
        }
        if !participants.names(participant.iri()) {
            return err(format!(
                "{at}: `join.count_readers` names `{name}`, which is no participant in \
                 participants.ttl: name a participant, or remove the entry; nothing written"
            ));
        }
        readers.insert(participant);
    }
    Ok(readers)
}

/// The file the host writes what its verified entitlements grant into (ledger #2009), beside
/// the manifests: the grants generator reads it as a second source of grants, so the operator
/// running `ikigai-layers grants` by hand derives exactly what the host's apply step derived.
/// Written whole by [`crate::onboard`], never by hand.
///
/// Each fingerprint it holds is one peer's view of a principal, this host's: treat it as
/// opaque, never assume another peer sees the same string, and never share the file with a
/// service in another sector (ledger #4556).
pub const ENTITLEMENTS_FILE: &str = "entitlements.toml";

/// One participant a verified entitlement grants, as [`ENTITLEMENTS_FILE`] records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entitled {
    /// Who.
    pub participant: Participant,
    /// Its certificate's fingerprint, folded.
    pub fingerprint: String,
    /// The entitlement entry it was applied from.
    pub entitlement: String,
    /// Each layer it may use, and the verbs.
    pub grants: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntitlementsToml {
    #[serde(default)]
    entitled: Vec<EntitledToml>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntitledToml {
    participant: String,
    fingerprint: String,
    entitlement: String,
    grants: Vec<String>,
}

/// Parse `urn:cap:layer:{verb}:{layer}` into (layer, verb).
///
/// ```
/// use ikigai_layers::config::parse_layer_cap;
///
/// assert_eq!(parse_layer_cap("urn:cap:layer:read:tasks"), Some(("tasks", "read")));
/// assert_eq!(parse_layer_cap("urn:cap:layer:read:Tasks"), None);
/// assert_eq!(parse_layer_cap("urn:cap:collab:read:edge"), None);
/// ```
pub fn parse_layer_cap(cap: &str) -> Option<(&str, &str)> {
    let rest = cap.strip_prefix("urn:cap:layer:")?;
    let (verb, layer) = rest.split_once(':')?;
    let known = matches!(
        verb,
        "read" | "read-metadata" | "feed" | "say" | "out" | "take"
    );
    (known && is_layer_name(layer)).then_some((layer, verb))
}

/// Check one entitled grant set against the layers and manifests: each layer defined, each
/// verb one its model has, and each layer mounted by some collaboration (a grant on a layer no
/// manifest mounts would belong to no collaboration; creating layers is ledger #2010), and `say`
/// on a feed only for one of its publishers.
pub fn check_entitled_grants(
    participant: &str,
    grants: &BTreeMap<String, BTreeSet<String>>,
    layers: &BTreeMap<String, LayerDef>,
    collabs: &BTreeMap<String, Manifest>,
) -> Result<(), String> {
    for (layer, verbs) in grants {
        let Some(def) = layers.get(layer) else {
            return Err(format!("layer `{layer}`, which no definition defines"));
        };
        if let Some(verb) = verbs
            .iter()
            .find(|v| !def.model.verbs().contains(&v.as_str()))
        {
            return Err(format!(
                "`{verb}` on `{layer}`, a {} layer, whose verbs are {}",
                def.model.as_str(),
                def.model.verbs().join(", ")
            ));
        }
        if feed_says(def, verbs).is_some_and(|p| !p.contains(participant)) {
            return Err(format!(
                "`say` on feed `{layer}`, and {participant} is no publisher of it"
            ));
        }
        if !collabs
            .values()
            .any(|m| m.mounts.iter().any(|mount| &mount.layer == layer))
        {
            return Err(format!(
                "layer `{layer}`, which no collaboration mounts (a grant belongs to a \
                 collaboration; creating layers is ledger #2010)"
            ));
        }
    }
    Ok(())
}

/// Read [`ENTITLEMENTS_FILE`] under `dir`, checked against the layers, the participants and
/// the manifests. Absent is empty.
pub fn load_entitled(
    dir: &Path,
    layers: &BTreeMap<String, LayerDef>,
    participants: &Participants,
    collabs: &BTreeMap<String, Manifest>,
) -> Result<Vec<Entitled>, ConfigError> {
    let path = dir.join(ENTITLEMENTS_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return err(format!("read {}: {e}", path.display())),
    };
    let at = path.display();
    let parsed: EntitlementsToml =
        toml::from_str(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let mut entitled = Vec::new();
    for item in parsed.entitled {
        let participant =
            Participant::parse(&item.participant).map_err(|e| ConfigError(format!("{at}: {e}")))?;
        if !participants.names(participant.iri()) {
            return err(format!(
                "{at}: {} is no participant in participants.ttl",
                participant.iri()
            ));
        }
        let fingerprint = crate::name::fold_fingerprint(&item.fingerprint).ok_or_else(|| {
            ConfigError(format!(
                "{at}: `{}` is not a SHA-256 fingerprint",
                item.fingerprint
            ))
        })?;
        let mut grants: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for cap in &item.grants {
            let (layer, verb) = parse_layer_cap(cap).ok_or_else(|| {
                ConfigError(format!(
                    "{at}: `{cap}` is not a layer grant (urn:cap:layer:{{verb}}:{{layer}})"
                ))
            })?;
            grants
                .entry(layer.to_string())
                .or_default()
                .insert(verb.to_string());
        }
        check_entitled_grants(participant.iri(), &grants, layers, collabs)
            .map_err(|e| ConfigError(format!("{at}: {} is granted {e}", participant.iri())))?;
        entitled.push(Entitled {
            participant,
            fingerprint,
            entitlement: item.entitlement,
            grants,
        });
    }
    Ok(entitled)
}

/// The administrative capability family (ledger #4307, `docs/design/runtime-layers.md`
/// section 4): administering a host, never taking part in a layer. No manifest grants one
/// ([`load_collabs`] refuses a manifest naming one); the generator gives each to exactly the
/// participants the `[admin]` table of [`HOST_FILE`] names ([`load_admins`]).
pub const ADMIN_CAP_PREFIX: &str = "urn:cap:layers:admin:";

/// Reads every configuration resource (`urn:layers:layer`, `urn:layers:shape`, …,
/// `urn:layers:grant`, `urn:layers:revision`), and no layer's entries.
pub const CAP_ADMIN_READ: &str = "urn:cap:layers:admin:read";

/// The keys of the `[admin]` table, each with the capability it gives.
pub const ADMIN_KEYS: &[(&str, &str)] = &[("read", CAP_ADMIN_READ)];

/// The `[admin]` table of [`HOST_FILE`] under `dir`: who administers this host, and with which
/// capabilities (ledger #4307). Each key names a capability ([`ADMIN_KEYS`]) and lists
/// participants as a manifest names them:
///
/// ```toml
/// # layers.toml
/// [admin]
/// read = ["brian"]   # urn:cap:layers:admin:read
/// ```
///
/// Absent, nobody administers, and no generated grant holds an `admin:` capability. Refused, so
/// nothing is written: a key that is not one of [`ADMIN_KEYS`], a value that is not a list of
/// names, an entry that is no participant in `participants.ttl`, and an entry naming a joined
/// identity, whose grant is written by the join alone.
pub fn load_admins(
    dir: &Path,
    participants: &Participants,
) -> Result<BTreeMap<Participant, BTreeSet<String>>, ConfigError> {
    let path = dir.join(HOST_FILE);
    let at = path.display();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return err(format!("read {at}: {e}")),
    };
    let table: toml::Table =
        toml::from_str(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let Some(admin) = table.get("admin") else {
        return Ok(BTreeMap::new());
    };
    let keys = ADMIN_KEYS
        .iter()
        .map(|(k, _)| format!("`{k}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let Some(admin) = admin.as_table() else {
        return err(format!(
            "{at}: `admin` is a table, [admin], whose keys are {keys}; nothing written"
        ));
    };
    let joined = dir
        .join(crate::onboard::join::JOINED_DIR)
        .join(crate::onboard::join::IDENTITIES);
    let mut admins: BTreeMap<Participant, BTreeSet<String>> = BTreeMap::new();
    for (key, value) in admin {
        let Some((_, cap)) = ADMIN_KEYS.iter().find(|(k, _)| k == key) else {
            return err(format!(
                "{at}: [admin] has no key `{key}`: its keys are {keys}; nothing written"
            ));
        };
        let not_a_list = || {
            ConfigError(format!(
                "{at}: `admin.{key}` is a list of participant names, such as {key} = \
                 [\"brian\"]; nothing written"
            ))
        };
        let names = value.as_array().ok_or_else(not_a_list)?;
        for name in names {
            let name = name.as_str().ok_or_else(not_a_list)?;
            let participant = Participant::from_manifest_key(name)
                .map_err(|e| ConfigError(format!("{at}: `admin.{key}`: {e}; nothing written")))?;
            if let Some(fp) = participant.fingerprint() {
                if joined.join(format!("{fp}.json")).exists() {
                    return err(format!(
                        "{at}: `admin.{key}` names `{name}`, a joined identity, and a joined \
                         identity never administers: name a participant from participants.ttl \
                         instead; nothing written"
                    ));
                }
            }
            if !participants.names(participant.iri()) {
                return err(format!(
                    "{at}: `admin.{key}` names `{name}`, which is no participant in \
                     participants.ttl: name a participant, or remove the entry; nothing written"
                ));
            }
            admins
                .entry(participant)
                .or_default()
                .insert((*cap).to_string());
        }
    }
    Ok(admins)
}

/// What a document a layer definition names is: its shapes, its context, or a feed's scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DocumentKind {
    /// Closed SHACL shapes (`shapes = "<file>"`), conventionally `<name>.shapes.ttl`.
    Shape,
    /// An egress context (`context = "<file>"`), conventionally `<name>.context.jsonld`.
    Context,
    /// A feed's concept scheme (`scheme = "<file>"`), conventionally `<name>.scheme.ttl`.
    Scheme,
}

impl DocumentKind {
    /// Every kind, in the order the revision reads them.
    pub const ALL: [DocumentKind; 3] = [
        DocumentKind::Shape,
        DocumentKind::Context,
        DocumentKind::Scheme,
    ];

    /// The definition key that names one, and the resource's type segment.
    pub fn key(self) -> &'static str {
        match self {
            DocumentKind::Shape => "shapes",
            DocumentKind::Context => "context",
            DocumentKind::Scheme => "scheme",
        }
    }

    /// The suffix a file of this kind conventionally carries after its name.
    pub fn suffix(self) -> &'static str {
        match self {
            DocumentKind::Shape => ".shapes.ttl",
            DocumentKind::Context => ".context.jsonld",
            DocumentKind::Scheme => ".scheme.ttl",
        }
    }

    /// The name a file of this kind is served under: the file name less the conventional
    /// suffix (`msg.shapes.ttl` is `msg`), or the whole file name when it carries none.
    pub fn name_of(self, file: &str) -> String {
        file.strip_suffix(self.suffix())
            .filter(|n| !n.is_empty())
            .unwrap_or(file)
            .to_string()
    }
}

/// One document in `layers/` that some layer definition names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// Shapes, context or scheme.
    pub kind: DocumentKind,
    /// The name it is served under ([`DocumentKind::name_of`]).
    pub name: String,
    /// Its file name in `layers/`.
    pub file: String,
    /// The layers whose definitions name it.
    pub layers: BTreeSet<String>,
}

/// Every document the layer definitions under `dir` name, by kind, then name. Read from the
/// files as they are now, without the open's checks, so the configuration resources show what
/// is on disk: a definition that does not parse names nothing here, and a name that is not a
/// plain file name in `layers/` is left out, since the host never reads it.
pub fn documents(dir: &Path) -> Result<Vec<Document>, ConfigError> {
    let mut found: BTreeMap<(DocumentKind, String), Document> = BTreeMap::new();
    for path in toml_files(&dir.join("layers"))? {
        let layer = stem(&path);
        let Ok(table) = read(&path)?.parse::<toml::Table>() else {
            continue;
        };
        for kind in DocumentKind::ALL {
            let Some(file) = table.get(kind.key()).and_then(toml::Value::as_str) else {
                continue;
            };
            if !is_plain_file_name(file) {
                continue;
            }
            found
                .entry((kind, file.to_string()))
                .or_insert_with(|| Document {
                    kind,
                    name: kind.name_of(file),
                    file: file.to_string(),
                    layers: BTreeSet::new(),
                })
                .layers
                .insert(layer.clone());
        }
    }
    let mut documents: Vec<Document> = found.into_values().collect();
    documents.sort_by(|a, b| (a.kind, &a.name, &a.file).cmp(&(b.kind, &b.name, &b.file)));
    Ok(documents)
}

/// The files the configuration under `dir` reads, relative to it, in the fixed order the
/// revision digests them: [`HOST_FILE`], every `layers/*.toml`, every document they name
/// ([`documents`]: shapes, then contexts, then schemes), `participants.ttl`, every
/// `collabs/*.toml`, `enrollment.toml` and [`ENTITLEMENTS_FILE`]. A file that may be absent is
/// listed whether or not it exists.
pub fn read_files(dir: &Path) -> Result<Vec<String>, ConfigError> {
    let relative = |sub: &str, path: &Path| {
        format!(
            "{sub}/{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        )
    };
    let mut files = vec![HOST_FILE.to_string()];
    for path in toml_files(&dir.join("layers"))? {
        files.push(relative("layers", &path));
    }
    let mut named = BTreeSet::new();
    for doc in documents(dir)? {
        if named.insert(doc.file.clone()) {
            files.push(format!("layers/{}", doc.file));
        }
    }
    files.push("participants.ttl".to_string());
    for path in toml_files(&dir.join("collabs"))? {
        files.push(relative("collabs", &path));
    }
    files.push("enrollment.toml".to_string());
    files.push(ENTITLEMENTS_FILE.to_string());
    Ok(files)
}

/// The configuration's revision (ledger #4307): a SHA-256 over the files it reads
/// ([`read_files`]), in their fixed order, each as its path, whether it exists, its length and
/// its bytes, as lowercase hex. So it changes when any of those files changes, appears or goes,
/// and not otherwise: a file the configuration does not read changes nothing.
pub fn revision(dir: &Path) -> Result<String, ConfigError> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for file in read_files(dir)? {
        let path = dir.join(&file);
        digest.update(file.as_bytes());
        digest.update([0]);
        match std::fs::read(&path) {
            Ok(bytes) => {
                digest.update(b"present\0");
                digest.update((bytes.len() as u64).to_be_bytes());
                digest.update(&bytes);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => digest.update(b"absent\0"),
            Err(e) => return err(format!("read {}: {e}", path.display())),
        }
    }
    Ok(digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Everything in one directory, checked.
#[derive(Clone, Debug)]
pub struct Config {
    /// The directory it was read from.
    pub dir: PathBuf,
    /// The layers, by name.
    pub layers: BTreeMap<String, LayerDef>,
    /// The participants graph.
    pub participants: Participants,
    /// The collaborations, by name.
    pub collabs: BTreeMap<String, Manifest>,
    /// What verified entitlements grant ([`ENTITLEMENTS_FILE`]), beside the manifests.
    pub entitled: Vec<Entitled>,
    /// Who may read the join count: `join.count_readers` ([`load_count_readers`]).
    pub count_readers: BTreeSet<Participant>,
    /// Who administers the host, and with which capabilities: the `[admin]` table
    /// ([`load_admins`]).
    pub admins: BTreeMap<Participant, BTreeSet<String>>,
}

impl Config {
    /// Read and check the whole configuration under `dir`.
    pub fn load(dir: impl AsRef<Path>) -> Result<Config, ConfigError> {
        let dir = dir.as_ref().to_path_buf();
        let layers = load_layers(&dir)?;
        let participants = load_participants(&dir)?;
        check_publishers(&layers, &participants)?;
        let collabs = load_collabs(&dir, &layers, &participants)?;
        let entitled = load_entitled(&dir, &layers, &participants, &collabs)?;
        let count_readers = load_count_readers(&dir, &layers, &participants)?;
        let admins = load_admins(&dir, &participants)?;
        Ok(Config {
            dir,
            layers,
            participants,
            collabs,
            entitled,
            count_readers,
            admins,
        })
    }
}
