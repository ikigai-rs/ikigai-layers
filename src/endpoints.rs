//! The doors: one endpoint per layer per action, each declaring its layer's EXACT
//! capability, plus the host-wide reads.
//!
//! ```text
//! urn:layer:{layer}                Source  layer-{layer}-definition  urn:cap:layer:read:{layer}
//! urn:layer:{layer}:shapes         Source  layer-{layer}-shapes      urn:cap:layer:read:{layer}
//! urn:layer:{layer}:context        Source  layer-{layer}-context     urn:cap:layer:read:{layer}
//! urn:layer:{layer}:feed           Source  layer-{layer}-feed        urn:cap:layer:feed:{layer}
//! urn:layer:{layer}:say            Sink    layer-{layer}-say         urn:cap:layer:say:{layer}
//! urn:layer:{layer}:entries        Source  layer-{layer}-entries     urn:cap:layer:read:{layer}
//! urn:layer:{layer}:entry-metadata Source layer-{layer}-entry-metadata urn:cap:layer:read-metadata:{layer}
//! urn:layer:{layer}:entry:{id}     Source  layer-{layer}-entry       urn:cap:layer:read:{layer}
//! urn:layer:{layer}:graph:{slug}   Source  layer-{layer}-graph       urn:cap:layer:read:{layer}
//! urn:layer:{layer}:latest         Source  layer-{layer}-latest      urn:cap:layer:read:{layer}
//! urn:layer:{layer}:graph          Source  layer-{layer}-feed-graph  urn:cap:layer:read:{layer}  (feed)
//! urn:layer:{layer}:scheme         Source  layer-{layer}-scheme      urn:cap:layer:read:{layer}  (feed)
//! urn:layer:{layer}:tuples         Sink    layer-{layer}-tuples      urn:cap:layer:out:{layer}   (out)
//!                                  Source                            urn:cap:layer:read:{layer}  (rd)
//!                                  Delete                            urn:cap:layer:take:{layer}  (take)
//! urn:layer:{layer}:receipt:{id}   Source  layer-{layer}-receipt     urn:cap:layer:read:{layer}
//! urn:layers:feed                  Source  layers-feed               urn:cap:layer:feed:*  (+ exact per layer)
//! urn:layers:participants          Source  layers-participants       urn:cap:layers:read:participants
//! urn:layers:join:count            Source  layers-join-count         urn:cap:layers:read:join-count  (a host with a join)
//! urn:layers:me                    Source  layers-me                 urn:cap:collab:read:*  (any participant grant)
//! urn:layers:participant:name:{name} Exists layers-participant-name urn:cap:layer:say:{grants}  (a host with [onboard])
//!                                  Source  (the participant atom)    urn:cap:layers:admin:read
//! urn:layers:layer, :shape, … (admin) Source layers-admin-*          urn:cap:layers:admin:read  (see [`admin`])
//! urn:collab:{name}                Source  collab                    urn:cap:collab:read:* (+ exact per manifest)
//! urn:collab:{name}:participants   Source  collab-participants       urn:cap:collab:read:* (+ exact per manifest)
//! ```
//!
//! A channel layer binds `say`, `entries`, `entry-metadata`, `entry`, `graph` and `latest`; a tuplespace layer
//! binds `tuples` and `receipt`; every layer binds its definition, shapes, context and feed.
//! Each declares its JSON face in its `as` argument ([`crate::json`]): `application/ld+json`
//! for a graph, `application/json` for a list or a write's answer.
//!
//! **Why exact, and why per layer.** Core's selection matches a declared scope EXACTLY
//! unless it ends in `*`, and then it prefix-tests what is held after stripping the `*`
//! (`cap_satisfies`). So `urn:cap:layer:say:talk` is satisfied by that token alone (or root):
//! not by `urn:cap:layer:say:talk-bobby`, and not by a held `urn:cap:layer:say:*` either,
//! which is held as a literal string and allows only itself. Binding one endpoint per
//! layer is what lets each declare its own exact token, so the manifold under a
//! participant's grant, and the MCP tool list projected from it, is exactly the layers it
//! holds. The host-wide reads that span names (`urn:layers:feed`, `urn:collab:{name}` and
//! `urn:collab:{name}:participants`) must declare the family and check the exact token
//! inside; they offer themselves to anyone holding some grant of the family, and refuse the
//! rest by name.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ikigai_core::idempotency::{IdempotencyKey, Replay, ReplayScope, IDEMPOTENCY_KEY_ARG};
use ikigai_core::{
    ActionSpec, ArgRef, ArgSpec, Description, Endpoint, EndpointSpace, Error, Exact, Expiry,
    InputGroup, Invocation, Iri, ReprType, Representation, Request, Result, UriTemplate, Verb,
};
use oxrdf::{Literal, Triple};

use crate::channel::{self, entry_prefix};
use crate::config::{ConfigError, LayerDef, Manifest, Model, Participants};
use crate::feed::{self, Event, MAX_WAIT_SECS};
use crate::feeds;
use crate::host::{Host, LayerState};
use crate::id;
use crate::name::{collab_cap, collab_iri, endpoint_id, layer_cap, layer_iri, Participant};
use crate::onboard;
use crate::rdf::{self, node};
use crate::time::xsd_date_time;
use crate::tuplespace::{self, Lease, LeaseState, Lookup, Receipt, TupleMeta};

pub mod admin;

pub use crate::config::CAP_ADMIN_READ;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const TURTLE: &str = "text/turtle";
const JSON: &str = "application/json";
const JSON_LD: &str = "application/ld+json";
const TEXT: &str = "text/plain";
const ATOM: &str = feeds::ATOM;
const SPARQL_JSON: &str = "application/sparql-results+json";
const SPARQL_XML: &str = "application/sparql-results+xml";

/// ikigai-shacl's validator, by its resource name. **Admission no longer composes it**
/// (since 0.2.1): the host links the validator and calls it itself, so a door binds the
/// layer space ALONE and offers participants no validator (ledger #1266). Kept for hosts
/// that name it, e.g. to check that a door they built does NOT bind it.
pub const VALIDATE: &str = "urn:shacl:validate";

/// The capability that reads the WHOLE participants graph, `urn:layers:participants`. Not
/// generated for anyone: who takes part in OTHER collaborations is not a participant's
/// business (isolation), so this is the operator's (root's). A participant reads its own
/// collaborations' participants at `urn:collab:{name}:participants`, under the
/// `urn:cap:collab:read:{name}` every generated grant already carries (ledger #1282).
pub const CAP_PARTICIPANTS: &str = "urn:cap:layers:read:participants";

/// `urn:layers:join:count`: the operator's aggregate count of joined readers (ledger #3309).
pub const JOIN_COUNT: &str = "urn:layers:join:count";

/// The capability that reads [`JOIN_COUNT`]. Generated only for the participants the operator
/// names in `join.count_readers` ([`crate::config::load_count_readers`], ledger #3670), and a
/// joined identity holds read and feed on public layers only, so it is the operator's to give:
/// the feeds carry no reader counts.
pub const CAP_JOIN_COUNT: &str = "urn:cap:layers:read:join-count";

/// `urn:layers:me`: who the door says the caller is.
pub const ME: &str = "urn:layers:me";

/// `urn:layers:participant:name:{name}`: whether a participant name is in use, for the
/// onboarding controller (ledger #3316), answered `true` or `false` to an `Exists`. Bound only
/// on a host with `[onboard]`, under the grants layer's `say`, the controller's.
pub const PARTICIPANT_NAME: &str = "urn:layers:participant:name:{name}";

/// The family `urn:layers:feed` declares (and then checks exactly, per layer).
pub const CAP_FEED_FAMILY: &str = "urn:cap:layer:feed:*";

/// The family `urn:collab:{name}` declares (and then checks exactly, per manifest).
pub const CAP_COLLAB_FAMILY: &str = "urn:cap:collab:read:*";

/// The most entries one `entries`, `entry-metadata` or `graph:{slug}` read answers by default, and the most
/// it may ask for. A reader pages with `after=` (the last `ik:seq` it received).
pub const DEFAULT_LIMIT: u64 = 100;
/// See [`DEFAULT_LIMIT`]: a larger `limit=` is refused, never quietly lowered.
pub const MAX_LIMIT: u64 = 1000;

/// Bind every layer of `host`, and the host-wide reads, into one space.
///
/// The space is HOST-named: what it answers is the configuration and state it was handed,
/// so it claims no name of its own, and a host that binds it names it (core's
/// `SPACE-NAME` rule, ledger #987).
pub fn space(host: &Arc<Host>) -> EndpointSpace {
    let template = |t: String| UriTemplate::parse(t).expect("layer names are template-safe");
    let mut space = EndpointSpace::new();
    for (name, state) in host.layers() {
        let base = layer_iri(name);
        for action in Action::of(&state.def) {
            let endpoint = LayerEndpoint {
                host: HostRef::Door(Arc::clone(host)),
                state: Arc::clone(state),
                action,
            };
            space = match action.binding() {
                None => space.bind(Exact::new(action.iri(&base)), endpoint),
                Some(_) => space.bind(template(action.iri(&base)), endpoint),
            };
        }
    }
    for (name, state) in host.layers() {
        space = space.bind(
            Exact::new(changed_thread_of(name)),
            Changed {
                layer: name.to_string(),
                tuplespace: state.def.model == Model::Tuplespace,
            },
        );
    }
    if let Some(config) = host.onboard_config() {
        space = space.bind(
            Exact::new(onboard::STATUS),
            StatusEndpoint {
                host: Arc::clone(host),
                cap: layer_cap("say", &config.grants),
            },
        );
    }
    space = space.bind(
        template(PARTICIPANT_NAME.into()),
        ParticipantName {
            host: Arc::clone(host),
            cap: host
                .onboard_config()
                .map(|config| layer_cap("say", &config.grants)),
        },
    );
    for resource in admin::Admin::all() {
        let iri = resource.iri();
        let endpoint = admin::AdminEndpoint::new(host, resource);
        space = if iri.contains('{') {
            space.bind(template(iri), endpoint)
        } else {
            space.bind(Exact::new(iri), endpoint)
        };
    }
    if host.join().is_some() {
        space = space.bind(
            Exact::new(JOIN_COUNT),
            JoinCount {
                host: Arc::clone(host),
            },
        );
    }
    space
        .bind(
            Exact::new("urn:layers:feed"),
            MultiFeed {
                host: Arc::clone(host),
            },
        )
        .bind(
            Exact::new("urn:layers:participants"),
            ParticipantsEndpoint {
                host: Arc::clone(host),
            },
        )
        .bind(
            Exact::new(ME),
            MeEndpoint {
                host: Arc::clone(host),
            },
        )
        // Before `urn:collab:{name}`: the first binding that matches wins, and a final
        // `{name}` captures the rest of the IRI, `bobby:participants` included.
        .bind(
            template("urn:collab:{name}:participants".into()),
            CollabParticipants {
                host: Arc::clone(host),
            },
        )
        .bind(
            template("urn:collab:{name}".into()),
            CollabEndpoint {
                host: Arc::clone(host),
            },
        )
}

fn host_error(e: ConfigError) -> Error {
    Error::Endpoint(e.to_string())
}

fn xsd(local: &str) -> String {
    format!("{XSD}{local}")
}

fn optional_str<'a>(inv: &'a Invocation<'_>, name: &str) -> Result<Option<&'a str>> {
    match inv.request.args.get(name) {
        None => Ok(None),
        Some(_) => inv.inline_str(name).map(Some),
    }
}

fn optional_u64(inv: &Invocation<'_>, name: &str) -> Result<Option<u64>> {
    match optional_str(inv, name)? {
        None => Ok(None),
        Some(text) => text
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| Error::InvalidArgument {
                name: name.into(),
                detail: format!("`{text}` is not a non-negative integer"),
            }),
    }
}

fn wait_of(inv: &Invocation<'_>) -> Result<Duration> {
    let wait = optional_u64(inv, "wait")?.unwrap_or(0);
    if wait > MAX_WAIT_SECS {
        return Err(Error::InvalidArgument {
            name: "wait".into(),
            detail: format!("{wait} seconds is over the bound of {MAX_WAIT_SECS}"),
        });
    }
    Ok(Duration::from_secs(wait))
}

fn face<'a>(inv: &'a Invocation<'_>, faces: &[&'a str]) -> Result<&'a str> {
    match optional_str(inv, "as")? {
        None => Ok(faces[0]),
        Some(asked) => {
            faces
                .iter()
                .copied()
                .find(|f| *f == asked)
                .ok_or_else(|| Error::InvalidArgument {
                    name: "as".into(),
                    detail: format!("`{asked}` is not one of {}", faces.join(", ")),
                })
        }
    }
}

fn as_spec(faces: &[&str]) -> ArgSpec {
    ArgSpec::new("as")
        .summary("the representation to answer with")
        .class(xsd("string"))
        .one_of(faces.iter().copied())
        .default_value(faces[0])
}

fn after_spec(summary: &str) -> ArgSpec {
    ArgSpec::new("after")
        .summary(summary)
        .class(xsd("nonNegativeInteger"))
}

fn epoch_spec() -> ArgSpec {
    ArgSpec::new("epoch")
        .summary(
            "the feed epoch the cursor came from, as a JSON face named it: a cursor from another \
             epoch (a restored door, or another host) is refused as Conflict, so resynchronize \
             from 0; without it only the head is checked",
        )
        .class(xsd("string"))
        .optional()
}

/// The reader's `epoch=`, when it names one, checked against the host's (ledger #4114). A
/// cursor from another epoch is refused as `Conflict` before anything else about it, since
/// none of its numbers mean anything here.
fn check_epoch(inv: &Invocation<'_>, host: &Host, about: &str) -> Result<()> {
    let Some(epoch) = optional_str(inv, "epoch")? else {
        return Ok(());
    };
    feed::check_epoch(epoch).map_err(|detail| Error::InvalidArgument {
        name: "epoch".into(),
        detail: format!("`{epoch}`: {detail}"),
    })?;
    if epoch == host.epoch() {
        return Ok(());
    }
    Err(Error::Conflict(format!(
        "the cursor on {about} is from feed epoch {epoch}, and this host's feed is epoch {}: this \
         host's feed is not the one the cursor came from (restored, or another host); \
         resynchronize from 0 with epoch={}",
        host.epoch(),
        host.epoch()
    )))
}

fn wait_spec() -> ArgSpec {
    ArgSpec::new("wait")
        .summary(format!(
            "seconds to wait for an event when there is none yet, at most {MAX_WAIT_SECS} (a \
             long poll: no follower needs to poll)"
        ))
        .class(xsd("nonNegativeInteger"))
        .default_value("0")
}

fn lease_spec(max: Duration) -> ArgSpec {
    ArgSpec::new("lease")
        .summary(format!(
            "how long the take holds before it lapses: a whole number of seconds, minutes, \
             hours or days (90s, 15m, 2h, 1d), at most {}",
            lease_words(max)
        ))
        .class(xsd("string"))
}

fn last_spec() -> ArgSpec {
    ArgSpec::new("last")
        .summary(format!(
            "answer the newest this many entries instead, still in feed order, 1 to \
             {MAX_LIMIT}; not with after= or limit="
        ))
        .class(xsd("positiveInteger"))
        .example("20")
        .optional()
}

/// `after=` and `limit=`, checked: the forward page every list takes.
fn forward_page(inv: &Invocation<'_>) -> Result<(u64, u64)> {
    let after = optional_u64(inv, "after")?.unwrap_or(0);
    let limit = optional_u64(inv, "limit")?.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return Err(Error::InvalidArgument {
            name: "limit".into(),
            detail: format!("{limit} is outside 1..={MAX_LIMIT}; page with after="),
        });
    }
    Ok((after, limit))
}

/// Which entries a list answers, before the byte budget (ledger #4749).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Window {
    /// `after=` (default 0) and `limit=`: the first `limit` entries after `after`.
    After { after: u64, limit: u64 },
    /// `last=`: the newest this many, in feed order.
    Last(u64),
    /// `order=desc`, `before=` (default: past the newest) and `limit=`: the newest `limit`
    /// entries before `before`, newest first (ledger #4741).
    Before { before: Option<u64>, limit: u64 },
}

impl Window {
    /// The window's entries of `entries`, which are in feed order and already filtered.
    fn select<'a>(
        self,
        entries: impl DoubleEndedIterator<Item = &'a channel::EntryMeta>,
    ) -> Vec<&'a channel::EntryMeta> {
        match self {
            Window::Before { before, limit } => entries
                .rev()
                .filter(|m| before.is_none_or(|b| m.seq < b))
                .take(limit as usize)
                .collect(),
            Window::After { after, limit } => entries
                .filter(|m| m.seq > after)
                .take(limit as usize)
                .collect(),
            Window::Last(n) => {
                let n = n as usize;
                let mut newest = std::collections::VecDeque::with_capacity(n);
                for meta in entries {
                    if newest.len() == n {
                        newest.pop_front();
                    }
                    newest.push_back(meta);
                }
                newest.into()
            }
        }
    }

    /// The argument a reader continues with when the budget ends an answer early: `before=`
    /// on a newest-first page, `after=` otherwise.
    fn cursor(self) -> &'static str {
        match self {
            Window::Before { .. } => "before",
            Window::After { .. } | Window::Last(_) => "after",
        }
    }

    /// The predicate that carries that cursor in the answer.
    fn cursor_predicate(self) -> String {
        match self {
            Window::Before { .. } => rdf::layers_continue_before(),
            Window::After { .. } | Window::Last(_) => rdf::layers_continue_after(),
        }
    }

    /// The window's arguments, in one form, for a shared read's normalized request: only
    /// those that differ from the defaults.
    fn args(self) -> Vec<(&'static str, String)> {
        let mut args = Vec::new();
        match self {
            Window::After { after, limit } => {
                if after != 0 {
                    args.push(("after", after.to_string()));
                }
                if limit != DEFAULT_LIMIT {
                    args.push(("limit", limit.to_string()));
                }
            }
            Window::Last(n) => args.push(("last", n.to_string())),
            Window::Before { before, limit } => {
                args.push(("order", "desc".to_string()));
                if let Some(before) = before {
                    args.push(("before", before.to_string()));
                }
                if limit != DEFAULT_LIMIT {
                    args.push(("limit", limit.to_string()));
                }
            }
        }
        args
    }
}

/// `after=`, `limit=` and `last=`, checked. `last=` stands alone: with `after=` or `limit=`
/// it is refused, naming both, rather than one quietly winning.
fn page_of(inv: &Invocation<'_>) -> Result<Window> {
    let before = optional_u64(inv, "before")?;
    match optional_str(inv, "order")?.unwrap_or("asc") {
        "asc" => {
            if before.is_some() {
                return Err(Error::InvalidArgument {
                    name: "before".into(),
                    detail: "before= pages newest first: give it with order=desc, or page \
                             forward with after="
                        .into(),
                });
            }
        }
        "desc" => {
            for other in ["after", "last"] {
                if inv.request.args.contains_key(other) {
                    return Err(Error::InvalidArgument {
                        name: "order".into(),
                        detail: format!(
                            "order=desc and {other}= are both given: order=desc answers the \
                             newest entries first, before= a sequence number with limit=; \
                             {other}= reads in feed order; give one or the other"
                        ),
                    });
                }
            }
            if before == Some(0) {
                // Nothing is below the first ik:seq: an empty page would read as "the layer
                // is empty", so it is refused, as limit=0 is.
                return Err(Error::InvalidArgument {
                    name: "before".into(),
                    detail: "0 is below every ik:seq, the first of which is 1: give before= a \
                             sequence number of 1 or more, or leave it out to start from the \
                             newest"
                        .into(),
                });
            }
            let limit = optional_u64(inv, "limit")?.unwrap_or(DEFAULT_LIMIT);
            if limit == 0 || limit > MAX_LIMIT {
                return Err(Error::InvalidArgument {
                    name: "limit".into(),
                    detail: format!("{limit} is outside 1..={MAX_LIMIT}; page with before="),
                });
            }
            return Ok(Window::Before { before, limit });
        }
        other => {
            return Err(Error::InvalidArgument {
                name: "order".into(),
                detail: format!("`{other}` is not one of asc, desc"),
            })
        }
    }
    let Some(last) = optional_u64(inv, "last")? else {
        let (after, limit) = forward_page(inv)?;
        return Ok(Window::After { after, limit });
    };
    for other in ["after", "limit"] {
        if inv.request.args.contains_key(other) {
            return Err(Error::InvalidArgument {
                name: "last".into(),
                detail: format!(
                    "last= and {other}= are both given: last= answers the newest entries and \
                     after= with limit= pages forward from a sequence number; give one or the \
                     other"
                ),
            });
        }
    }
    if last == 0 || last > MAX_LIMIT {
        return Err(Error::InvalidArgument {
            name: "last".into(),
            detail: format!("{last} is outside 1..={MAX_LIMIT}"),
        });
    }
    Ok(Window::Last(last))
}

/// The whole entries of a page that fit the host's byte budget, in order, each as rendered.
struct Fitted<T> {
    kept: Vec<(u64, T)>,
    /// When the budget ended the page early: the last kept entry's `ik:seq`, the `after=` to
    /// continue from.
    continue_after: Option<u64>,
}

/// Keep `page`'s entries while their rendered sizes fit `budget` bytes (ledger #4749). Never
/// cuts an entry: the answer ends before the first one that does not fit, and says where to
/// continue. A first entry larger than the whole budget is refused as `OverBudget` with its
/// size, since no answer could hold it.
fn fit<T>(
    layer: &str,
    cursor: &str,
    page: &[&channel::EntryMeta],
    budget: usize,
    mut render: impl FnMut(&channel::EntryMeta) -> Result<T>,
    size: impl Fn(&T) -> usize,
) -> Result<Fitted<T>> {
    let mut used = 0usize;
    let mut kept: Vec<(u64, T)> = Vec::with_capacity(page.len());
    for meta in page {
        let rendered = render(meta)?;
        let bytes = size(&rendered);
        if used.saturating_add(bytes) > budget {
            return match kept.last() {
                Some(&(seq, _)) => Ok(Fitted {
                    kept,
                    continue_after: Some(seq),
                }),
                None => Err(Error::OverBudget {
                    detail: format!(
                        "entry <{}> (ik:seq {}) of layer `{layer}` is {bytes} bytes, more than \
                         this host's entries budget of {budget} bytes, so no entries answer can \
                         hold it whole: read it alone at <{}>, then continue with {cursor}={}",
                        meta.iri, meta.seq, meta.iri, meta.seq
                    ),
                }),
            };
        }
        used += bytes;
        kept.push((meta.seq, rendered));
    }
    Ok(Fitted {
        kept,
        continue_after: None,
    })
}

/// What an answer the budget ended early says, first, for a person reading it: a Turtle
/// comment, then the same as a triple about the resource read, for a program.
fn continue_note(target: &str, budget: usize, window: Window, at: u64) -> String {
    format!(
        "{}<{target}> <{}> \"{at}\"^^<{}> .\n",
        truncation_comment(budget, window, at),
        window.cursor_predicate(),
        rdf::XSD_INTEGER
    )
}

/// The Turtle comment line of [`continue_note`], alone, for an answer written from triples.
fn truncation_comment(budget: usize, window: Window, at: u64) -> String {
    format!(
        "# Truncated: the next entry would pass this host's entries budget of {budget} bytes. \
         Continue with {}={at}.\n",
        window.cursor()
    )
}

/// `triples`' size as N-Triples, one line each: what a metadata answer's budget counts, no
/// shorter for the prefixes the whole answer shares.
fn n_triples_len(triples: &[Triple]) -> usize {
    triples.iter().map(|t| t.to_string().len() + 3).sum()
}

/// `omit=body`, checked: an entries answer without the entries' bodies (ledger #4741).
fn omit_body(inv: &Invocation<'_>) -> Result<bool> {
    match optional_str(inv, "omit")? {
        None => Ok(false),
        Some("body") => Ok(true),
        Some(other) => Err(Error::InvalidArgument {
            name: "omit".into(),
            detail: format!("`{other}` is not one of body"),
        }),
    }
}

/// An entry's metadata as triples about its IRI: `ik:seq`, `prov:wasAttributedTo`,
/// `dcterms:created` and `ik:inReplyTo`. With its `stored` Turtle (the `omit=body` answer,
/// ledger #4741) also its `rdf:type`s, `ik:supersedes`, its `dcterms:title` when it has one,
/// and `layers:entryBytes`, the stored Turtle's length: everything but the body.
fn entry_metadata_triples(entry: &channel::EntryMeta, stored: Option<&str>) -> Result<Vec<Triple>> {
    let subject = node(&entry.iri);
    let integer = node(rdf::XSD_INTEGER);
    let mut triples = vec![
        Triple::new(
            subject.clone(),
            node(&rdf::ik_seq()),
            Literal::new_typed_literal(entry.seq.to_string(), integer.clone()),
        ),
        Triple::new(
            subject.clone(),
            node(rdf::PROV_ATTRIBUTED),
            node(&entry.author),
        ),
        Triple::new(
            subject.clone(),
            node(rdf::DCT_CREATED),
            Literal::new_typed_literal(&entry.created, node(rdf::XSD_DATE_TIME)),
        ),
    ];
    let in_reply_to = node(&rdf::ik_in_reply_to());
    triples.extend(
        entry
            .in_reply_to
            .iter()
            .map(|target| Triple::new(subject.clone(), in_reply_to.clone(), node(target))),
    );
    let Some(stored) = stored else {
        return Ok(triples);
    };
    let rdf_type = node(rdf::RDF_TYPE);
    triples.extend(
        entry
            .types
            .iter()
            .map(|class| Triple::new(subject.clone(), rdf_type.clone(), node(class))),
    );
    let supersedes = node(&rdf::ik_supersedes());
    triples.extend(
        entry
            .supersedes
            .iter()
            .map(|target| Triple::new(subject.clone(), supersedes.clone(), node(target))),
    );
    let title = node(rdf::DCT_TITLE);
    triples.extend(
        rdf::parse_turtle(stored)
            .map_err(|e| Error::Endpoint(format!("entry <{}>: {e}", entry.iri)))?
            .into_iter()
            .filter(|t| t.predicate == title && rdf::subject_iri(&t.subject) == Some(&entry.iri)),
    );
    triples.push(Triple::new(
        subject,
        node(&rdf::layers_entry_bytes()),
        Literal::new_typed_literal(stored.len().to_string(), integer),
    ));
    Ok(triples)
}

/// `order=` on an entry list (ledger #4741): `asc`, feed order, as every reader before it
/// read, or `desc`, newest first, paged with `before=`.
fn order_spec() -> ArgSpec {
    ArgSpec::new("order")
        .summary(
            "asc answers in feed order (after= pages forward); desc answers the newest entries \
             first, paged with before=; desc is not with after= or last=",
        )
        .class(xsd("string"))
        .one_of(["asc", "desc"])
        .default_value("asc")
}

/// `before=` on an entry list, with `order=desc` (ledger #4741).
fn before_spec() -> ArgSpec {
    ArgSpec::new("before")
        .summary(
            "with order=desc: answer entries before this ik:seq, newest first (default: from \
             the newest); page back with the last ik:seq received",
        )
        .class(xsd("nonNegativeInteger"))
        .optional()
}

/// `omit=body` on an entry list (ledger #4741).
fn omit_spec() -> ArgSpec {
    ArgSpec::new("omit")
        .summary(
            "body: answer each entry's IRI, ik:seq, author, time, types, title, reply and \
             supersede links and its layers:entryBytes, but not its body; read an entry whole at \
             its IRI",
        )
        .class(xsd("string"))
        .one_of(["body"])
        .optional()
}

/// `after=` on an entry list. Its default (0) is stated, not declared: a declared default is
/// filled into every request, and `last=` stands alone (ledger #4749), so a reader that gives
/// `last=` gives no `after=` at all.
fn entries_after_spec() -> ArgSpec {
    after_spec("answer entries after this ik:seq (default 0); not with last=").optional()
}

/// `limit=` on an entry list: its default is stated, not declared, as for
/// [`entries_after_spec`].
fn limit_spec() -> ArgSpec {
    ArgSpec::new("limit")
        .summary(format!(
            "the most entries to answer (default {DEFAULT_LIMIT}), at most {MAX_LIMIT}; page \
             with after= (the last ik:seq received); not with last="
        ))
        .class(xsd("nonNegativeInteger"))
        .optional()
}

/// `say`'s contract. Off a join lobby it takes `idempotency-key=` (ledger #4060): a repeat
/// under the same token within the layer's window answers the first answer and stores
/// nothing, so a resend carrying it is safe (`Resend::Key`), and the window is published as
/// `ik:resendWindow`.
fn say_action(def: &LayerDef, layer: &str) -> ActionSpec {
    let mut action = ActionSpec::new(Verb::Sink)
        .input(
            ArgSpec::new("content")
                .summary(
                    "the entry, as Turtle or JSON-LD, about <urn:layer:new>; never \
                     prov:wasAttributedTo, dcterms:created or ik:seq, which the host stamps",
                )
                .class(xsd("string")),
        )
        .input(as_spec(&[TEXT, JSON]))
        .output(TEXT)
        .output(JSON)
        .requires(layer_cap("say", layer));
    if !def.join {
        let window = def.resend_window;
        action = action
            .input(
                ArgSpec::new(IDEMPOTENCY_KEY_ARG)
                    .summary(format!(
                        "a token of your own for this say (ASCII letters, digits and - . _ ~ :, \
                         at most 256): the same say sent again with it, by you, within {}, \
                         stores nothing and answers the first answer byte for byte; the token \
                         with a different say is refused",
                        lease_words(window)
                    ))
                    .class(xsd("string"))
                    .optional(),
            )
            .resend_safe_with_key(IDEMPOTENCY_KEY_ARG)
            .resend_window(window);
    }
    action
}

fn turtle(text: String) -> Representation {
    Representation::new(ReprType::new(TURTLE), text.into_bytes())
}

fn json_repr(body: serde_json::Value) -> Representation {
    Representation::new(ReprType::new(JSON), body.to_string().into_bytes())
}

/// A write's answer: the IRI it named, as text or as `{"@id": …}`.
fn named(iri: &str, as_json: bool) -> Representation {
    if as_json {
        json_repr(serde_json::json!({ "@id": iri }))
    } else {
        Representation::new(ReprType::new(TEXT), iri.as_bytes().to_vec())
    }
}

/// The faces of a graph answer: Turtle, as stored, or JSON-LD (see [`crate::json`]).
const GRAPH_FACES: [&str; 2] = [TURTLE, JSON_LD];
const FEED_GRAPH_FACES: [&str; 3] = [TURTLE, JSON_LD, feeds::RSS];

/// A feed's `entries` faces: a plain channel's, and Atom.
const FEED_ENTRY_FACES: [&str; 3] = [TURTLE, JSON_LD, ATOM];

/// `rd`'s faces: the list as text (the default) or JSON, the graphs as Turtle or JSON-LD.
const RD_FACES: [&str; 4] = [TEXT, TURTLE, JSON, JSON_LD];

/// One layer action. Each is its own endpoint, with its own id and exact capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Definition,
    Shapes,
    Context,
    Feed,
    Say,
    Entries,
    EntryMetadata,
    Entry,
    Graph,
    Latest,
    Tuples,
    Receipt,
    /// A feed's graph, `urn:layer:{layer}:graph` (ledger #3284).
    FeedGraph,
    /// A feed's scheme.
    Scheme,
}

impl Action {
    /// Every layer's actions, then its model's, then a feed's own.
    fn of(def: &LayerDef) -> Vec<Action> {
        let mut actions = vec![
            Action::Definition,
            Action::Shapes,
            Action::Context,
            Action::Feed,
        ];
        actions.extend_from_slice(match def.model {
            Model::Channel => &[
                Action::Say,
                Action::Entries,
                Action::EntryMetadata,
                Action::Entry,
                Action::Graph,
                Action::Latest,
            ][..],
            Model::Tuplespace => &[Action::Tuples, Action::Receipt][..],
        });
        if def.is_feed() {
            actions.extend_from_slice(&[Action::FeedGraph, Action::Scheme]);
        }
        actions
    }

    /// The reads of a feed that come from its one shared copy.
    fn is_shared_feed_read(self) -> bool {
        matches!(
            self,
            Action::Entries | Action::Entry | Action::Graph | Action::Latest | Action::FeedGraph
        )
    }

    fn word(self) -> &'static str {
        match self {
            Action::Definition => "definition",
            Action::Shapes => "shapes",
            Action::Context => "context",
            Action::Feed => "feed",
            Action::Say => "say",
            Action::Entries => "entries",
            Action::EntryMetadata => "entry-metadata",
            Action::Entry => "entry",
            Action::Graph => "graph",
            Action::Latest => "latest",
            Action::Tuples => "tuples",
            Action::Receipt => "receipt",
            Action::FeedGraph => "feed-graph",
            Action::Scheme => "scheme",
        }
    }

    /// The template variable this action's IRI captures, if any.
    fn binding(self) -> Option<&'static str> {
        match self {
            Action::Entry => Some("id"),
            Action::Graph => Some("slug"),
            Action::Receipt => Some("id"),
            _ => None,
        }
    }

    fn iri(self, base: &str) -> String {
        match self {
            Action::Definition => base.to_string(),
            Action::Entry => format!("{base}:entry:{{id}}"),
            Action::Graph => format!("{base}:graph:{{slug}}"),
            Action::FeedGraph => format!("{base}:graph"),
            Action::Receipt => format!("{base}:receipt:{{id}}"),
            other => format!("{base}:{}", other.word()),
        }
    }

    /// The verbs this action answers. The kernel hands an endpoint a verb it does not declare
    /// under every capability it declares, so without this an `Exists` (a read, which cuts
    /// nothing) or a `Delete` on `say` stored an entry, and a `Sink` on a read cut its thread.
    fn verbs(self) -> &'static [Verb] {
        match self {
            Action::Say => &[Verb::Sink],
            Action::Tuples => &[Verb::Sink, Verb::Source, Verb::Delete],
            Action::Receipt => &[Verb::Source, Verb::Exists, Verb::Sink],
            _ => &[Verb::Source, Verb::Exists],
        }
    }

    /// The `{verb}` of the capability this action requires (for `tuples`, its Meta face; each
    /// of its three verbs declares its own).
    fn cap_verb(self) -> &'static str {
        match self {
            Action::Feed => "feed",
            Action::Say => "say",
            Action::EntryMetadata => "read-metadata",
            _ => "read",
        }
    }
}

/// Who this endpoint serves. A door's endpoint keeps its host alive, as every endpoint in the
/// door's space does. An endpoint of a feed's private kernel is held BY the host, so it holds
/// the host weakly: a strong reference back would keep the host, and its lock on the state
/// directory, alive forever.
enum HostRef {
    Door(Arc<Host>),
    Share(Weak<Host>),
}

impl LayerEndpoint {
    /// The host. `Share` is reached only through the host's own private kernel, so the host
    /// is alive whenever one of its endpoints runs.
    fn host(&self) -> Arc<Host> {
        match &self.host {
            HostRef::Door(host) => Arc::clone(host),
            HostRef::Share(host) => host.upgrade().expect("the host owns this kernel"),
        }
    }

    /// Whether this endpoint computes a feed's shared answer rather than fronting it.
    fn is_share(&self) -> bool {
        matches!(self.host, HostRef::Share(_))
    }
}

/// The IRI of a layer's say door, the thread all its reads hang from.
pub(crate) fn say_thread_of(layer: &str) -> String {
    format!("{}:say", layer_iri(layer))
}

/// `urn:layer:{layer}:changed`, the thread every read of a layer's entries or tuples also hangs
/// from (ledger #5495). The kernel cuts a write's own thread only after the write returns, and a
/// write announces itself (its feed event, its bump) before it returns, so a reader woken by the
/// announcement could be served a cached answer from before the write. A write therefore cuts
/// this thread first, through a write here ([`Changed`]) that the kernel dispatches and then cuts, and only
/// then makes its event visible ([`LayerEndpoint::reveal`]).
pub(crate) fn changed_thread_of(layer: &str) -> String {
    format!("{}:changed", layer_iri(layer))
}

/// The private kernel's endpoints for one feed: its shared reads, computed under the host's
/// own narrowed authority ([`feeds`]).
pub(crate) fn feed_share_space(host: Weak<Host>, state: Arc<LayerState>) -> EndpointSpace {
    let base = layer_iri(&state.def.name);
    let mut space = EndpointSpace::new();
    for action in Action::of(&state.def)
        .into_iter()
        .filter(|a| a.is_shared_feed_read())
    {
        let endpoint = LayerEndpoint {
            host: HostRef::Share(host.clone()),
            state: Arc::clone(&state),
            action,
        };
        space = match action.binding() {
            None => space.bind(Exact::new(action.iri(&base)), endpoint),
            Some(_) => space.bind(
                UriTemplate::parse(action.iri(&base)).expect("layer names are template-safe"),
                endpoint,
            ),
        };
    }
    space
}

/// The request a reader's default `entries` read normalizes to: no arguments, as every default
/// is omitted (see `LayerEndpoint::normalized`). What a publish warms.
pub(crate) fn feed_entries_request(layer: &str) -> Request {
    source_request(&format!("{}:entries", layer_iri(layer)))
}

/// The request a reader's default `graph` read normalizes to.
pub(crate) fn feed_graph_request(layer: &str) -> Request {
    source_request(&format!("{}:graph", layer_iri(layer)))
}

fn source_request(iri: &str) -> Request {
    Request::new(
        Verb::Source,
        Iri::parse(iri).expect("an IRI this crate built"),
    )
}

/// What a reference check learns of the entry it names: its classes and its author.
#[derive(Default)]
struct Referenced {
    types: BTreeSet<String>,
    author: Option<String>,
}

struct LayerEndpoint {
    host: HostRef,
    state: Arc<LayerState>,
    action: Action,
}

impl LayerEndpoint {
    fn def(&self) -> &LayerDef {
        &self.state.def
    }

    fn layer(&self) -> &str {
        &self.state.def.name
    }

    /// The thread every read of the layer's entries hangs from: the `say` door's own IRI,
    /// which the kernel cuts after every Sink through it. So the reads are cacheable, and a
    /// new entry invalidates exactly them.
    fn say_thread(&self) -> String {
        say_thread_of(self.layer())
    }

    /// A NotFound that a later `say` can end: it hangs from the say thread too (ledger
    /// #1079), or a cached absence would outlive the entry that ends it.
    fn not_found(&self, inv: &Invocation<'_>, what: String) -> Error {
        inv.depends_on(self.say_thread());
        inv.depends_on(self.changed_thread());
        Error::NotFound(what)
    }

    /// A graph answer in the face asked for: the stored Turtle, or the layer's egress context
    /// pruned and compacted by the host's own processor ([`crate::json`]).
    async fn graph_face(&self, text: String, as_ld: bool) -> Result<Representation> {
        if !as_ld {
            return Ok(turtle(text));
        }
        let triples = rdf::parse_turtle(&text).map_err(|e| {
            Error::Endpoint(format!(
                "layer `{}`: a stored graph does not parse: {e}",
                self.layer()
            ))
        })?;
        let doc = self
            .host()
            .json()
            .compact(&self.state.egress, &triples)
            .await
            .map_err(|e| {
                Error::Endpoint(format!("layer `{}`: its JSON-LD face: {e}", self.layer()))
            })?;
        Ok(Representation::new(
            ReprType::new(JSON_LD),
            doc.to_string().into_bytes(),
        ))
    }

    /// The definition as JSON or Turtle. A feed's is typed `ik:Feed` too and lists no
    /// collaboration, so it never says who mounts it (ledger #3284); no answer does.
    fn definition(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let def = self.def();
        if face(inv, &[TURTLE, JSON])? == JSON {
            let mut types = vec!["Layer"];
            if def.is_feed() {
                types.push("Feed");
            }
            return Ok(json_repr(serde_json::json!({
                "layer": def.name,
                "label": def.label.as_deref().unwrap_or(&def.name),
                "model": def.model.as_str(),
                "kind": def.kind.map(|k| k.notation()),
                "entry_max": def.entry_max,
                "types": types,
                "feed": def.is_feed(),
                "public": def.feed.as_ref().is_some_and(|f| f.public),
            }))
            .cacheable());
        }
        let base = layer_iri(&def.name);
        let s = node(&base);
        let mut triples = vec![
            Triple::new(s.clone(), node(rdf::RDF_TYPE), node(&rdf::ik_layer_class())),
            Triple::new(
                s.clone(),
                node(rdf::RDFS_LABEL),
                Literal::new_simple_literal(def.label.as_deref().unwrap_or(&def.name)),
            ),
            Triple::new(
                s.clone(),
                node(&rdf::ik_layer_model()),
                Literal::new_simple_literal(def.model.as_str()),
            ),
        ];
        triples.push(Triple::new(
            s.clone(),
            node(&rdf::layers_entry_max()),
            Literal::new_typed_literal(def.entry_max.to_string(), node(rdf::XSD_INTEGER)),
        ));
        if let Some(kind) = def.kind {
            triples.push(kind.triple(&base));
        }
        if def.is_feed() {
            triples.push(Triple::new(
                s.clone(),
                node(rdf::RDF_TYPE),
                node(&rdf::ik_feed_class()),
            ));
        }
        let parts: &[&str] = match (def.model, def.is_feed()) {
            (Model::Channel, false) => &["shapes", "context", "feed"],
            (Model::Channel, true) => &["shapes", "context", "feed", "scheme", "graph"],
            (Model::Tuplespace, _) => &["shapes", "context", "feed", "tuples"],
        };
        for part in parts {
            triples.push(Triple::new(
                s.clone(),
                node(rdf::RDFS_SEE_ALSO),
                node(&format!("{base}:{part}")),
            ));
        }
        if !def.is_feed() {
            for collab in def.shared.iter().flatten() {
                triples.push(Triple::new(
                    s.clone(),
                    node(rdf::DCT_IS_PART_OF),
                    node(&collab_iri(collab)),
                ));
            }
        }
        Ok(turtle(rdf::to_turtle(&triples)).cacheable())
    }

    /// `urn:layer:{layer}:scheme`: the skolemized Turtle, or the same concepts as JSON, sorted
    /// by notation.
    fn scheme(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let scheme = &self.feed_def().scheme;
        if face(inv, &[TURTLE, JSON])? == JSON {
            let concepts: Vec<serde_json::Value> = scheme
                .concepts
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "@id": c.iri,
                        "prefLabel": c.pref_label,
                        "notation": c.notation,
                        "broader": c.broader,
                    })
                })
                .collect();
            return Ok(json_repr(serde_json::json!({
                "scheme": scheme.iri,
                "label": scheme.label,
                "concepts": concepts,
            }))
            .cacheable());
        }
        Ok(turtle(scheme.turtle.clone()).cacheable())
    }

    /// The feed's options.
    ///
    /// # Panics
    /// On a layer that is not a feed: `scheme` and the shared reads are bound only on feeds, so
    /// this is a bug in this crate, never a caller's input.
    fn feed_def(&self) -> &crate::config::FeedDef {
        self.def()
            .feed
            .as_ref()
            .expect("feed actions are bound only on feed layers")
    }

    /// `concept=`, comma-separated: each named a concept of the layer's scheme, sorted and
    /// unique, so a request's identity depends on which concepts and not how they were
    /// written.
    fn concepts(&self, inv: &Invocation<'_>) -> Result<Vec<String>> {
        let Some(list) = optional_str(inv, "concept")? else {
            return Ok(Vec::new());
        };
        let scheme = &self.feed_def().scheme;
        let mut wanted = std::collections::BTreeSet::new();
        for concept in list.split(',').map(str::trim).filter(|c| !c.is_empty()) {
            if !scheme.has(concept) {
                return Err(Error::InvalidArgument {
                    name: "concept".into(),
                    detail: format!(
                        "`{concept}` is no concept of layer `{}`'s scheme <{}>",
                        self.layer(),
                        scheme.iri
                    ),
                });
            }
            wanted.insert(concept.to_string());
        }
        if wanted.is_empty() {
            return Err(Error::InvalidArgument {
                name: "concept".into(),
                detail: "it names no concept: give one or more concept IRIs, comma-separated"
                    .into(),
            });
        }
        Ok(wanted.into_iter().collect())
    }

    /// `from=`, checked and as the participants graph writes it.
    fn author_filter(&self, inv: &Invocation<'_>) -> Result<Option<String>> {
        match optional_str(inv, "from")? {
            None => Ok(None),
            Some(iri) => Ok(Some(
                Participant::parse(iri)
                    .map_err(|detail| Error::InvalidArgument {
                        name: "from".into(),
                        detail,
                    })?
                    .iri()
                    .to_string(),
            )),
        }
    }

    /// A shared feed read, at the door: the caller's own read token, then the one request every
    /// reader would send for this answer, answered from the shared copy with no copy of its
    /// own here, so no answer is cached per reader.
    async fn front_feed_read(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let token = layer_cap("read", self.layer());
        if !inv.capability.allows(&token) {
            return Err(Error::Denied(
                format!("reading layer `{}` needs {token}", self.layer()).into(),
            ));
        }
        let request = self.normalized(inv)?;
        inv.depends_on(self.say_thread());
        inv.depends_on(self.changed_thread());
        let answer = self.host().feeds().read(self.layer(), request).await?;
        Ok(Representation::new(answer.repr_type, answer.bytes))
    }

    /// The request a shared read normalizes to: its IRI, and only the arguments that differ from
    /// the defaults, in one form, so two readers asking for the same answer send the same
    /// request and a default read finds what a publish warmed.
    fn normalized(&self, inv: &Invocation<'_>) -> Result<Request> {
        let mut request = source_request(inv.request.target.as_str());
        fn arg(request: &mut Request, name: &str, value: String) {
            *request = request
                .clone()
                .with_arg(name.to_string(), ArgRef::Inline(value.into_bytes()));
        }
        match self.action {
            Action::Entries => {
                let asked = face(inv, &FEED_ENTRY_FACES)?;
                let window = self.page(inv)?;
                let concepts = self.concepts(inv)?;
                let from = self.author_filter(inv)?;
                let class = optional_str(inv, "type")?;
                if asked == ATOM && (matches!(window, Window::Before { .. }) || omit_body(inv)?) {
                    return Err(Error::InvalidArgument {
                        name: "as".into(),
                        detail: format!(
                            "{ATOM} answers in feed order with each entry whole; order=desc and \
                             omit=body are for the graph faces, {TURTLE} and {JSON_LD}"
                        ),
                    });
                }
                if asked == ATOM && (from.is_some() || class.is_some()) {
                    return Err(Error::InvalidArgument {
                        name: "as".into(),
                        detail: format!(
                            "{ATOM} answers the entries of `concept=` or of the whole layer; \
                             from= and type= filter the graph faces, {TURTLE} and {JSON_LD}"
                        ),
                    });
                }
                if asked != TURTLE {
                    arg(&mut request, "as", asked.to_string());
                }
                for (name, value) in window.args() {
                    arg(&mut request, name, value);
                }
                if omit_body(inv)? {
                    arg(&mut request, "omit", "body".to_string());
                }
                if !concepts.is_empty() {
                    arg(&mut request, "concept", concepts.join(","));
                }
                if let Some(from) = from {
                    arg(&mut request, "from", from);
                }
                if let Some(class) = class {
                    arg(&mut request, "type", class.to_string());
                }
            }
            Action::FeedGraph | Action::Entry => {
                let asked = match self.action {
                    Action::FeedGraph => face(inv, &FEED_GRAPH_FACES)?,
                    _ => face(inv, &GRAPH_FACES)?,
                };
                if asked != TURTLE {
                    arg(&mut request, "as", asked.to_string());
                }
            }
            Action::Graph => {
                let asked = face(inv, &GRAPH_FACES)?;
                let window = self.page(inv)?;
                if asked != TURTLE {
                    arg(&mut request, "as", asked.to_string());
                }
                for (name, value) in window.args() {
                    arg(&mut request, name, value);
                }
                if omit_body(inv)? {
                    arg(&mut request, "omit", "body".to_string());
                }
            }
            Action::Latest => {
                let asked = face(inv, &GRAPH_FACES)?;
                arg(&mut request, "about", inv.inline_str("about")?.to_string());
                if asked != TURTLE {
                    arg(&mut request, "as", asked.to_string());
                }
            }
            _ => unreachable!("only a shared feed read is normalized"),
        }
        Ok(request)
    }

    /// A shared feed read, computed in the private kernel (once per request between publishes:
    /// the kernel caches the answer, and it hangs from the say thread).
    async fn share_read(&self, inv: &Invocation<'_>) -> Result<Representation> {
        self.host().feeds().count(self.layer());
        match self.action {
            Action::Entries => self.feed_entries(inv).await,
            Action::Entry => self.entry(inv).await,
            Action::Graph => self.graph(inv).await,
            Action::Latest => self.latest(inv).await,
            Action::FeedGraph => self.feed_graph(inv).await,
            _ => unreachable!("only a shared feed read is computed here"),
        }
    }

    /// The entries, filtered by concept and faced as asked: the SELECT over the graph when a
    /// concept is named or Atom asked for, the stored Turtle otherwise. Every face answers
    /// the same window within the same byte budget, counted on the entries' stored Turtle.
    async fn feed_entries(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let asked = face(inv, &FEED_ENTRY_FACES)?;
        let window = self.page(inv)?;
        let concepts = self.concepts(inv)?;
        let from = self.author_filter(inv)?;
        let class = optional_str(inv, "type")?.map(str::to_string);
        // The entries reaching a wanted concept, when one is named. The graph faces apply
        // all metadata filters before taking their page, and `last=` counts back from the
        // newest, so only a plain forward page may cut the candidates short.
        let matching: Option<std::collections::BTreeSet<String>> = if concepts.is_empty() {
            None
        } else {
            let (after, candidates) = match window {
                Window::After { after, limit } if from.is_none() && class.is_none() => {
                    (after, limit)
                }
                Window::After { after, .. } => (after, u64::MAX),
                Window::Last(_) | Window::Before { .. } => (0, u64::MAX),
            };
            let rows = self
                .select(
                    inv,
                    &concepts,
                    feeds::entries_query(&concepts, after, candidates),
                    SPARQL_JSON,
                )
                .await?;
            let rows: serde_json::Value = serde_json::from_str(&rows).map_err(|e| {
                Error::Endpoint(format!(
                    "layer `{}`: its entries SELECT answered no JSON: {e}",
                    self.layer()
                ))
            })?;
            Some(
                rows["results"]["bindings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["entry"]["value"].as_str().map(str::to_string))
                    .collect(),
            )
        };
        let keep = |m: &channel::EntryMeta| {
            matching.as_ref().is_none_or(|set| set.contains(&m.iri))
                && from.as_ref().is_none_or(|a| &m.author == a)
                && class.as_ref().is_none_or(|c| m.types.contains(c))
        };
        if asked != ATOM {
            return self.entries_where(inv, keep).await;
        }
        // Atom: the window, the metadata filters and the budget decide which entries, by the
        // index and their stored Turtle; the SELECT then answers exactly those, by `ik:seq`.
        // With no budget nothing is measured, so no entry is opened only to be counted.
        let budget = self.host().entries_budget();
        let (seqs, continue_after) = {
            let channel = self.state.channel().read().expect("channel lock");
            let page = window.select(channel.entries().iter().filter(|m| keep(m)));
            match budget {
                None => (page.iter().map(|m| m.seq).collect::<Vec<_>>(), None),
                Some(budget) => {
                    let fitted = fit(
                        self.layer(),
                        window.cursor(),
                        &page,
                        budget,
                        |meta| {
                            channel
                                .turtle(meta)
                                .map(|t| t.len())
                                .map_err(Error::Endpoint)
                        },
                        |size| *size,
                    )?;
                    (
                        fitted.kept.iter().map(|&(seq, _)| seq).collect(),
                        fitted.continue_after,
                    )
                }
            }
        };
        let rows = self
            .select(
                inv,
                &concepts,
                feeds::entries_query_in(&concepts, &seqs),
                SPARQL_XML,
            )
            .await?;
        let mut atom = feeds::atom_from_rows(&rows)?;
        if let (Some(after), Some(budget)) = (continue_after, budget) {
            let note = format!(
                "<!-- Truncated: the next entry would pass this host's entries budget of \
                 {budget} bytes. Continue with {}={after}. -->\n",
                window.cursor()
            );
            let at = match atom.strip_prefix("<?xml") {
                Some(rest) => rest.find("?>").map_or(0, |end| end + "<?xml?>".len()),
                None => 0,
            };
            let at = if atom[at..].starts_with('\n') {
                at + 1
            } else {
                at
            };
            atom.insert_str(at, &note);
        }
        Ok(Representation::new(ReprType::new(ATOM), atom.into_bytes())
            .cacheable()
            .depends_on(self.say_thread())
            .depends_on(self.changed_thread()))
    }

    /// The rows of `query` (an entries SELECT for `concepts`), over the graph, in `media`.
    async fn select(
        &self,
        inv: &Invocation<'_>,
        concepts: &[String],
        query: String,
        media: &str,
    ) -> Result<String> {
        let request = Request::new(
            Verb::Source,
            Iri::parse("urn:sparql:select").expect("a constant IRI"),
        )
        .with_arg("query", ArgRef::Inline(query.into_bytes()))
        .with_arg(
            "bindings",
            ArgRef::Inline(feeds::entries_bindings(concepts).into_bytes()),
        )
        .with_arg(
            "graph",
            ArgRef::Inline(format!("{}:graph", layer_iri(self.layer())).into_bytes()),
        )
        .with_arg("as", ArgRef::Inline(media.as_bytes().to_vec()));
        let answer = inv.issue(request).await?;
        String::from_utf8(answer.bytes).map_err(|e| {
            Error::Endpoint(format!(
                "layer `{}`: its entries SELECT answered no UTF-8: {e}",
                self.layer()
            ))
        })
    }

    /// `urn:layer:{layer}:graph`: the CONSTRUCT's answer, as Turtle, RSS, or compacted with the
    /// graph's own context, so its terms cross whatever the layer's egress context names.
    async fn feed_graph(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let asked = face(inv, &FEED_GRAPH_FACES)?;
        let request = Request::new(
            Verb::Source,
            Iri::parse("urn:sparql:construct").expect("a constant IRI"),
        )
        .with_arg(
            "query",
            ArgRef::Inline(feeds::GRAPH_QUERY.as_bytes().to_vec()),
        )
        .with_arg(
            "graph",
            ArgRef::Inline(format!("{}:source", layer_iri(self.layer())).into_bytes()),
        )
        .with_arg("as", ArgRef::Inline(TURTLE.as_bytes().to_vec()));
        let answer = inv.issue(request).await?;
        let text = String::from_utf8(answer.bytes).map_err(|e| {
            Error::Endpoint(format!(
                "layer `{}`: its graph CONSTRUCT answered no UTF-8: {e}",
                self.layer()
            ))
        })?;
        let repr = if asked == feeds::RSS {
            let rss = feeds::rss_from_graph(&text, &self.feed_def().public_authors)?;
            Representation::new(ReprType::new(feeds::RSS), rss.into_bytes())
        } else if asked == JSON_LD {
            let context: serde_json::Value = serde_json::from_str(feeds::GRAPH_CONTEXT)
                .map_err(|e| Error::Endpoint(format!("the feed graph context: {e}")))?;
            let triples = rdf::parse_turtle(&text).map_err(|e| {
                Error::Endpoint(format!(
                    "layer `{}`: its graph does not parse: {e}",
                    self.layer()
                ))
            })?;
            let doc = self
                .host()
                .json()
                .compact_preserving(&context["@context"], &triples)
                .await?;
            Representation::new(ReprType::new(JSON_LD), doc.to_string().into_bytes())
        } else {
            turtle(text)
        };
        Ok(repr
            .cacheable()
            .depends_on(self.say_thread())
            .depends_on(self.changed_thread()))
    }

    fn feed(&self, events: &[Event], after: u64, as_json: bool) -> Representation {
        if as_json {
            let body = serde_json::json!({
                "layer": self.layer(),
                "epoch": self.host().epoch(),
                "last": events.last().map_or(after, |event| event.seq),
                "events": events,
            });
            Representation::new(ReprType::new(JSON), body.to_string().into_bytes())
        } else {
            let text: String = events.iter().map(Event::plain).collect();
            Representation::new(ReprType::new(TEXT), text.into_bytes())
        }
    }

    async fn read_feed(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let after =
            optional_u64(inv, "after")?.ok_or_else(|| Error::MissingArgument("after".into()))?;
        let wait = wait_of(inv)?;
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        check_epoch(inv, &self.host(), &format!("layer `{}`", self.layer()))?;
        let last = self.state.last_seq();
        if after > last {
            return Err(Error::Conflict(format!(
                "cursor {after} is past layer `{}`'s last event, {last}: this host's feed was \
                 not the one the cursor came from (restored, or another host); resynchronize \
                 from 0",
                self.layer()
            )));
        }
        let state = &self.state;
        feed::wait_until(self.host().notify(), wait, || state.last_seq() > after).await;
        Ok(self.feed(&self.state.events_after(after), after, as_json))
    }

    /// The caller's principal, which must be a participant: every write is attributed.
    fn attributed(&self, inv: &Invocation<'_>, verb: &str) -> Result<(String, Participants)> {
        let principal = inv
            .capability
            .principal()
            .ok_or_else(|| {
                Error::Denied(
                    format!(
                        "`{verb}` on layer `{}` needs a principal, minted by the door that \
                     authenticated the caller: every write is attributed, and this request \
                     names nobody (root names nobody either)",
                        self.layer()
                    )
                    .into(),
                )
            })?
            .to_string();
        let participants = self.host().participants().map_err(host_error)?;
        // A lobby is where a certificate nobody enrolled says its request, so its author need
        // not be a participant, only a name the host can attribute and tie to a certificate.
        let lobby_author = self.def().lobby
            && Participant::parse(&principal).is_ok_and(|p| p.fingerprint().is_some());
        if !participants.names(&principal) && !lobby_author {
            return Err(Error::Denied(
                format!(
                "{principal} is not a participant of this host (participants.ttl does not name \
                 it)"
            )
                .into(),
            ));
        }
        Ok((principal, participants))
    }

    fn now(&self, inv: &Invocation<'_>) -> Result<ikigai_core::Time> {
        inv.now().ok_or_else(|| {
            Error::Endpoint(
                "this host gives the kernel no clock, and every write is stamped with its time"
                    .into(),
            )
        })
    }

    /// Under the layer's write lock, first thing in a tuplespace write (`out`, `take`, a
    /// settle): read the instant the write is stamped with, and record every lease lapse due
    /// by it, in `until` order, before the write does anything else (ledger #4076). So a take
    /// of a tuple whose lease has passed finds it pending, every `returned` precedes the
    /// write's own event, and the feed's times never go backward. Answers that instant.
    async fn record_lapses(&self, inv: &Invocation<'_>) -> Result<ikigai_core::Time> {
        let now = self.now(inv)?;
        if self
            .state
            .record_lapses(now)
            .await
            .map_err(|e| self.space_error(e))?
        {
            self.host().notify().bump();
        }
        Ok(now)
    }

    /// Under the layer's write lock, before a write takes its sequence number: log what an
    /// earlier write stored but could not log (ledger #1218), and answer the number this
    /// write carries. When the feed still cannot be written the write is refused here,
    /// before it stores anything, so no second write can be stamped with a spent number and
    /// nothing piles up unlogged.
    fn settle_feed(&self) -> Result<u64> {
        let (settled, next, owed) = {
            let mut feed = self.state.feed.lock().expect("feed lock");
            let settled = feed.settle();
            let owed = feed
                .first_owed()
                .map(|e| format!("{} <{}> by <{}>, ik:seq {}", e.kind, e.iri, e.by, e.seq));
            (settled, feed.next(), owed)
        };
        match settled {
            Ok(0) => Ok(next),
            Ok(_) => {
                self.host().notify().bump();
                Ok(next)
            }
            Err(e) => Err(Error::Endpoint(format!(
                "layer `{}`'s feed cannot be written ({e}): a stored write's event ({}) is not \
                 logged yet, and the layer takes no write until it is",
                self.layer(),
                owed.as_deref().unwrap_or("unknown")
            ))),
        }
    }

    /// Log a stored write's event. When the feed cannot be written the event is OWED: its
    /// number stays spent, and the next write (or the next open) logs it first.
    fn log_stored(&self, event: Event) -> std::result::Result<(), String> {
        let mut feed = self.state.feed.lock().expect("feed lock");
        feed.append(event.clone()).inspect_err(|_| feed.owe(event))
    }

    async fn say(&self, inv: &Invocation<'_>) -> Result<Representation> {
        // The face first: a write answered in a face nobody offers is refused before it is
        // stored, never after.
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        // The token next (ledger #4060): a malformed one is refused before anything is done.
        let key = IdempotencyKey::from_request(inv.request, IDEMPOTENCY_KEY_ARG)?;
        let (author, _) = self.attributed(inv, "say")?;
        if let Some(c) = self
            .host()
            .onboard_config()
            .filter(|c| c.grants == self.layer() && c.controller != author)
        {
            return Err(Error::Denied(
                format!(
                    "only the onboarding controller ({}) says on layer `{}`",
                    c.controller,
                    self.layer()
                )
                .into(),
            ));
        }
        if let Some(feed) = &self.def().feed {
            if !feed.publishers.contains(&author) {
                return Err(Error::Denied(
                    format!(
                    "layer `{}` is a feed, written only by its publishers, and {author} is not \
                     one of them: ask in a Talk channel instead",
                    self.layer()
                )
                    .into(),
                ));
            }
        }
        if self.def().join {
            if key.is_some() {
                return Err(Error::InvalidArgument {
                    name: IDEMPOTENCY_KEY_ARG.into(),
                    detail: format!(
                        "layer `{}` is a join lobby, which answers a request with what it \
                         granted and takes no idempotency key: send the request without one",
                        self.layer()
                    ),
                });
            }
            return self.join(inv, as_json, author).await;
        }
        // A repeat is answered before it is counted or parsed: it does no work again. Asked
        // again under the write lock, where the answer is authoritative.
        if let Some(key) = &key {
            if let Some(answer) = self.replayed(inv, &author, key)? {
                return Ok(answer);
            }
        }
        if self.def().lobby {
            // Counted before anything is parsed: the rate bounds the work a stranger causes.
            let who = Participant::parse(&author)
                .ok()
                .and_then(|p| p.fingerprint().map(str::to_string))
                .unwrap_or_else(|| author.clone());
            let now = self.now(inv)?;
            self.host()
                .lobby_rate()
                .admit(self.layer(), &who, now.as_millis())?;
        }
        // One write at a time on this host, from here until what it parsed is dropped.
        let host = self.host();
        let turn = host.turn().await;
        let draft = channel::draft(self.def(), inv.inline_arg("content")?)?;
        if let Some(feed) = &self.def().feed {
            for t in draft
                .triples()
                .iter()
                .filter(|t| t.predicate.as_str() == rdf::DCT_SUBJECT)
            {
                if !rdf::object_iri(&t.object).is_some_and(|c| feed.scheme.has(c)) {
                    return Err(Error::InvalidArgument {
                        name: "content".into(),
                        detail: format!(
                            "dcterms:subject {} is no concept of layer `{}`'s scheme <{}>",
                            t.object,
                            self.layer(),
                            feed.scheme.iri
                        ),
                    });
                }
            }
        }
        // The reference checks (ledger #4274), before the write lock: an entry never changes, so
        // what each target is cannot change between this read and the store.
        for check in &self.def().references {
            let targets: BTreeSet<&str> = draft
                .triples()
                .iter()
                .filter(|t| t.predicate.as_str() == check.path)
                .filter_map(|t| rdf::object_iri(&t.object))
                .collect();
            for target in targets {
                let found = self
                    .referenced_entry(inv, "content", &check.path, &check.layer, target)
                    .await?;
                if !found.types.contains(&check.class) {
                    return Err(Error::InvalidArgument {
                        name: "content".into(),
                        detail: format!(
                            "<{}> names <{target}>, an entry of layer `{}` that is not a <{}>: \
                             name one that is",
                            check.path, check.layer, check.class
                        ),
                    });
                }
                if check.independent && found.author.as_deref() == Some(author.as_str()) {
                    return Err(Error::Denied(
                        format!(
                            "<{}> names <{target}>, which {author} wrote: on layer `{}` it must \
                             name another participant's entry",
                            check.path,
                            self.layer()
                        )
                        .into(),
                    ));
                }
            }
        }
        if draft.triples().iter().any(|t| {
            t.predicate.as_str() == rdf::RDF_TYPE
                && rdf::object_iri(&t.object) == Some(onboard::ENROLLMENT_REQUEST)
        }) {
            onboard::check_request(draft.triples(), draft.posted(), &author)?;
        }
        // From here to the feed append is one step per layer: the sequence number is
        // assigned, stamped, admitted, stored and logged under this lock.
        let _write = self.state.write.lock().await;
        // A repeat that waited on this lock while the first was written finds its record
        // here, so two sends of one token never store two entries: the lock is what a
        // `RetryAfter` for a repeat in flight would otherwise stand for.
        if let Some(key) = &key {
            if let Some(answer) = self.replayed(inv, &author, key)? {
                return Ok(answer);
            }
        }
        let seq = self.settle_feed()?;
        self.state
            .channel()
            .read()
            .expect("channel lock")
            .check_supersedes(&draft, &author)?;
        let now = self.now(inv)?;
        let iri = format!(
            "{}{}",
            entry_prefix(self.layer()),
            id::mint(now.as_millis(), seq)
        );
        let created = xsd_date_time(now);
        let stamped = draft.stamp(&iri, &author, &created, seq);
        // Its stored size first: the validator copies what it is given.
        fits(self.def(), &stamped, self.host().entries_budget())?;
        admit(self.def(), &stamped)?;
        let answer = named(&iri, as_json);
        // Recorded only now that the entry is decided: a refusal above stored nothing, and
        // its token stays free for a retry.
        let replay = key.map(|key| {
            Replay::success(
                ReplayScope::new(channel::say_iri(self.layer()), Some(&author), key),
                inv.request.fingerprint_without(IDEMPOTENCY_KEY_ARG),
                &answer,
                now,
            )
        });
        self.state
            .channel()
            .write()
            .expect("channel lock")
            .append_with(&stamped, replay)
            .map_err(Error::Endpoint)?;
        drop((stamped, draft, turn));
        // Stale before the event is visible, in this kernel and in a feed's shared copy, so
        // whoever the event wakes reads the entry (ledger #5495).
        self.reveal(inv, Verb::Sink).await;
        if self.def().is_feed() {
            self.host().feeds().changed(self.layer());
        }
        let logged = self.log_stored(Event {
            sweep: None,
            seq,
            time: created,
            kind: "say".into(),
            iri: iri.clone(),
            by: author,
        });
        drop(_write);
        // The entry is stored either way: the shared copy must not keep answering without it.
        if self.def().is_feed() {
            self.host().feeds().published(self.layer()).await;
        }
        if let Err(e) = logged {
            return Err(Error::Endpoint(format!(
                "entry <{iri}> is stored, with ik:seq {seq}, but its feed event could not be \
                 logged ({e}): it is logged before the layer's next event, or when the host \
                 next opens. Saying it again would store it twice"
            )));
        }
        self.host().notify().bump();
        if self
            .host()
            .onboard_config()
            .is_some_and(|c| c.grants == self.layer())
        {
            // The entry is stored whatever applying it decides: the decision is the status's.
            self.host().apply_entitlements(now).await;
        }
        Ok(answer)
    }

    /// The answer to a repeat of a `say` under `key` by `author` (ledger #4060): the first
    /// answer, byte for byte, when the token's record is live and was made for this same
    /// request (its fingerprint without the token); a refusal naming the token when it was
    /// made for another; `None` when there is no live record, and the say is a new one.
    fn replayed(
        &self,
        inv: &Invocation<'_>,
        author: &str,
        key: &IdempotencyKey,
    ) -> Result<Option<Representation>> {
        let now = self.now(inv)?;
        let channel = self.state.channel().read().expect("channel lock");
        let Some(record) = channel
            .replay(author, key)
            .filter(|r| r.is_live(now, self.def().resend_window))
        else {
            return Ok(None);
        };
        if !record.matches(inv.request.fingerprint_without(IDEMPOTENCY_KEY_ARG)) {
            return Err(key.mismatch(IDEMPOTENCY_KEY_ARG));
        }
        match record.representation() {
            Some(answer) => Ok(Some(answer)),
            // Only a success is recorded for a say, so a recorded failure is answered as
            // the failure it was.
            None => Err(record
                .error()
                .unwrap_or_else(|| key.mismatch(IDEMPOTENCY_KEY_ARG))),
        }
    }

    /// A request on the join lobby (ledger #3290): the deny list, the persisted rate, the
    /// request's own checks and the live-identity cap, then the request stored and the host's
    /// answer written, or a refusal that names why. Answered synchronously, because the joiner
    /// cannot read the lobby.
    async fn join(
        &self,
        inv: &Invocation<'_>,
        as_json: bool,
        author: String,
    ) -> Result<Representation> {
        let host = self.host();
        let join = host.join().ok_or_else(|| {
            Error::Endpoint(format!(
                "layer `{}` is a join lobby, and this host has no `[join]` table",
                self.layer()
            ))
        })?;
        let now = self.now(inv)?;
        // Who the poster is, before anything is counted: the certificate's own name.
        let fingerprint = Participant::parse(&author)
            .ok()
            .and_then(|p| p.fingerprint().map(str::to_string))
            .ok_or_else(|| {
                Error::Denied(
                    format!(
                        "a join request is said by the certificate it joins; {author} carries no \
                     fingerprint"
                    )
                    .into(),
                )
            })?;
        join.check_deny(&fingerprint)?;
        // Counted before anything is parsed: the rate bounds the work a stranger causes.
        join.admit(self.layer(), &fingerprint, now)?;
        // One write at a time on this host, as for `say`.
        let turn = host.turn().await;
        let draft = channel::draft(self.def(), inv.inline_arg("content")?)?;
        let layers = onboard::join::check_request(&host, draft.triples(), draft.posted(), &author)?;
        let certificate = onboard::one_literal(draft.triples(), onboard::CERTIFICATE)
            .expect("check_request saw exactly one")
            .to_string();
        // One step per request, as a `say` is: the cap on live identities holds under this lock.
        let _write = self.state.write.lock().await;
        join.check_room(&fingerprint, now)?;
        let seq = self.settle_feed()?;
        // As for `say`: a request supersedes only its own author's entry. The lobby's shapes
        // are the operator's, and one that admits `ik:supersedes` must not let one stranger's
        // request retire another's.
        self.state
            .channel()
            .read()
            .expect("channel lock")
            .check_supersedes(&draft, &author)?;
        let id = id::mint(now.as_millis(), seq);
        let iri = format!("{}{id}", entry_prefix(self.layer()));
        let created = xsd_date_time(now);
        let stamped = draft.stamp(&iri, &author, &created, seq);
        // Its stored size first: the validator copies what it is given.
        fits(self.def(), &stamped, self.host().entries_budget())?;
        admit(self.def(), &stamped)?;
        self.state
            .channel()
            .write()
            .expect("channel lock")
            .append(&stamped)
            .map_err(Error::Endpoint)?;
        drop((stamped, draft, turn));
        self.reveal(inv, Verb::Sink).await;
        let logged = self.log_stored(Event {
            sweep: None,
            seq,
            time: created,
            kind: "say".into(),
            iri: iri.clone(),
            by: author.clone(),
        });
        let granted = join
            .grant(&iri, &author, &certificate, &layers, &id, now)
            .await
            .map_err(|e| {
                Error::Endpoint(format!(
                    "request <{iri}> is stored, but the host could not grant it ({e}): ask again"
                ))
            })?;
        drop(_write);
        if let Err(e) = logged {
            return Err(Error::Endpoint(format!(
                "request <{iri}> is stored and granted, but its feed event could not be logged \
                 ({e}): it is logged before the layer's next event, or when the host next opens"
            )));
        }
        host.notify().bump();
        Ok(if as_json {
            json_repr(granted.json())
        } else {
            Representation::new(ReprType::new(TEXT), granted.text().into_bytes())
        })
    }

    fn page(&self, inv: &Invocation<'_>) -> Result<Window> {
        page_of(inv)
    }

    /// The entries the filter keeps, in the asked window and within the host's byte budget,
    /// as one Turtle document (each entry is stored as its own Turtle document, and Turtle
    /// documents concatenate), or as JSON-LD. An answer the budget ended early begins with
    /// [`continue_note`].
    async fn entries_where(
        &self,
        inv: &Invocation<'_>,
        keep: impl Fn(&channel::EntryMeta) -> bool,
    ) -> Result<Representation> {
        let as_ld = face(inv, &GRAPH_FACES)? == JSON_LD;
        let window = self.page(inv)?;
        if omit_body(inv)? {
            return self.entries_without_bodies(inv, window, as_ld, keep).await;
        }
        let budget = self.host().entries_budget().unwrap_or(usize::MAX);
        let fitted = {
            let channel = self.state.channel().read().expect("channel lock");
            let page = window.select(channel.entries().iter().filter(|m| keep(m)));
            fit(
                self.layer(),
                window.cursor(),
                &page,
                budget,
                |meta| channel.turtle(meta).map_err(Error::Endpoint),
                String::len,
            )?
        };
        let mut text = match fitted.continue_after {
            Some(at) => continue_note(inv.request.target.as_str(), budget, window, at),
            None => String::new(),
        };
        for (_, entry) in &fitted.kept {
            text.push_str(entry);
        }
        Ok(self
            .graph_face(text, as_ld)
            .await?
            .cacheable()
            .depends_on(self.say_thread())
            .depends_on(self.changed_thread()))
    }

    /// `omit=body` (ledger #4741): each kept entry's metadata triples, collected and written
    /// once, as [`Self::entry_metadata`] writes its own, so the prefixes are not repeated per
    /// entry; the budget counts each entry's triples as N-Triples, as there.
    async fn entries_without_bodies(
        &self,
        inv: &Invocation<'_>,
        window: Window,
        as_ld: bool,
        keep: impl Fn(&channel::EntryMeta) -> bool,
    ) -> Result<Representation> {
        let budget = self.host().entries_budget().unwrap_or(usize::MAX);
        let fitted = {
            let channel = self.state.channel().read().expect("channel lock");
            let page = window.select(channel.entries().iter().filter(|m| keep(m)));
            fit(
                self.layer(),
                window.cursor(),
                &page,
                budget,
                |meta| {
                    let stored = channel.turtle(meta).map_err(Error::Endpoint)?;
                    let triples = entry_metadata_triples(meta, Some(&stored))?;
                    Ok((n_triples_len(&triples), triples))
                },
                |(size, _)| *size,
            )?
        };
        let mut triples: Vec<Triple> = Vec::new();
        if let Some(at) = fitted.continue_after {
            triples.push(Triple::new(
                node(inv.request.target.as_str()),
                node(&window.cursor_predicate()),
                Literal::new_typed_literal(at.to_string(), node(rdf::XSD_INTEGER)),
            ));
        }
        for (_, (_, entry)) in fitted.kept {
            triples.extend(entry);
        }
        let mut text = rdf::to_turtle(&triples);
        if let Some(at) = fitted.continue_after {
            text.insert_str(0, &truncation_comment(budget, window, at));
        }
        Ok(self
            .graph_face(text, as_ld)
            .await?
            .cacheable()
            .depends_on(self.say_thread())
            .depends_on(self.changed_thread()))
    }

    async fn entries(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let from = self.author_filter(inv)?;
        let class = optional_str(inv, "type")?.map(str::to_string);
        self.entries_where(inv, |m| {
            from.as_ref().is_none_or(|a| &m.author == a)
                && class.as_ref().is_none_or(|c| m.types.contains(c))
        })
        .await
    }

    /// Project only the documented metadata predicates from the in-memory index, in the asked
    /// window and within the host's byte budget, which counts each entry's triples as
    /// N-Triples.
    fn entry_metadata(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let as_ld = face(inv, &GRAPH_FACES)? == JSON_LD;
        let window = self.page(inv)?;
        let budget = self.host().entries_budget().unwrap_or(usize::MAX);
        let integer = node(rdf::XSD_INTEGER);
        let metadata = |entry: &channel::EntryMeta| {
            let triples = entry_metadata_triples(entry, None)?;
            let size = n_triples_len(&triples);
            Ok((triples, size))
        };
        let fitted = {
            let channel = self.state.channel().read().expect("channel lock");
            let page = window.select(channel.entries().iter());
            fit(
                self.layer(),
                window.cursor(),
                &page,
                budget,
                metadata,
                |(_, size)| *size,
            )?
        };
        let mut triples: Vec<Triple> = Vec::new();
        if let Some(after) = fitted.continue_after {
            triples.push(Triple::new(
                node(inv.request.target.as_str()),
                node(&window.cursor_predicate()),
                Literal::new_typed_literal(after.to_string(), integer.clone()),
            ));
        }
        for (_, (entry, _)) in fitted.kept {
            triples.extend(entry);
        }
        let answer = if as_ld {
            let graph = serde_json::json!({ "@graph": crate::json::expanded(&triples) });
            Representation::new(ReprType::new(JSON_LD), graph.to_string().into_bytes())
        } else {
            let mut text = rdf::to_turtle(&triples);
            if let Some(after) = fitted.continue_after {
                text.insert_str(0, &truncation_comment(budget, window, after));
            }
            turtle(text)
        };
        Ok(answer
            .cacheable()
            .depends_on(self.say_thread())
            .depends_on(self.changed_thread()))
    }

    async fn entry(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let as_ld = face(inv, &GRAPH_FACES)? == JSON_LD;
        let id = inv.bindings.get("id").unwrap_or_default();
        let found = {
            let channel = self.state.channel().read().expect("channel lock");
            match channel.get(id) {
                Some(meta) => Some(channel.turtle(meta).map_err(Error::Endpoint)?),
                None => None,
            }
        };
        match found {
            // An entry never changes: cacheable for as long as the layer exists.
            Some(text) => Ok(self.graph_face(text, as_ld).await?.cacheable()),
            None => {
                Err(self.not_found(inv, format!("no entry `{id}` in layer `{}`", self.layer())))
            }
        }
    }

    async fn graph(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let slug = inv.bindings.get("slug").unwrap_or_default().to_string();
        self.entries_where(inv, |m| m.slug == slug).await
    }

    async fn latest(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let as_ld = face(inv, &GRAPH_FACES)? == JSON_LD;
        let about = inv.inline_str("about")?;
        let found = {
            let channel = self.state.channel().read().expect("channel lock");
            match channel.latest(about) {
                Some(meta) => Some(channel.turtle(meta).map_err(Error::Endpoint)?),
                None => None,
            }
        };
        match found {
            Some(text) => Ok(self
                .graph_face(text, as_ld)
                .await?
                .cacheable()
                .depends_on(self.say_thread())
                .depends_on(self.changed_thread())),
            None => Err(self.not_found(
                inv,
                format!(
                    "no entry in layer `{}` is about {about} without being superseded",
                    self.layer()
                ),
            )),
        }
    }

    // ---- the tuplespace model --------------------------------------------------------

    /// The thread every read of the layer's entries or tuples also hangs from, which a write
    /// cuts before its event is visible ([`reveal`](Self::reveal)).
    fn changed_thread(&self) -> String {
        changed_thread_of(self.layer())
    }

    /// Before a write makes its event visible (logs it, bumps the signal), and after it has
    /// changed what the layer's reads compute from: cut [`changed_thread_of`] the layer, with
    /// `verb` ([`Changed`]: a `Sink` for say and out, a `Delete` for take and settle), so a
    /// read issued once the event is announced is computed again rather than served from the
    /// cache (ledger #5495). The cut is the kernel's, made after it dispatches a write to that
    /// name under the writer's own capability, so the host is given no authority to cut. A
    /// cut that cannot be made (an invocation no kernel built) is the gap as it was before,
    /// and never fails the write: the kernel still cuts the write's own thread once it returns.
    async fn reveal(&self, inv: &Invocation<'_>, verb: Verb) {
        if self.is_share() {
            return;
        }
        let target = Iri::parse(self.changed_thread()).expect("a layer IRI");
        if let Err(e) = inv.issue(Request::new(verb, target)).await {
            eprintln!(
                "ikigai-layers: layer `{}`: its reads could not be marked changed before the \
                 write's event ({e}); a reader can be served the answer from before it until \
                 the write returns",
                self.layer()
            );
        }
    }

    /// The thread every read of a tuplespace hangs from: the `tuples` door's own IRI, which
    /// the kernel cuts after every Sink (out) and Delete (take) through it.
    fn tuples_thread(&self) -> String {
        format!("{}:tuples", layer_iri(self.layer()))
    }

    /// A store failure is the host's, never the caller's argument.
    fn space_error(&self, e: impl std::fmt::Display) -> Error {
        Error::Endpoint(format!("layer `{}`: its space: {e}", self.layer()))
    }

    /// `out`: drop one tuple, named by its one subject, stamped, admitted by the layer's
    /// closed shapes; answers its subject.
    async fn out(&self, inv: &Invocation<'_>) -> Result<Representation> {
        // The face first, as for `say`.
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        let (dropper, participants) = self.attributed(inv, "out")?;
        // One write at a time on this host, as for `say`.
        let host = self.host();
        let turn = host.turn().await;
        let draft = tuplespace::draft(self.def(), inv.inline_arg("content")?)?;
        if let Some(to) = draft.addressed_to.iter().find(|p| !participants.names(p)) {
            return Err(Error::InvalidArgument {
                name: "content".into(),
                detail: format!(
                    "ik:addressedTo <{to}> names no participant of this host, so nobody could \
                     take the tuple"
                ),
            });
        }
        let space = self.state.tuplespace();
        let answer = |subject: &str| named(subject, as_json);
        // From here to the feed append is one step per layer, as for `say`.
        let _write = self.state.write.lock().await;
        let now = self.record_lapses(inv).await?;
        {
            let index = space.index.read().expect("tuplespace lock");
            match index.lookup(&draft.subject) {
                Lookup::Unknown => {}
                // The same drop again (a retry after a lost reply): one record, answered as
                // the drop it repeats, with no new event.
                Lookup::Pending(meta) if draft.replays(meta, &dropper) => {
                    return Ok(answer(&draft.subject))
                }
                Lookup::Taken(receipt) if draft.replays(&receipt.tuple, &dropper) => {
                    return Ok(answer(&draft.subject))
                }
                _ => {
                    return Err(Error::Conflict(format!(
                        "<{}> already names a tuple of layer `{}` (a subject names one tuple, \
                         pending or taken, for the life of the layer): mint a new one",
                        draft.subject,
                        self.layer()
                    )))
                }
            }
            if let Some(offer) = &draft.offer {
                check_report(self.def(), &index, offer, &dropper, &draft.addressed_to)?;
            }
        }
        let seq = self.settle_feed()?;
        let created = xsd_date_time(now);
        let stamped = draft.stamp(&dropper, &created, seq);
        fits(self.def(), &stamped, self.host().entries_budget())?;
        admit(self.def(), &stamped)?;
        let cid = space
            .store
            .drop_tuple(rdf::to_turtle(&stamped).as_bytes())
            .await
            .map_err(|e| self.space_error(e))?;
        let meta = draft.meta(&cid, &dropper, &created, seq);
        let event = tuplespace::out_event(&meta);
        let subject = draft.subject.clone();
        drop((stamped, draft, turn));
        // Recorded pending, and the reads marked changed, before the event is visible (ledger
        // #5495): whoever the event wakes reads the tuple.
        let recorded = space.record_out(meta);
        self.reveal(inv, Verb::Sink).await;
        let logged = self
            .state
            .feed
            .lock()
            .expect("feed lock")
            .append(event.clone());
        if let Err(e) = logged {
            // Never acknowledged and never logged: take it back out, so the space holds only
            // what the feed records, and its number is free again.
            match space.store.take(&cid).await {
                Ok(_) => {
                    space.unrecord_out(recorded);
                    return Err(Error::Endpoint(e));
                }
                Err(back) => {
                    // Still in the space, so its number is spent (ledger #1218): owed to the
                    // feed, and recorded as the pending tuple it is.
                    self.state.feed.lock().expect("feed lock").owe(event);
                    return Err(Error::Endpoint(format!(
                        "<{}> is dropped, with ik:seq {seq}, but its feed event could not be \
                         logged ({e}) and it could not be taken back ({back}): it is logged \
                         before the layer's next event, or when the host next opens",
                        subject
                    )));
                }
            }
        }
        drop(_write);
        self.host().notify().bump();
        Ok(answer(&subject))
    }

    /// `take`: remove one pending tuple, by its subject, atomically; the receipt naming the
    /// taker is committed before the reply. Answers the tuple as it was taken.
    async fn take(&self, inv: &Invocation<'_>) -> Result<Representation> {
        // The face first: a take answered in a face nobody offers is refused before it takes.
        let as_ld = face(inv, &GRAPH_FACES)? == JSON_LD;
        let (taker, _) = self.attributed(inv, "take")?;
        let subject = take_subject(inv)?;
        let lease = lease_of(self.def(), inv)?;
        if self.def().lease_required && lease.is_none() {
            return Err(Error::InvalidArgument {
                name: "lease".into(),
                detail: format!(
                    "Layer `{}` requires a lease on every take. Give a duration with lease=.",
                    self.layer()
                ),
            });
        }
        let space = self.state.tuplespace();
        let _write = self.state.write.lock().await;
        // A lease that has passed is recorded first, so its tuple is pending below; one that
        // has not is still a take, refused as already taken.
        let now = self.record_lapses(inv).await?;
        let meta: TupleMeta = {
            let index = space.index.read().expect("tuplespace lock");
            match index.lookup(&subject) {
                Lookup::Pending(meta) => meta.clone(),
                Lookup::Taken(receipt) => return Err(already_taken(&subject, receipt)),
                Lookup::Gone => return Err(self.gone(&subject)),
                Lookup::Unknown => {
                    return Err(Error::NotFound(format!(
                        "no tuple <{subject}> in layer `{}`",
                        self.layer()
                    )))
                }
            }
        };
        if self.def().addressed
            && !meta.addressed_to.is_empty()
            && !meta.addressed_to.contains(&taker)
        {
            return Err(Error::Denied(
                format!(
                    "<{subject}> is addressed to {}: in layer `{}` only an addressee takes it",
                    meta.addressed_to
                        .iter()
                        .map(|p| format!("<{p}>"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    self.layer()
                )
                .into(),
            ));
        }
        let seq = self.settle_feed()?;
        // Read the tuple first: its receipt is staged, holding it, before the take.
        let Some(bytes) = space
            .store
            .read(&meta.cid)
            .await
            .map_err(|e| self.space_error(e))?
        else {
            space.record_gone(&subject);
            return Err(self.gone(&subject));
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| self.space_error(format!("tuple {} is not UTF-8", meta.cid)))?;
        let tuple = rdf::parse_turtle(&text).map_err(|e| self.space_error(e))?;
        let time = xsd_date_time(now);
        let id = id::mint(now.as_millis(), seq);
        let until = lease.map(|lease| lease_until(now, lease)).transpose()?;
        let (_, document) = tuplespace::receipt_document(
            self.layer(),
            &id,
            &taker,
            &time,
            seq,
            &subject,
            &tuple,
            meta.attempts + 1,
            until.as_deref(),
        );
        let receipt: Receipt = tuplespace::receipt_of(self.layer(), &document)?;
        space
            .store
            .stage(&meta.cid, &id, &document)
            .map_err(|e| self.space_error(e))?;
        // The atomic step: intray's rename. Losing it here means something other than this
        // host took the tuple (this host's own takers are serialized above).
        match space.store.take(&meta.cid).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                space.store.unstage(&meta.cid, &id);
                space.record_gone(&subject);
                return Err(self.gone(&subject));
            }
            Err(e) => {
                space.store.unstage(&meta.cid, &id);
                return Err(self.space_error(e));
            }
        }
        // The take is done and cannot be undone: whatever the commit and the feed say, it is
        // recorded, and its number is spent (ledger #1218, #1221). A receipt that cannot be
        // committed stays staged, which is a record too: reads fall back to it, and the next
        // open commits it (its tuple has left the space).
        let committed = space.store.commit(&meta.cid, &id);
        // Recorded, and the reads marked changed, before the event is visible (ledger #5495).
        let event = tuplespace::taken_event(&receipt);
        let receipt_iri = receipt.iri.clone();
        space.record_taken(receipt);
        self.reveal(inv, Verb::Delete).await;
        let logged = self.log_stored(event);
        drop(_write);
        let mut failures = Vec::new();
        if let Err(e) = committed {
            failures.push(format!(
                "its receipt could not be committed ({e}), so it is read from where it is \
                 staged and committed when the host next opens"
            ));
        }
        if let Err(e) = logged {
            failures.push(format!(
                "its feed event could not be logged ({e}), so it is logged before the layer's \
                 next event, or when the host next opens"
            ));
        }
        if !failures.is_empty() {
            return Err(Error::Endpoint(format!(
                "<{subject}> is taken by <{taker}> (receipt <{receipt_iri}>, ik:seq {seq}) and \
                 the take stands, but {}",
                failures.join("; and ")
            )));
        }
        self.host().notify().bump();
        // The take stands whatever this answers: a JSON-LD face that failed here (its context
        // was checked when the host opened) leaves the taker reading it back from its receipt.
        self.graph_face(text, as_ld).await
    }

    /// `rd match=` on a layer whose definition does not say `match = true` (ledger #1327).
    fn no_match(&self) -> Error {
        Error::InvalidArgument {
            name: "match".into(),
            detail: format!(
                "layer `{}` does not take match=: its definition does not set `match = true`. \
                 A template is a SPARQL ASK evaluated against every pending tuple; its caller \
                 is answered within the host's time budget, but one the evaluator cannot stop \
                 holds a core until it ends, so a layer opts in only when it trusts its readers \
                 with that; read the pending tuples without one (rd, or rd tuple=) and select \
                 them yourself",
                self.layer()
            ),
        }
    }

    fn gone(&self, subject: &str) -> Error {
        Error::Conflict(format!(
            "<{subject}> is no longer in layer `{}`'s space and has no receipt, \
             so nobody can take it",
            self.layer()
        ))
    }

    /// `rd`: list or read the pending tuples (or, with `state=taken`, the receipts).
    ///
    /// Four faces: `text/plain` and `application/json` LIST (one line, or one JSON object,
    /// per tuple or receipt); `text/turtle` and `application/ld+json` are the GRAPHS. One
    /// tuple (`tuple=`) is always a graph: Turtle under either text face, as before, and
    /// refused as `application/json`, which is a list's face.
    async fn rd(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let state = optional_str(inv, "state")?.unwrap_or("pending");
        let taken = match state {
            "pending" => false,
            "taken" => true,
            other => {
                return Err(Error::InvalidArgument {
                    name: "state".into(),
                    detail: format!("`{other}` is not one of pending, taken"),
                })
            }
        };
        let asked = face(inv, &RD_FACES)?;
        let (after, limit) = forward_page(inv)?;
        let tuple = optional_str(inv, "tuple")?;
        let template = optional_str(inv, "match")?;
        if template.is_some() && !self.def().matching {
            return Err(self.no_match());
        }
        let space = self.state.tuplespace();
        // A held lease past its `until` reads as lapsed, and its tuple as pending, though no
        // lapse is recorded yet: a read computes it and never writes (ledger #4075). A lease
        // is operational time, so reading it leaves the answer cacheable until the `until`.
        let now = inv.operational_now().map(xsd_date_time);
        let now = now.as_deref();
        let before = self.retention_cutoff(inv);
        // Every answer hangs from the tuples thread, and on a leased layer it is fresh until
        // the earliest `until` of a held lease it depends on ([`Fresh`], ledger #4078).
        let answer = |r: Representation, fresh: Fresh, receipts: &[&str]| {
            Ok(self.leased_answer(r, fresh, receipts))
        };
        if let (Some(_), Some(_)) = (tuple, template) {
            return Err(Error::InvalidArgument {
                name: "match".into(),
                detail: "tuple= names one tuple and match= selects by a template: give one".into(),
            });
        }
        if let Some(subject) = tuple {
            if asked == JSON {
                return Err(Error::InvalidArgument {
                    name: "as".into(),
                    detail: format!(
                        "tuple= answers one graph, as {TURTLE} or {JSON_LD}; {JSON} is the \
                         face of a list (rd without tuple=)"
                    ),
                });
            }
            let as_ld = asked == JSON_LD;
            let found = {
                let index = space.index.read().expect("tuplespace lock");
                // Over, its tuple not back yet: read as pending, from the receipt.
                let lapsed = |r: &Receipt| index.returning(r, now);
                // A receipt retention has expired by now reads as gone, though no `sweep`
                // has recorded it yet (ledger #4082).
                let found = match index.lookup(subject) {
                    Lookup::Taken(receipt) if index.expired_at(receipt, before.as_deref()) => {
                        Lookup::Gone
                    }
                    found => found,
                };
                match (taken, found) {
                    (false, Lookup::Pending(meta)) => Ok(Err(Ok(meta.cid.clone()))),
                    (false, Lookup::Taken(receipt)) if lapsed(receipt) => {
                        Ok(Err(Err(receipt.clone())))
                    }
                    (true, Lookup::Taken(receipt)) if lapsed(receipt) => {
                        Err(format!("<{subject}> is pending: nobody has taken it"))
                    }
                    (true, Lookup::Taken(receipt)) => {
                        Ok(Ok((receipt.clone(), Fresh::of(&index, receipt, now))))
                    }
                    (false, Lookup::Taken(receipt)) => Err(format!(
                        "<{subject}> is not pending: <{}> took it at {} (read its receipt with \
                         state=taken)",
                        receipt.taker, receipt.time
                    )),
                    (true, Lookup::Pending(_)) => {
                        Err(format!("<{subject}> is pending: nobody has taken it"))
                    }
                    (_, Lookup::Gone) => Err(format!(
                        "<{subject}> is no longer in the space and has no receipt"
                    )),
                    (_, Lookup::Unknown) => {
                        Err(format!("no tuple <{subject}> in layer `{}`", self.layer()))
                    }
                }
            };
            return match found {
                // Its receipt, fresh until its own lease's `until`, and cut by its settle.
                Ok(Ok((receipt, fresh))) => {
                    let text = space
                        .store
                        .receipt_answer(&receipt, now)
                        .map_err(|e| self.space_error(e))?;
                    answer(self.graph_face(text, as_ld).await?, fresh, &[&receipt.iri])
                }
                // Lapsed, unrecorded: the tuple as its receipt holds it, as it goes back. Its
                // drop back is a write no cut announces, so this answer is not kept.
                Ok(Err(Err(receipt))) => {
                    let text = self.lapsed_tuple(&receipt)?;
                    answer(self.graph_face(text, as_ld).await?, Fresh::Uncached, &[])
                }
                Ok(Err(Ok(cid))) => match space
                    .store
                    .read(&cid)
                    .await
                    .map_err(|e| self.space_error(e))?
                {
                    Some(bytes) => {
                        let text = String::from_utf8(bytes)
                            .map_err(|_| self.space_error(format!("tuple {cid} is not UTF-8")))?;
                        // Pending: only a take ends it, and a take cuts the tuples thread.
                        answer(self.graph_face(text, as_ld).await?, Fresh::Forever, &[])
                    }
                    // Taken a moment ago: the take's own cut ends this answer.
                    None => Err(self.not_found_tuple(inv, format!("<{subject}> was just taken"))),
                },
                Err(why) => Err(self.not_found_tuple(inv, why)),
            };
        }
        let graph_face = asked == TURTLE || asked == JSON_LD;
        if taken {
            if template.is_some() {
                return Err(Error::InvalidArgument {
                    name: "match".into(),
                    detail: "a template matches pending tuples; receipts are read with tuple= or \
                             listed"
                        .into(),
                });
            }
            // Fresh until the earliest `until` among the receipts listed, each cut by its settle.
            let (receipts, fresh): (Vec<Receipt>, Fresh) = {
                let index = space.index.read().expect("tuplespace lock");
                let receipts: Vec<Receipt> = index
                    .receipts()
                    .iter()
                    .filter(|r| r.seq > after && !index.expired_at(r, before.as_deref()))
                    .take(limit as usize)
                    .cloned()
                    .collect();
                let fresh = receipts
                    .iter()
                    .fold(Fresh::Forever, |f, r| f.meet(Fresh::of(&index, r, now)));
                (receipts, fresh)
            };
            let settles: Vec<&str> = receipts
                .iter()
                .filter(|r| r.lease.is_some())
                .map(|r| r.iri.as_str())
                .collect();
            if asked == JSON {
                let listed: Vec<serde_json::Value> = receipts
                    .iter()
                    .map(|r| {
                        let mut listed = serde_json::json!({
                            "seq": r.seq, "time": r.time, "subject": r.tuple.subject,
                            "taker": r.taker, "receipt": r.iri,
                        });
                        if let Some(lease) = &r.lease {
                            listed["attempt"] = r.attempt.into();
                            listed["lease"] = serde_json::json!({
                                "state": lease.word_at(now), "until": lease.until,
                            });
                            // Whether a lapse is recorded yet: its lease file and `returned`.
                            if let Some(recorded) = lease.recorded_at(now) {
                                listed["lease"]["recorded"] = recorded.into();
                            }
                            if let LeaseState::Done {
                                result: Some(result),
                            } = &lease.state
                            {
                                listed["lease"]["result"] = result.clone().into();
                            }
                        }
                        listed
                    })
                    .collect();
                return answer(
                    json_repr(serde_json::json!({
                        "layer": self.layer(),
                        "receipts": listed,
                    })),
                    fresh,
                    &settles,
                );
            }
            let mut out = String::new();
            for r in &receipts {
                if graph_face {
                    out.push_str(
                        &space
                            .store
                            .receipt_answer(r, now)
                            .map_err(|e| self.space_error(e))?,
                    );
                } else {
                    out.push_str(&format!(
                        "{} {} {} {}",
                        r.seq, r.time, r.tuple.subject, r.taker
                    ));
                    // A leased take's standing, as labeled fields, as a sweep's are.
                    if let Some(lease) = &r.lease {
                        out.push_str(&format!(
                            " attempt={} lease={} until={}",
                            r.attempt,
                            lease.word_at(now),
                            lease.until
                        ));
                        // Only in the window between the lapse and its record.
                        if lease.recorded_at(now) == Some(false) {
                            out.push_str(" recorded=no");
                        }
                        if let LeaseState::Done {
                            result: Some(result),
                        } = &lease.state
                        {
                            out.push_str(&format!(" result={result}"));
                        }
                    }
                    out.push('\n');
                }
            }
            return answer(
                if graph_face {
                    self.graph_face(out, asked == JSON_LD).await?
                } else {
                    Representation::new(ReprType::new(TEXT), out.into_bytes())
                },
                fresh,
                &settles,
            );
        }
        // A template's hits: intray ids, and the `ik:seq`s of the lapsed, unrecorded tuples
        // it holds for. A lapsed tuple's bytes are in its receipt, not in intray, so its
        // receipt's copy is a candidate in intray's one evaluation of the template, within
        // the host's one budget (ledger #4081). Its hit is kept by `ik:seq`, so a lapse
        // recorded between the match and the listing below still lists the tuple it put back.
        let matched: Option<(HashSet<String>, HashSet<u64>)> = match template {
            None => None,
            Some(query) => {
                let lapsed: Vec<Receipt> = {
                    let index = space.index.read().expect("tuplespace lock");
                    index.lapsed_unrecorded(now).cloned().collect()
                };
                let mut seqs = HashMap::with_capacity(lapsed.len());
                let mut candidates = Vec::with_capacity(lapsed.len());
                for receipt in &lapsed {
                    // A taken tuple has no intray id (its bytes left the space), so its copy is
                    // named as intray names a tuple, by the hash of the bytes supplied.
                    let copy = self.lapsed_tuple(receipt)?.into_bytes();
                    let id = ikigai_intray::tuple_id(&copy);
                    seqs.insert(id.clone(), receipt.tuple.seq);
                    candidates.push((id, copy));
                }
                let hits: HashSet<String> = space
                    .store
                    .matching_with(query, candidates)?
                    .into_iter()
                    .collect();
                let lapsed_hits = hits.iter().filter_map(|id| seqs.get(id).copied()).collect();
                Some((hits, lapsed_hits))
            }
        };
        let holds = |m: &TupleMeta| {
            matched
                .as_ref()
                .is_none_or(|(ids, seqs)| ids.contains(&m.cid) || seqs.contains(&m.seq))
        };
        // Each pending tuple, with the receipt it is read from when its lease lapsed unrecorded:
        // such a tuple reads as pending at its own `ik:seq`, where it will go back.
        //
        // Any held lease in the layer can bring its tuple back into this listing, so it is
        // fresh until the layer's earliest `until` ([`Index::next_lapse`]). A renew sets
        // `until` to now plus its length, which can be EARLIER than the deadline computed
        // here, and its settle cuts only its receipt's IRI, so the listing also hangs from the
        // IRI of every held lease's receipt: any renew or done settle ends it. A new take cuts
        // the tuples thread.
        let (pending, fresh, held) = {
            let index = space.index.read().expect("tuplespace lock");
            let fresh = if index.lapsed_unrecorded(now).next().is_some() {
                Fresh::Uncached
            } else {
                index.next_lapse().map_or(Fresh::Forever, Fresh::Until)
            };
            let held: Vec<String> = if fresh == Fresh::Uncached {
                Vec::new()
            } else {
                index.held_receipts().map(|r| r.iri.clone()).collect()
            };
            let mut pending: Vec<(TupleMeta, Option<Receipt>)> = index
                .pending()
                .filter(|m| holds(m))
                .map(|m| (m.clone(), None))
                .collect();
            pending.extend(
                index
                    .lapsed_unrecorded(now)
                    .filter(|r| holds(&r.tuple))
                    .map(|r| {
                        let mut meta = r.tuple.clone();
                        meta.attempts = r.attempt;
                        (meta, Some(r.clone()))
                    }),
            );
            pending.sort_by_key(|(m, _)| m.seq);
            let pending: Vec<(TupleMeta, Option<Receipt>)> = pending
                .into_iter()
                .filter(|(m, _)| m.seq > after)
                .take(limit as usize)
                .collect();
            (pending, fresh, held)
        };
        let held: Vec<&str> = held.iter().map(String::as_str).collect();
        if asked == JSON {
            // The list, mirroring the feed's JSON: what the text face says, one object a line.
            let listed: Vec<serde_json::Value> = pending
                .iter()
                .map(|(m, _)| {
                    serde_json::json!({
                        "seq": m.seq, "created": m.created, "subject": m.subject,
                        "dropper": m.dropper,
                    })
                })
                .collect();
            return answer(
                json_repr(serde_json::json!({
                    "layer": self.layer(),
                    "tuples": listed,
                })),
                fresh,
                &held,
            );
        }
        let mut out = String::new();
        for (meta, lapsed) in &pending {
            if graph_face {
                if let Some(receipt) = lapsed {
                    out.push_str(&self.lapsed_tuple(receipt)?);
                // A tuple taken between the index read and here is simply not listed: the
                // take's cut ends this answer.
                } else if let Some(bytes) = space
                    .store
                    .read(&meta.cid)
                    .await
                    .map_err(|e| self.space_error(e))?
                {
                    out.push_str(&String::from_utf8_lossy(&bytes));
                }
            } else {
                out.push_str(&format!(
                    "{} {} {} {}\n",
                    meta.seq, meta.created, meta.subject, meta.dropper
                ));
            }
        }
        answer(
            if graph_face {
                self.graph_face(out, asked == JSON_LD).await?
            } else {
                Representation::new(ReprType::new(TEXT), out.into_bytes())
            },
            fresh,
            &held,
        )
    }

    /// A tuplespace read's answer, cached as `fresh` allows (ledger #4078). It hangs from the
    /// tuples thread, which every out and take cuts, and from the IRI of each receipt in
    /// `receipts`: the kernel cuts only the thread named after a write's own target, so a
    /// settle (a Sink on its receipt) cuts that receipt's thread and not the tuples thread.
    /// A layer with a retention window is not cached: its expiry is not a lease's `until`.
    fn leased_answer(&self, r: Representation, fresh: Fresh, receipts: &[&str]) -> Representation {
        if self.def().retain.is_some() {
            return r;
        }
        let r = match fresh {
            Fresh::Uncached => return r,
            Fresh::Until(deadline) => r.cacheable_until(deadline),
            Fresh::Forever => r.cacheable(),
        };
        receipts.iter().fold(
            r.depends_on(self.tuples_thread())
                .depends_on(self.changed_thread()),
            |r, iri| r.depends_on(*iri),
        )
    }

    /// The tuple a lapsed, unrecorded take holds, as Turtle: what goes back to the space when
    /// the lapse is recorded ([`crate::tuplespace::Tuplespace::return_tuple`]).
    fn lapsed_tuple(&self, receipt: &Receipt) -> Result<String> {
        self.state
            .tuplespace()
            .store
            .taken_tuple(receipt)
            .map(|tuple| rdf::to_turtle(&tuple))
            .map_err(|e| self.space_error(e))
    }

    /// `settle` (a Sink on a receipt): its taker settles a leased take as `done`, naming an
    /// optional `result=` IRI, or `renew`s its lease for another `lease=` from now. A take
    /// whose lease lapsed is refused either, as a Conflict: its tuple went back to the space,
    /// and the next take's result is the one it keeps (ledger #2119).
    async fn settle(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        let (who, _) = self.attributed(inv, "settle")?;
        let id = inv.bindings.get("id").unwrap_or_default().to_string();
        let how = optional_str(inv, "settle")?
            .map(str::trim)
            .ok_or_else(|| Error::MissingArgument("settle".into()))?;
        let result = optional_str(inv, "result")?
            .map(str::trim)
            .filter(|r| !r.is_empty());
        if let Some(result) = result {
            // Stored with the lease and answered with every read of the receipt: bounded as
            // every other write to the layer is.
            if result.len() > self.def().entry_max {
                return Err(Error::InvalidArgument {
                    name: "result".into(),
                    detail: format!(
                        "{} bytes, over layer `{}`'s bound of {}: a result is named by an IRI, \
                         such as the content address of a resource that holds it",
                        result.len(),
                        self.layer(),
                        self.def().entry_max
                    ),
                });
            }
            if oxrdf::NamedNode::new(result).is_err() {
                return Err(Error::InvalidArgument {
                    name: "result".into(),
                    detail: format!(
                        "`{result}` is not an IRI: a result is named by one, such as the \
                         content address of a resource that holds it"
                    ),
                });
            }
        }
        let space = self.state.tuplespace();
        let _write = self.state.write.lock().await;
        let now = self.record_lapses(inv).await?;
        let receipt = space
            .index
            .read()
            .expect("tuplespace lock")
            .receipt(&id)
            .cloned()
            .ok_or_else(|| {
                Error::NotFound(format!("no receipt `{id}` in layer `{}`", self.layer()))
            })?;
        let iri = receipt.iri.clone();
        if receipt.taker != who {
            return Err(Error::Denied(
                format!(
                    "receipt <{iri}> is <{}>'s take: only its taker settles it",
                    receipt.taker
                )
                .into(),
            ));
        }
        let Some(lease) = receipt.lease.clone() else {
            return Err(Error::Conflict(format!(
                "receipt <{iri}> is a final take (taken with no lease=), so there is nothing \
                 to settle"
            )));
        };
        let lapsed = || {
            Error::Conflict(format!(
                "receipt <{iri}>'s lease lapsed at {}, and <{}> went back to the space: a \
                 settle after the lapse is refused, so the tuple keeps one result. Take it \
                 again to work on it",
                lease.until, receipt.tuple.subject
            ))
        };
        let settled = match (how, &lease.state) {
            ("done" | "renew", LeaseState::Lapsed { .. }) => return Err(lapsed()),
            ("done" | "renew", LeaseState::Held)
                if tuplespace::passed(&lease.until, &xsd_date_time(now)) =>
            {
                return Err(lapsed())
            }
            ("done", LeaseState::Done { result: done }) => {
                if done.as_deref() == result {
                    // The same settle again (a retry after a lost reply): the one record.
                    return Ok(named(&iri, as_json));
                }
                return Err(Error::Conflict(format!(
                    "receipt <{iri}> is already settled as done, with {}: a tuple keeps one \
                     result",
                    match done {
                        Some(done) => format!("result <{done}>"),
                        None => "no result".into(),
                    }
                )));
            }
            ("renew", LeaseState::Done { .. }) => {
                return Err(Error::Conflict(format!(
                    "receipt <{iri}> is already settled as done: the take is final, and there \
                     is no lease to renew"
                )))
            }
            ("done", LeaseState::Held) => {
                if let Some(check) = &self.def().result {
                    self.check_result(inv, check, &receipt.taker, result)
                        .await?;
                }
                Lease {
                    until: lease.until.clone(),
                    state: LeaseState::Done {
                        result: result.map(str::to_string),
                    },
                }
            }
            ("renew", LeaseState::Held) => {
                let length = lease_of(self.def(), inv)?
                    .ok_or_else(|| Error::MissingArgument("lease".into()))?;
                Lease {
                    until: lease_until(now, length)?,
                    state: LeaseState::Held,
                }
            }
            (other, _) => {
                return Err(Error::InvalidArgument {
                    name: "settle".into(),
                    detail: format!("`{other}` is not one of done, renew"),
                })
            }
        };
        space
            .store
            .write_lease(&id, &settled)
            .map_err(|e| self.space_error(e))?;
        space.record_lease(&id, settled);
        self.reveal(inv, Verb::Delete).await;
        // A settle logs no event, but a renew can move the layer's next lapse EARLIER (a
        // shorter lease than the one it replaces): the host's signal tells a deployment's lease
        // loop to ask `Host::next_lapse` again (ledger #4077).
        self.host().notify().bump();
        Ok(named(&iri, as_json))
    }

    /// A `settle=done` on a layer with a `[result]` check (ledger #4274): its `result=` must be
    /// an entry of the check's channel, of its class if it names one, that the taker wrote,
    /// read under the taker's own grants.
    async fn check_result(
        &self,
        inv: &Invocation<'_>,
        check: &crate::config::ResultCheck,
        taker: &str,
        result: Option<&str>,
    ) -> Result<()> {
        let Some(result) = result else {
            return Err(Error::MissingArgument("result".into()));
        };
        let found = self
            .referenced_entry(inv, "result", "result", &check.layer, result)
            .await?;
        if let Some(class) = check.class.as_ref().filter(|c| !found.types.contains(*c)) {
            return Err(Error::InvalidArgument {
                name: "result".into(),
                detail: format!(
                    "<{result}> is an entry of layer `{}` that is not a <{class}>: layer `{}` \
                     needs a result of that class",
                    check.layer,
                    self.layer()
                ),
            });
        }
        if found.author.as_deref() != Some(taker) {
            return Err(Error::InvalidArgument {
                name: "result".into(),
                detail: format!(
                    "<{result}> was written by {}, not by this receipt's taker {taker}: a \
                     result names an entry its taker wrote",
                    found.author.as_deref().unwrap_or("nobody the entry names")
                ),
            });
        }
        Ok(())
    }

    /// Read the entry `target` of channel `layer` for a reference check (ledger #4274), under
    /// the CALLER's own capability, never the host's: a writer who cannot read `layer` is
    /// refused for that, and learns nothing about whether `target` exists. `arg` is the
    /// argument a bad target is blamed on, `what` the term that named it.
    async fn referenced_entry(
        &self,
        inv: &Invocation<'_>,
        arg: &str,
        what: &str,
        layer: &str,
        target: &str,
    ) -> Result<Referenced> {
        let bad = |why: String| Error::InvalidArgument {
            name: arg.into(),
            detail: format!("<{what}> names <{target}>, {why}"),
        };
        let prefix = entry_prefix(layer);
        if target
            .strip_prefix(&prefix)
            .is_none_or(|id| id.is_empty() || id.contains([':', '/', '?', '#']))
        {
            return Err(bad(format!(
                "which is no entry IRI of layer `{layer}` (they begin {prefix})"
            )));
        }
        let iri = Iri::parse(target).map_err(|_| bad("which is not an IRI".into()))?;
        let answer = match inv.issue(Request::new(Verb::Source, iri)).await {
            Ok(answer) => answer,
            Err(Error::NotFound(_)) => {
                return Err(bad(format!("which is no entry of layer `{layer}`")))
            }
            Err(Error::Denied(_)) => {
                return Err(Error::Denied(
                    format!(
                        "<{what}> names an entry of layer `{layer}`, and checking it needs \
                         {}, which this request does not hold",
                        layer_cap("read", layer)
                    )
                    .into(),
                ))
            }
            Err(other) => return Err(other),
        };
        let text = String::from_utf8(answer.bytes).map_err(|e| {
            Error::Endpoint(format!("layer `{layer}`: an entry answered no UTF-8: {e}"))
        })?;
        let triples = rdf::parse_turtle(&text).map_err(|e| {
            Error::Endpoint(format!(
                "layer `{layer}`: a stored entry does not parse: {e}"
            ))
        })?;
        let mut found = Referenced::default();
        for t in triples.iter().filter(
            |t| matches!(&t.subject, oxrdf::NamedOrBlankNode::NamedNode(n) if n.as_str() == target),
        ) {
            match t.predicate.as_str() {
                rdf::RDF_TYPE => found
                    .types
                    .extend(rdf::object_iri(&t.object).map(str::to_string)),
                rdf::PROV_ATTRIBUTED => {
                    found.author = rdf::object_iri(&t.object).map(str::to_string)
                }
                _ => {}
            }
        }
        Ok(found)
    }

    /// The retention cutoff a read computes at its instant, `now - retain` as an
    /// `xsd:dateTime`: a receipt out of play taken strictly before it has expired, recorded
    /// or not (ledger #4082). `None` without a window or a clock. The cutoff is operational
    /// time, the kernel's own clock, and the clock is read only on a layer with a window.
    fn retention_cutoff(&self, inv: &Invocation<'_>) -> Option<String> {
        let retain = u64::try_from(self.def().retain?.as_millis()).unwrap_or(u64::MAX);
        let cutoff = inv.operational_now()?.as_millis().checked_sub(retain)?;
        Some(xsd_date_time(ikigai_core::Time::from_millis(cutoff)))
    }

    /// A NotFound that a later out or take can end: it hangs from the tuples thread.
    fn not_found_tuple(&self, inv: &Invocation<'_>, what: String) -> Error {
        inv.depends_on(self.tuples_thread());
        inv.depends_on(self.changed_thread());
        Error::NotFound(what)
    }

    async fn receipt(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let as_ld = face(inv, &GRAPH_FACES)? == JSON_LD;
        let id = inv.bindings.get("id").unwrap_or_default();
        let space = self.state.tuplespace();
        let before = self.retention_cutoff(inv);
        // A receipt retention has expired by now is not found, before any `sweep` records it.
        // Its lease's standing is judged on operational time, as in `rd`.
        let now = inv.operational_now().map(xsd_date_time);
        let found = {
            let index = space.index.read().expect("tuplespace lock");
            index
                .receipt(id)
                .filter(|r| !index.expired_at(r, before.as_deref()))
                .map(|r| (r.clone(), Fresh::of(&index, r, now.as_deref())))
        };
        match found {
            // A receipt changes by its settle, which cuts its own IRI, and a held lease's
            // standing changes at its `until`; a configured window can remove it.
            Some((receipt, fresh)) => {
                let text = space
                    .store
                    .receipt_answer(&receipt, now.as_deref())
                    .map_err(|e| self.space_error(e))?;
                let repr = self.graph_face(text, as_ld).await?;
                Ok(self.leased_answer(repr, fresh, &[&receipt.iri]))
            }
            None => Err(self.not_found_tuple(
                inv,
                format!("no receipt `{id}` in layer `{}`", self.layer()),
            )),
        }
    }
}

/// How long a tuplespace read may be cached (ledger #4078). A read computes a lapse and never
/// writes, so a lapse cuts nothing: it is a scheduled expiry at the lease's `until`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fresh {
    /// Not cached: it shows a lapse whose record or drop back is still owed, which the lease
    /// sweep writes without a cut, at a time nobody knows in advance.
    Uncached,
    /// Fresh until this instant, the earliest `until` of a held lease it depends on.
    Until(ikigai_core::Time),
    /// Fresh until a thread it hangs from is cut.
    Forever,
}

impl Fresh {
    /// How long `receipt`'s standing, as a read at `now` sees it, stays as it is.
    fn of(index: &tuplespace::Index, receipt: &Receipt, now: Option<&str>) -> Fresh {
        if index.returning(receipt, now) {
            return Fresh::Uncached;
        }
        match &receipt.lease {
            Some(Lease {
                until,
                state: LeaseState::Held,
            }) => Fresh::Until(ikigai_core::Time::from_millis(tuplespace::until_millis(
                until,
            ))),
            _ => Fresh::Forever,
        }
    }

    /// The shorter of the two.
    fn meet(self, other: Fresh) -> Fresh {
        match (self, other) {
            (Fresh::Uncached, _) | (_, Fresh::Uncached) => Fresh::Uncached,
            (Fresh::Until(a), Fresh::Until(b)) => Fresh::Until(a.min(b)),
            (Fresh::Until(t), Fresh::Forever) | (Fresh::Forever, Fresh::Until(t)) => {
                Fresh::Until(t)
            }
            (Fresh::Forever, Fresh::Forever) => Fresh::Forever,
        }
    }
}

/// Refuse an entry or a tuple whose stored Turtle (what every answer that holds it counts) is
/// larger than the layer stores of one, [`channel::stored_max`], or than the host's entries
/// budget when that is set and smaller (ledger #4749): `entry_max` bounds the bytes the writer
/// sent, but the host stores it re-serialized and stamped, which can be larger. Measured
/// without writing it out.
fn fits(def: &LayerDef, stamped: &[Triple], budget: Option<usize>) -> Result<()> {
    let max = channel::stored_max(def.entry_max);
    let bound = budget.map_or(max, |budget| budget.min(max));
    let stored = rdf::turtle_len(stamped);
    if stored <= bound {
        return Ok(());
    }
    let (layer, noun) = (
        &def.name,
        match def.model {
            Model::Tuplespace => "tuple",
            _ => "entry",
        },
    );
    let over = match budget {
        Some(budget) if budget <= max && noun == "tuple" => {
            format!("more than this host's entries budget of {budget} bytes, on layer `{layer}`")
        }
        Some(budget) if budget <= max => format!(
            "more than this host's entries budget of {budget} bytes, so no entries answer of \
             layer `{layer}` could hold it"
        ),
        _ => format!(
            "more than the {max} bytes layer `{layer}` stores of one (8 times its bound of {} on \
             what is sent, and at least 65536)",
            def.entry_max
        ),
    };
    Err(channel::invalid(format!(
        "stored, stamped, this {noun} would be {stored} bytes, {over}: send a smaller {noun} \
         (the host stores newlines, quotes and control characters in literals escaped, which \
         can grow them several times, and writes full IRIs in place of your prefixes)"
    )))
}

/// Admission: the stamped entry must conform to the layer's closed shapes, judged by
/// ikigai-shacl's validator, which the host LINKS and calls itself (ledger #1266).
///
/// - Not a sub-request to `urn:shacl:validate`: that endpoint declares no capability, so a
///   door that bound it for admission's sake offered it to every enrolled participant.
///   Called here, it is the host's own step, the way a tuplespace's intray space is, and the
///   door's kernel binds the layer space alone. Nothing reaches the validator but a write
///   the host is admitting, and no authority is involved: validation needs none.
/// - The validator answers a report for data that does NOT conform (`conforms: false`), so
///   admission reads `conforms`, never the absence of an error.
/// - The shapes are the ones the host holds, skolemized, which is exactly what
///   `urn:layer:{layer}:shapes` serves, so the shapes a participant reads are the shapes
///   that judged its entry. They compiled when the host opened ([`crate::Host::open`]).
/// - A failure of the validator itself is the HOST's error, never the writer's bad
///   argument, and nothing is admitted.
fn admit(def: &LayerDef, stamped: &[Triple]) -> Result<()> {
    let report =
        ikigai_shacl::validate_report(&rdf::to_turtle(stamped), &def.shapes).map_err(|e| {
            Error::Endpoint(format!(
                "layer `{}`: admission could not run ({e}); the shapes are the operator's",
                def.name
            ))
        })?;
    if report.conforms {
        return Ok(());
    }
    // The report's JSON face, the one `urn:shacl:validate` answers with `as=application/json`.
    let report = serde_json::to_value(&report).map_err(|e| {
        Error::Endpoint(format!(
            "layer `{}`: the validation report did not serialize: {e}",
            def.name
        ))
    })?;
    Err(Error::InvalidArgument {
        name: "content".into(),
        detail: violations(&def.name, &report),
    })
}

/// At most 20 violations, each cut to 500 characters (a path is a name the writer chose, of any
/// length), and a count of the rest.
fn violations(layer: &str, report: &serde_json::Value) -> String {
    const SHOWN: usize = 20;
    const LENGTH: usize = 500;
    let all = report
        .get("violations")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut lines: Vec<String> = all
        .iter()
        .take(SHOWN)
        .map(|v| {
            let path = v.get("path").and_then(|p| p.as_str()).unwrap_or("(node)");
            let message = v
                .get("message")
                .map(|m| match m {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Object(o) => o
                        .get("value")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let component = v
                .get("component")
                .and_then(|c| c.as_str())
                .map(|c| c.rsplit('#').next().unwrap_or(c))
                .unwrap_or_default();
            let line = format!("{path}: {component} {message}");
            let line = line.trim();
            match line.char_indices().nth(LENGTH) {
                Some((end, _)) => format!("{}…", &line[..end]),
                None => line.to_string(),
            }
        })
        .collect();
    if all.len() > SHOWN {
        lines.push(format!("and {} more", all.len() - SHOWN));
    }
    format!(
        "does not conform to layer `{layer}`'s shapes ({} {}): {}",
        all.len(),
        if all.len() == 1 {
            "violation"
        } else {
            "violations"
        },
        lines.join("; ")
    )
}

/// Who may report on `offer`: only the participant this layer's receipt says took it,
/// otherwise anyone holding `out` could hand back work they never took. And in an addressed
/// layer, the report is addressed to the offer's offerer and nobody else, or nobody who
/// should could take it.
fn check_report(
    def: &LayerDef,
    index: &tuplespace::Index,
    offer: &str,
    reporter: &str,
    addressed_to: &std::collections::BTreeSet<String>,
) -> Result<()> {
    let layer = def.name.as_str();
    let receipt = match index.lookup(offer) {
        Lookup::Taken(receipt) => receipt,
        Lookup::Pending(_) => {
            return Err(Error::Conflict(format!(
                "ik:offer <{offer}> is still pending in layer `{layer}`: take it before \
                 reporting on it"
            )))
        }
        Lookup::Gone | Lookup::Unknown => {
            return Err(Error::InvalidArgument {
                name: "content".into(),
                detail: format!(
                    "ik:offer <{offer}> is no tuple layer `{layer}` has a receipt for, so there \
                     is no take to report on"
                ),
            })
        }
    };
    if receipt.lapsed() {
        return Err(Error::Conflict(format!(
            "ik:offer <{offer}>'s lease lapsed and it went back to the space: a report on a \
             lapsed take is refused, so the offer keeps one result"
        )));
    }
    if receipt.taker != reporter {
        return Err(Error::Denied(
            format!(
                "ik:offer <{offer}> was taken by <{}>: only its taker reports on it",
                receipt.taker
            )
            .into(),
        ));
    }
    let offerer = &receipt.tuple.dropper;
    if def.addressed && (addressed_to.len() != 1 || !addressed_to.contains(offerer)) {
        return Err(Error::InvalidArgument {
            name: "content".into(),
            detail: format!(
                "a report on <{offer}> is addressed to its offerer, <{offerer}>, and nobody else \
                 (ik:addressedTo): in layer `{layer}` only an addressee takes it"
            ),
        });
    }
    Ok(())
}

/// A take of a tuple already taken: a typed Conflict naming who won.
fn already_taken(subject: &str, receipt: &Receipt) -> Error {
    Error::Conflict(format!(
        "<{subject}> was already taken by <{}> at {} (receipt <{}>)",
        receipt.taker, receipt.time, receipt.iri
    ))
}

/// A take's or a renewal's `lease=`: `None` when not given. Refused when the layer sets no
/// `lease_max`, when it is not a lease length ([`crate::config::parse_lease`]), and when it
/// is longer than `lease_max`.
fn lease_of(def: &LayerDef, inv: &Invocation<'_>) -> Result<Option<Duration>> {
    let Some(value) = optional_str(inv, "lease")?.map(str::trim) else {
        return Ok(None);
    };
    let invalid = |detail: String| Error::InvalidArgument {
        name: "lease".into(),
        detail,
    };
    let Some(max) = def.lease_max else {
        return Err(invalid(format!(
            "layer `{}` takes no lease: its definition sets no lease_max, so every take is \
             final",
            def.name
        )));
    };
    let lease = crate::config::parse_lease(value).map_err(invalid)?;
    if lease > max {
        return Err(invalid(format!(
            "lease={value} is longer than layer `{}` allows: a lease is at most {}",
            def.name,
            lease_words(max)
        )));
    }
    Ok(Some(lease))
}

/// A lease length the way `lease_max` writes it, in its largest whole unit.
fn lease_words(lease: Duration) -> String {
    let secs = lease.as_secs();
    match secs {
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3_600 == 0 => format!("{}h", s / 3_600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

/// When a lease of `length` taken at `now` lapses, as `xsd:dateTime`.
fn lease_until(now: ikigai_core::Time, length: Duration) -> Result<String> {
    now.as_millis()
        .checked_add(length.as_millis() as u64)
        .map(|until| xsd_date_time(ikigai_core::Time::from_millis(until)))
        .ok_or_else(|| Error::InvalidArgument {
            name: "lease".into(),
            detail: "the lease would end beyond the millisecond clock's range".into(),
        })
}

/// The tuple a take names: `tuple=`, or the piped or trailing value, which the engine puts
/// in `content` for a Delete (`delete urn:layer:tasks:tuples <subject>`). Empty `content`
/// means not given (an engine `delete` always carries it), and both naming different tuples
/// is refused rather than resolved by picking one.
fn take_subject(inv: &Invocation<'_>) -> Result<String> {
    let named = optional_str(inv, "tuple")?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let piped = match inv.request.args.get("content") {
        None => None,
        Some(_) => Some(
            std::str::from_utf8(inv.inline_arg("content")?)
                .map_err(|_| Error::InvalidArgument {
                    name: "content".into(),
                    detail: "a tuple's subject is not valid UTF-8".into(),
                })?
                .trim(),
        )
        .filter(|s| !s.is_empty()),
    };
    match (named, piped) {
        (Some(a), Some(b)) if a != b => Err(Error::InvalidArgument {
            name: "tuple".into(),
            detail: format!("tuple=<{a}> and the piped <{b}> name different tuples"),
        }),
        (Some(subject), _) | (None, Some(subject)) => Ok(subject.to_string()),
        (None, None) => Err(Error::MissingArgument("tuple".into())),
    }
}

impl LayerEndpoint {
    /// The verb check and the gate, before anything else: `true` when the gate judged the
    /// caller, a certificate's own name, whose answer is then never cached.
    fn admit(&self, inv: &Invocation<'_>) -> Result<bool> {
        let verb = inv.request.verb;
        if !self.action.verbs().contains(&verb) {
            let answered: Vec<String> = self
                .action
                .verbs()
                .iter()
                .map(|v| format!("{v:?}"))
                .collect();
            return Err(Error::Endpoint(format!(
                "layer `{}`'s {} answers {}, not {verb:?}",
                self.layer(),
                self.action.word(),
                answered.join(", ")
            )));
        }
        // Admission is operational time, read only when the gate judges a joined identity.
        match (self.is_share(), inv.capability.principal()) {
            (false, Some(principal)) => self.host().gate(principal, || inv.operational_now()),
            _ => Ok(false),
        }
    }

    /// The answer, once [`admit`](Self::admit) has let the request in.
    async fn answer(&self, inv: &Invocation<'_>) -> Result<Representation> {
        // A write records every due lapse and every retention expiry before it does anything
        // else, under the layer's write lock, in the order they fell due (`record_lapses`,
        // ledgers #4076, #4082); a read never does (ledgers #4075, #4082). A read (Source,
        // Exists, Meta) COMPUTES them instead: a held lease past its `until` reads as lapsed,
        // its tuple as pending and its receipt as `lapsed` with `recorded` false, and a receipt
        // past the retention window is not shown, and nothing is stored (README, "lease" and
        // "retain"). On a layer that retains, every write records them here, before its own
        // handler, so a write that records nothing itself still keeps the feed in time order.
        // Because a read computes the lapse, a lapse is a scheduled expiry and cuts nothing:
        // a leased `rd` and receipt read are cacheable until the earliest `until` they depend
        // on (`Fresh`, `leased_answer`, ledger #4078).
        let writes = matches!(inv.request.verb, Verb::Sink | Verb::Delete);
        if writes && self.def().model == Model::Tuplespace && self.def().retain.is_some() {
            if let Some(now) = inv.now() {
                if self
                    .state
                    .sweep(now)
                    .await
                    .map_err(|e| self.space_error(e))?
                {
                    self.host().notify().bump();
                }
            }
        }
        if self.def().is_feed() && self.action.is_shared_feed_read() {
            return if self.is_share() {
                self.share_read(inv).await
            } else {
                self.front_feed_read(inv).await
            };
        }
        match self.action {
            Action::Definition => self.definition(inv),
            Action::Shapes => Ok(turtle(self.def().shapes.clone()).cacheable()),
            Action::Context => Ok(Representation::new(
                ReprType::new(JSON_LD),
                self.def().context.clone().into_bytes(),
            )
            .cacheable()),
            Action::Feed => self.read_feed(inv).await,
            Action::Say => self.say(inv).await,
            Action::Entries => self.entries(inv).await,
            Action::EntryMetadata => self.entry_metadata(inv),
            Action::Entry => self.entry(inv).await,
            Action::Graph => self.graph(inv).await,
            Action::Latest => self.latest(inv).await,
            Action::Tuples => match inv.request.verb {
                Verb::Sink => self.out(inv).await,
                Verb::Source => self.rd(inv).await,
                Verb::Delete => self.take(inv).await,
                other => Err(Error::Endpoint(format!(
                    "a layer's tuples answer Sink (out), Source (rd) and Delete (take), not \
                     {other:?}"
                ))),
            },
            Action::Receipt => match inv.request.verb {
                Verb::Sink => self.settle(inv).await,
                _ => self.receipt(inv).await,
            },
            Action::Scheme => self.scheme(inv),
            Action::FeedGraph => unreachable!("a feed read, handled above"),
        }
    }
}

#[async_trait]
impl Endpoint for LayerEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        // Admission is per request (ledger #4697): an answer to a certificate's own name is
        // never cached, so the gate (the deny list, the idle lapse and the day of a joined
        // identity's read) runs on every request it makes, and a cache hit cannot skip it.
        let gated = self.admit(inv)?;
        let answer = self.answer(inv).await?;
        Ok(if gated {
            answer.with_expiry(Expiry::Always)
        } else {
            answer
        })
    }

    fn name(&self) -> &str {
        self.action.word()
    }

    fn describe(&self) -> Description {
        let layer = self.layer();
        let cap = layer_cap(self.action.cap_verb(), layer);
        let id = endpoint_id(layer, self.action.word());
        let base = Description::new(id).verb(Verb::Meta).requires(cap);
        match self.action {
            Action::Definition => base
                .title(format!("Layer {layer}"))
                .summary(format!(
                    "Layer `{layer}`'s definition: an ik:Layer (and ik:Feed, for a feed) with \
                     its access model, content byte limit and the IRIs of its shapes, context and feed; a feed's never lists a collaboration. As JSON: layer, \
                     label, model, entry_max (bytes), types, feed, public"
                ))
                .verb(Verb::Source)
                .input(as_spec(&[TURTLE, JSON]))
                .output(TURTLE)
                .output(JSON),
            Action::Shapes => base
                .title(format!("Layer {layer}: shapes"))
                .summary(format!(
                    "The closed SHACL shapes every entry of layer `{layer}` must conform to, \
                     re-serialized with blank nodes named urn:layer:{layer}:shapes:nN"
                ))
                .verb(Verb::Source)
                .output(TURTLE),
            Action::Context => base
                .title(format!("Layer {layer}: context"))
                .summary(format!(
                    "Layer `{layer}`'s egress context: the JSON-LD allowlist of terms that may \
                     cross into it (no @vocab)"
                ))
                .verb(Verb::Source)
                .output(JSON_LD),
            Action::Feed => base
                .title(format!("Layer {layer}: feed"))
                .summary(format!(
                    "Layer `{layer}`'s events after a sequence number (gapless, from 1): one \
                     line per event, `seq time kind iri by`, waiting up to wait= seconds when \
                     there is none yet; kind is the operation (say, out, taken, returned, \
                     sweep), \
                     and an entry's RDF types are read from the entry. The JSON face carries \
                     the last sequence and the feed's epoch, which epoch= names back"
                ))
                .verb(Verb::Source)
                .input(after_spec(
                    "the last sequence number already seen (0 for everything)",
                ))
                .input(epoch_spec())
                .input(wait_spec())
                .input(as_spec(&[TEXT, JSON]))
                .output(TEXT)
                .output(JSON),
            Action::Say => base
                .title(format!("Layer {layer}: say"))
                .summary(format!(
                    "Append one entry to layer `{layer}`, in the caller's own graph: Turtle or \
                     JSON-LD about <urn:layer:new> (or one blank node). The host names it, \
                     stamps who, when and its feed position, admits it only if it conforms to \
                     the layer's closed shapes, and answers its IRI. Append-only: correct an \
                     entry with a new one that ik:supersedes it"
                ))
                .action(say_action(self.def(), layer)),
            Action::FeedGraph => base
                .title(format!("Feed {layer}: graph"))
                .summary(format!(
                    "Feed `{layer}`'s entries as ikigai-feed's RDF form (rss:item, rss:title, \
                     content:encoded, dcterms:issued, dc:creator, dcterms:subject, \
                     dcterms:isPartOf this layer), unioned with its SKOS scheme. RSS holds the newest 100 entries by sequence, newest first, and names the feed as author unless the author opted in"
                ))
                .verb(Verb::Source)
                .input(as_spec(&FEED_GRAPH_FACES))
                .output(TURTLE)
                .output(JSON_LD)
                .output(feeds::RSS),
            Action::Scheme => base
                .title(format!("Feed {layer}: scheme"))
                .summary(format!(
                    "The SKOS concept scheme of feed `{layer}`: its concepts and their \
                     skos:broader hierarchy, which an entry's dcterms:subject must come from. \
                     As JSON: scheme, label, concepts (each @id, prefLabel, notation, \
                     broader), by notation"
                ))
                .verb(Verb::Source)
                .input(as_spec(&[TURTLE, JSON]))
                .output(TURTLE)
                .output(JSON),
            Action::Entries if self.def().is_feed() => base
                .title(format!("Feed {layer}: entries"))
                .summary(format!(
                    "Feed `{layer}`'s entries in feed order, after a sequence number, optionally \
                     from one participant or of one class, or only those whose dcterms:subject \
                     reaches a concept= of its scheme through skos:broader; as=application/atom+xml \
                     answers an Atom 1.0 feed. One shared answer per request, whoever reads"
                ))
                .verb(Verb::Source)
                .input(
                    entries_after_spec(),
                )
                .input(
                    ArgSpec::new("from")
                        .summary("only the entries this publisher said, by its IRI")
                        .class(xsd("anyURI"))
                        .optional(),
                )
                .input(
                    ArgSpec::new("type")
                        .summary("only the entries of this class")
                        .class(xsd("anyURI"))
                        .optional(),
                )
                .input(
                    ArgSpec::new("concept")
                        .summary(
                            "only the entries about these concepts or anything narrower, \
                             comma-separated concept IRIs of this feed's scheme",
                        )
                        .class(xsd("string"))
                        .optional(),
                )
                .input(limit_spec())
                .input(last_spec())
                .group(InputGroup::at_most_one(["after", "last"]))
                .group(InputGroup::at_most_one(["last", "limit"]))
                .input(order_spec())
                .input(before_spec())
                .group(InputGroup::at_most_one(["after", "before"]))
                .group(InputGroup::at_most_one(["last", "before"]))
                .input(omit_spec())
                .input(as_spec(&FEED_ENTRY_FACES))
                .output(TURTLE)
                .output(JSON_LD)
                .output(ATOM),
            Action::Entries => base
                .title(format!("Layer {layer}: entries"))
                .summary(format!(
                    "Layer `{layer}`'s entries in feed order, after a sequence number, \
                     optionally from one participant or of one class"
                ))
                .verb(Verb::Source)
                .input(
                    entries_after_spec(),
                )
                .input(
                    ArgSpec::new("from")
                        .summary("only the entries this participant said, by its IRI")
                        .class(xsd("anyURI"))
                        .optional(),
                )
                .input(
                    ArgSpec::new("type")
                        .summary("only the entries of this class")
                        .class(xsd("anyURI"))
                        .optional(),
                )
                .input(limit_spec())
                .input(last_spec())
                .group(InputGroup::at_most_one(["after", "last"]))
                .group(InputGroup::at_most_one(["last", "limit"]))
                .input(order_spec())
                .input(before_spec())
                .group(InputGroup::at_most_one(["after", "before"]))
                .group(InputGroup::at_most_one(["last", "before"]))
                .input(omit_spec())
                .input(as_spec(&GRAPH_FACES))
                .output(TURTLE)
                .output(JSON_LD),
            Action::EntryMetadata => base
                .title(format!("Layer {layer}: entry metadata"))
                .summary(format!(
                    "Layer `{layer}`'s entry IRIs, sequence numbers, authors, creation times +                     and reply links, in feed order"
                ))
                .verb(Verb::Source)
                .input(
                    entries_after_spec(),
                )
                .input(limit_spec())
                .input(last_spec())
                .group(InputGroup::at_most_one(["after", "last"]))
                .group(InputGroup::at_most_one(["last", "limit"]))
                .input(order_spec())
                .input(before_spec())
                .group(InputGroup::at_most_one(["after", "before"]))
                .group(InputGroup::at_most_one(["last", "before"]))
                .input(as_spec(&GRAPH_FACES))
                .output(TURTLE)
                .output(JSON_LD),
            Action::Entry => base
                .title(format!("Layer {layer}: entry"))
                .summary(format!(
                    "One entry of layer `{layer}`, by id; an entry never changes"
                ))
                .verb(Verb::Source)
                .input(
                    ArgSpec::new("id")
                        .summary("the entry's id, the last segment of its IRI")
                        .class(xsd("string"))
                        .binding(),
                )
                .input(as_spec(&GRAPH_FACES))
                .output(TURTLE)
                .output(JSON_LD),
            Action::Graph => base
                .title(format!("Layer {layer}: author graph"))
                .summary(format!(
                    "One participant's entries in layer `{layer}`, in feed order"
                ))
                .verb(Verb::Source)
                .input(
                    ArgSpec::new("slug")
                        .summary(
                            "the author's graph name: a participant's short name, or \
                             client.{host}.{fingerprint} for a host client",
                        )
                        .class(xsd("string"))
                        .binding(),
                )
                .input(
                    entries_after_spec(),
                )
                .input(limit_spec())
                .input(last_spec())
                .group(InputGroup::at_most_one(["after", "last"]))
                .group(InputGroup::at_most_one(["last", "limit"]))
                .input(order_spec())
                .input(before_spec())
                .group(InputGroup::at_most_one(["after", "before"]))
                .group(InputGroup::at_most_one(["last", "before"]))
                .input(omit_spec())
                .input(as_spec(&GRAPH_FACES))
                .output(TURTLE)
                .output(JSON_LD),
            Action::Latest => base
                .title(format!("Layer {layer}: latest"))
                .summary(format!(
                    "The newest entry of layer `{layer}` about an IRI (by <{}>) that no entry \
                     supersedes",
                    self.def().about
                ))
                .verb(Verb::Source)
                .input(
                    ArgSpec::new("about")
                        .summary("the IRI the entry is about")
                        .class(xsd("anyURI")),
                )
                .input(as_spec(&GRAPH_FACES))
                .output(TURTLE)
                .output(JSON_LD),
            Action::Tuples => {
                let addressed = if self.def().addressed {
                    " This layer is addressed: a tuple carrying ik:addressedTo is taken only by \
                     a participant it names."
                } else {
                    ""
                };
                // `match=` is declared only where the definition allows it (`match = true`), so
                // a layer that refuses it does not offer it (ledger #1327).
                let mut selectors = vec![ArgSpec::new("tuple")
                    .summary("read this tuple (or, with state=taken, its receipt), by its subject")
                    .class(xsd("anyURI"))
                    .optional()];
                let matching = if self.def().matching {
                    selectors.push(
                        ArgSpec::new("match")
                            .summary(
                                "a SPARQL ASK (no SERVICE): list only the pending tuples whose \
                                 graph satisfies it",
                            )
                            .class(xsd("string"))
                            .optional(),
                    );
                    ", those a match= ASK holds for"
                } else {
                    ""
                };
                // `lease=` is declared only where allowed, and required on lease-only layers.
                let lease_required = self.def().lease_required;
                let (leasing, leased): (String, Box<dyn Fn(ActionSpec) -> ActionSpec>) =
                    match self.def().lease_max {
                        None => (String::new(), Box::new(|spec| spec)),
                        Some(max) => (
                            format!(
                                ". {} The lease holds for at most {}: its taker \
                                 settles the receipt (a Sink on it, settle=done) or renews it \
                                 (settle=renew lease=) before it lapses, and a lapsed lease \
                                 returns the tuple to the space, where the next take's receipt \
                                 counts the attempt",
                                if lease_required {
                                    "This layer requires lease= on every take."
                                } else {
                                    "Use lease= for a take that can lapse."
                                },
                                lease_words(max)
                            ),
                            Box::new(move |spec| {
                                let lease = lease_spec(max);
                                spec.input(if lease_required { lease } else { lease.optional() })
                            }),
                        ),
                    };
                base.title(format!("Layer {layer}: tuples"))
                    .summary(format!(
                        "Layer `{layer}`'s tuplespace: out (Sink) drops a tuple named by its one \
                         subject under urn:layer:{layer}:, rd (Source) lists or reads the \
                         pending tuples or, with state=taken, the receipts, and take (Delete) \
                         removes one atomically: exactly one taker wins, and its receipt names \
                         it.{addressed}"
                    ))
                    .action(
                        selectors
                            .into_iter()
                            .fold(
                                ActionSpec::new(Verb::Source).summary(format!(
                                    "rd: the pending tuples in the order they were dropped (one \
                                     line each, `seq time subject dropper`; as=application/json \
                                     the same list as JSON; as=text/turtle or \
                                     application/ld+json the tuples themselves), one by \
                                     tuple={matching}; with state=taken, the receipts instead"
                                )),
                                ActionSpec::input,
                            )
                            .input(
                                ArgSpec::new("state")
                                    .summary(
                                        "pending (the space) or taken (the receipts: who took \
                                         each tuple, and when)",
                                    )
                                    .class(xsd("string"))
                                    .one_of(["pending", "taken"])
                                    .default_value("pending"),
                            )
                            .input(
                                after_spec(
                                    "answer tuples dropped (receipts taken) after this ik:seq \
                                     (default 0)",
                                )
                                .default_value("0"),
                            )
                            .input(
                                ArgSpec::new("limit")
                                    .summary(format!(
                                        "the most tuples or receipts to answer, at most \
                                         {MAX_LIMIT}; page with after="
                                    ))
                                    .class(xsd("nonNegativeInteger"))
                                    .default_value(DEFAULT_LIMIT.to_string()),
                            )
                            .input(as_spec(&RD_FACES))
                            .output(TEXT)
                            .output(TURTLE)
                            .output(JSON)
                            .output(JSON_LD)
                            .requires(layer_cap("read", layer)),
                    )
                    .action(
                        ActionSpec::new(Verb::Sink)
                            .summary(format!(
                                "out: drop one tuple, Turtle or JSON-LD about one subject the \
                                 dropper mints under urn:layer:{layer}: (e.g. \
                                 urn:layer:{layer}:offer:{{ulid}}) and never used before here; \
                                 the host stamps who, when and its feed position, admits it \
                                 only if it conforms to the layer's closed shapes, and answers \
                                 its subject. The same drop sent again is one record"
                            ))
                            .input(
                                ArgSpec::new("content")
                                    .summary(
                                        "the tuple, as Turtle or JSON-LD; never \
                                         prov:wasAttributedTo, dcterms:created or ik:seq, \
                                         which the host stamps",
                                    )
                                    .class(xsd("string")),
                            )
                            .input(as_spec(&[TEXT, JSON]))
                            .output(TEXT)
                            .output(JSON)
                            .requires(layer_cap("out", layer)),
                    )
                    .action(
                        leased(ActionSpec::new(Verb::Delete).summary(format!(
                            "take: remove one pending tuple by its subject, atomically, and \
                             answer it; a tuple already taken is a Conflict naming its taker. \
                             The receipt is written before the reply, so a taker that lost it \
                             reads rd state=taken tuple=<subject>{leasing}"
                        )))
                            .input(
                                ArgSpec::new("tuple")
                                    .summary("the subject of the tuple to take")
                                    .class(xsd("anyURI"))
                                    .optional(),
                            )
                            .input(
                                ArgSpec::new("content")
                                    .summary(
                                        "the subject to take, as the piped or trailing value \
                                         (the same as tuple=; empty = not given)",
                                    )
                                    .class(xsd("string"))
                                    .optional(),
                            )
                            .input(as_spec(&GRAPH_FACES))
                            .output(TURTLE)
                            .output(JSON_LD)
                            .requires(layer_cap("take", layer)),
                    )
            }
            Action::Receipt => {
                let id = || {
                    ArgSpec::new("id")
                        .summary("the receipt's id, the last segment of its IRI")
                        .class(xsd("string"))
                        .binding()
                };
                let Some(max) = self.def().lease_max else {
                    return base
                        .title(format!("Layer {layer}: receipt"))
                        .summary(format!(
                            "One take in layer `{layer}`, by id: who took which tuple, when, \
                             and the tuple as taken; a receipt never changes"
                        ))
                        .verb(Verb::Source)
                        .input(id())
                        .input(as_spec(&GRAPH_FACES))
                        .output(TURTLE)
                        .output(JSON_LD);
                };
                base.title(format!("Layer {layer}: receipt"))
                    .summary(format!(
                        "One take in layer `{layer}`, by id: who took which tuple, when, and \
                         the tuple as taken; a leased take also says its attempt and how its \
                         lease stands (held, done or lapsed), which its taker settles with a \
                         Sink"
                    ))
                    .action(
                        ActionSpec::new(Verb::Source)
                            .summary(
                                "read the receipt: the take, the tuple as taken, and for a \
                                 leased take layers:attempt, layers:leaseUntil, \
                                 layers:leaseState and any layers:leaseResult",
                            )
                            .input(id())
                            .input(as_spec(&GRAPH_FACES))
                            .output(TURTLE)
                            .output(JSON_LD)
                            .requires(layer_cap("read", layer)),
                    )
                    .action(
                        ActionSpec::new(Verb::Sink)
                            .summary(
                                "settle a leased take, its taker only: settle=done (with an \
                                 optional result=) makes the take final; settle=renew lease= \
                                 extends it from now. After the lease lapses either is a \
                                 Conflict: the tuple went back to the space. Answers the \
                                 receipt's IRI",
                            )
                            .input(id())
                            .input(
                                ArgSpec::new("settle")
                                    .summary("done or renew")
                                    .class(xsd("string"))
                                    .one_of(["done", "renew"]),
                            )
                            .input(
                                ArgSpec::new("result")
                                    .summary(
                                        "with settle=done: the IRI of the result, such as the \
                                         content address of a resource that holds it (an \
                                         entry is at most entry_max bytes)",
                                    )
                                    .class(xsd("anyURI"))
                                    .optional(),
                            )
                            .input(lease_spec(max).optional())
                            .input(as_spec(&[TEXT, JSON]))
                            .output(TEXT)
                            .output(JSON)
                            .requires(layer_cap("take", layer)),
                    )
            }
        }
    }
}

/// `urn:layers:feed`: one wait over several layers' feeds, with a cursor vector.
struct MultiFeed {
    host: Arc<Host>,
}

#[async_trait]
impl Endpoint for MultiFeed {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        // A feed wait is never cached; the gate runs on every one (ledger #4697).
        if let Some(principal) = inv.capability.principal() {
            self.host.gate(principal, || inv.now())?;
        }
        let cursor = feed::parse_cursor(inv.inline_str("after")?).map_err(|detail| {
            Error::InvalidArgument {
                name: "after".into(),
                detail,
            }
        })?;
        let wait = wait_of(inv)?;
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        let mut layers: BTreeMap<&str, (&Arc<LayerState>, u64)> = BTreeMap::new();
        for (name, after) in &cursor {
            // An unknown layer and an unheld one are refused alike, so the refusal does
            // not say which layers exist.
            let state = self
                .host
                .layer(name)
                .filter(|_| inv.capability.allows(&layer_cap("feed", name)))
                .ok_or_else(|| {
                    Error::Denied(
                        format!(
                            "no feed grant on layer `{name}` (needs {})",
                            layer_cap("feed", name)
                        )
                        .into(),
                    )
                })?;
            layers.insert(name.as_str(), (state, *after));
        }
        // After the grants, so an epoch refusal never tells an unheld layer exists, and before
        // the heads, since no number from another epoch means anything here.
        let named: Vec<String> = cursor.keys().map(|name| format!("`{name}`")).collect();
        let about = match named.as_slice() {
            [one] => format!("layer {one}"),
            many => format!("layers {}", many.join(", ")),
        };
        check_epoch(inv, &self.host, &about)?;
        for (name, (state, after)) in &layers {
            let last = state.last_seq();
            if *after > last {
                return Err(Error::Conflict(format!(
                    "cursor {name}:{after} is past layer `{name}`'s last event, {last}: \
                     resynchronize that layer from 0"
                )));
            }
        }
        feed::wait_until(self.host.notify(), wait, || {
            layers
                .values()
                .any(|(state, after)| state.last_seq() > *after)
        })
        .await;
        let mut events = Vec::new();
        let mut next = cursor.clone();
        for (name, (state, after)) in &layers {
            for event in state.events_after(*after) {
                next.insert(name.to_string(), event.seq);
                events.push((name.to_string(), event));
            }
        }
        let repr = if as_json {
            let events: Vec<serde_json::Value> = events
                .iter()
                .map(|(layer, e)| {
                    let mut event = serde_json::to_value(e).expect("feed event JSON");
                    event["layer"] = serde_json::json!(layer);
                    event
                })
                .collect();
            let body = serde_json::json!({
                "cursor": feed::format_cursor(&next),
                "epoch": self.host.epoch(),
                "events": events,
            });
            Representation::new(ReprType::new(JSON), body.to_string().into_bytes())
        } else {
            let text: String = events
                .iter()
                .map(|(layer, e)| format!("{layer} {}", e.plain()))
                .collect();
            Representation::new(ReprType::new(TEXT), text.into_bytes())
        };
        Ok(repr)
    }

    fn name(&self) -> &str {
        "layers-feed"
    }

    fn describe(&self) -> Description {
        Description::new("layers-feed")
            .title("Layer feeds")
            .summary(
                "One wait over several layers' feeds: events after a cursor vector \
                 (after=talk:12,tasks:40), one line per event prefixed with its layer, waiting \
                 up to wait= seconds on any of them. Each layer named needs its own exact \
                 urn:cap:layer:feed:{layer}; the JSON face carries the next cursor and the feed's \
                 epoch, which epoch= names back",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .requires(CAP_FEED_FAMILY)
            .input(
                ArgSpec::new("after")
                    .summary("the cursor: layer:seq pairs, comma-separated")
                    .class(xsd("string")),
            )
            .input(epoch_spec())
            .input(wait_spec())
            .input(as_spec(&[TEXT, JSON]))
            .output(TEXT)
            .output(JSON)
    }
}

/// `urn:layer:onboard:status`: what the host saw on its grants layer, applied and refused,
/// and whether its door must be restarted (ledger #2009). Readable by whoever may say on the
/// grants layer: the controller.
struct StatusEndpoint {
    host: Arc<Host>,
    cap: String,
}

#[async_trait]
impl Endpoint for StatusEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        let status = self
            .host
            .onboard_status()
            .ok_or_else(|| Error::Endpoint("this host has no [onboard]".into()))?;
        Ok(if as_json {
            json_repr(serde_json::to_value(&status).map_err(|e| {
                Error::Endpoint(format!("the onboarding status did not serialize: {e}"))
            })?)
        } else {
            Representation::new(ReprType::new(TEXT), status.text().into_bytes())
        })
    }

    fn name(&self) -> &str {
        "onboard-status"
    }

    fn describe(&self) -> Description {
        Description::new("layers-onboard-status")
            .title("Onboarding status")
            .summary(
                "What this host saw on its grants layer: each entitlement applied, revoked, \
                 superseded, expired or refused and why, what is in force by certificate \
                 fingerprint, and whether the door must be restarted",
            )
            .verb(Verb::Source)
            .requires(self.cap.clone())
            .input(as_spec(&[TEXT, JSON]))
            .output(TEXT)
            .output(JSON)
    }
}

/// `urn:layers:participant:name:{name}`: whether `urn:collab:participant:{name}` is in use,
/// answered `true` or `false` to an `Exists` and nothing else (ledger #3316).
///
/// **In use** is exactly what the host's apply would refuse an entitlement naming it for, from
/// a certificate that holds nothing yet: the name is `onboard.controller`, a manifest grants it
/// anything, `enrollment.toml` enrolls a certificate for it, or a current entitlement holds it
/// (in force or expired; a revocation frees it). A name `participants.ttl` lists and nothing
/// grants is free: the host never removes an entitled participant from that file, and a
/// revoked name may be entitled again.
///
/// **Why it exists.** The controller checks a node name when it invites, but the roster
/// (`urn:layers:participants`) is the operator's, and the controller reads only its own
/// collaborations' participants, so a name only another collaboration grants was caught at
/// apply time alone. This answers the one question and lists nothing: one bit per name asked,
/// no collaboration named, so the roster stays private.
///
/// **The capability** is the grants layer's `say`, [`StatusEndpoint`]'s: the host holds it to
/// `onboard.controller` alone (a manifest granting it to anyone else does not open, and no
/// entitlement grants it), so no grant needs a new token and no other participant is offered
/// the question. A request naming a principal must also name the controller; root, naming
/// nobody, is the operator and is answered.
///
/// **Source, the administrator's** (ledger #4307): the same IRI is also the participant atom
/// of the configuration resources ([`admin`]), answering its statements in
/// `participants.ttl` (Turtle) or `{"name", "participant", "types", "label", "onBehalfOf"}`
/// (JSON), under [`CAP_ADMIN_READ`]. It is bound on every host; `Exists` only on one with
/// `[onboard]`.
struct ParticipantName {
    host: Arc<Host>,
    /// The grants layer's `say`, on a host with `[onboard]`: `Exists` is declared only then.
    cap: Option<String>,
}

impl ParticipantName {
    fn in_use(&self, participant: &Participant) -> Result<bool> {
        let iri = participant.iri();
        let controller = &self
            .host
            .onboard_config()
            .expect("bound with [onboard]")
            .controller;
        if iri == controller {
            return Ok(true);
        }
        // Read from the files on every request (enrollment is live), so never cached.
        let participants = self.host.participants().map_err(host_error)?;
        let granted = self
            .host
            .collabs_with(&participants)
            .map_err(host_error)?
            .values()
            .flat_map(|m| &m.mounts)
            .any(|mount| mount.grants.contains_key(participant));
        if granted {
            return Ok(true);
        }
        let enrolled = crate::grants::load_enrolled(self.host.config_dir(), &participants)
            .map_err(host_error)?;
        if enrolled.get(iri).is_some_and(|fps| !fps.is_empty()) {
            return Ok(true);
        }
        let status = self.host.onboard_status().expect("bound with [onboard]");
        Ok(status.held.contains(iri))
    }
}

/// A layer's [`changed_thread_of`]: a write here changes nothing and answers nothing, and the
/// kernel then cuts the name, which every read of the layer's entries and tuples hangs from.
/// A write issues one under its writer's capability before it makes its event visible
/// ([`LayerEndpoint::reveal`]), with the verb whose capability that writer holds: a `Sink`
/// under `say` on a channel, under `out` on a tuplespace, and a `Delete` under `take` (a take
/// and a settle). So a reader cannot empty the layer's cached reads, and the host is given no
/// authority it did not have.
struct Changed {
    layer: String,
    tuplespace: bool,
}

impl Changed {
    /// The capability each verb here requires, or `None` for a verb it does not answer.
    fn cap(&self, verb: Verb) -> Option<String> {
        let word = match (verb, self.tuplespace) {
            (Verb::Sink, false) => "say",
            (Verb::Sink, true) => "out",
            (Verb::Delete, true) => "take",
            _ => return None,
        };
        Some(layer_cap(word, &self.layer))
    }
}

#[async_trait]
impl Endpoint for Changed {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        match self.cap(inv.request.verb) {
            Some(cap) if inv.capability.allows(&cap) => {
                Ok(Representation::new(ReprType::new(TEXT), Vec::new()))
            }
            needed => {
                // Refused, so nothing changed: the kernel must not cut for it.
                inv.nothing_written();
                Err(Error::Denied(
                    format!(
                        "{} is cut by a write on layer `{}`, under the writer's own \
                         capability, and this request is a {:?}{}",
                        changed_thread_of(&self.layer),
                        self.layer,
                        inv.request.verb,
                        needed.map_or(String::new(), |cap| format!(" without {cap}"))
                    )
                    .into(),
                ))
            }
        }
    }

    fn name(&self) -> &str {
        "changed"
    }

    fn describe(&self) -> Description {
        let layer = &self.layer;
        let mut description = Description::new(endpoint_id(layer, "changed"))
            .title(format!("Layer {layer}: changed"))
            .summary(format!(
                "The thread every read of layer `{layer}`'s entries and tuples hangs from: a \
                 write on the layer cuts it before its feed event is visible, so a read issued \
                 once the feed announces a write returns it. A write here changes nothing else \
                 and answers nothing"
            ))
            .verb(Verb::Meta);
        for verb in [Verb::Sink, Verb::Delete] {
            if let Some(cap) = self.cap(verb) {
                description = description.action(
                    ActionSpec::new(verb)
                        .summary(format!(
                            "mark layer `{layer}`'s reads changed; the answer is empty"
                        ))
                        .requires(cap),
                );
            }
        }
        description
    }
}

#[async_trait]
impl Endpoint for ParticipantName {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        if inv.request.verb == Verb::Source {
            return self.statements(inv);
        }
        if inv.request.verb != Verb::Exists {
            return Err(Error::Endpoint(format!(
                "urn:layers:participant:name:{{name}} answers whether a name is in use, true or \
                 false, to an Exists request, and a participant's statements to a Source, and \
                 this request is {:?}: ask with Exists",
                inv.request.verb
            )));
        }
        if self.cap.is_none() {
            // No [onboard]: the question is not bound here, as before the Source shared the IRI.
            return Err(Error::Unresolved(inv.request.target.clone()));
        }
        // The token is the controller's by configuration, and manifests are read live, so the
        // principal is checked too: a token another principal came to hold asks nothing.
        let controller = &self
            .host
            .onboard_config()
            .expect("bound with [onboard]")
            .controller;
        if let Some(principal) = inv.capability.principal() {
            if principal != controller {
                return Err(Error::Denied(
                    format!(
                    "only onboard.controller ({controller}) asks whether a participant name is \
                     in use, and this request is {principal}'s"
                )
                    .into(),
                ));
            }
        }
        let name = inv.bindings.get("name").unwrap_or_default();
        if !crate::name::is_short_name(name) {
            return Err(Error::InvalidArgument {
                name: "name".into(),
                detail: format!(
                    "`{name}` is not a participant short name: lowercase letters, digits and \
                     hyphens, at most {} characters, not starting or ending with a hyphen",
                    crate::name::MAX_SHORT_NAME
                ),
            });
        }
        let participant = Participant::parse(&format!("{}{name}", crate::name::PARTICIPANT_PREFIX))
            .map_err(|e| Error::InvalidArgument {
                name: "name".into(),
                detail: e.to_string(),
            })?;
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        let in_use = self.in_use(&participant)?;
        Ok(if as_json {
            json_repr(serde_json::json!({ "name": name, "inUse": in_use }))
        } else {
            Representation::new(ReprType::new(TEXT), format!("{in_use}\n").into_bytes())
        })
    }

    fn name(&self) -> &str {
        "layers-participant-name"
    }

    fn describe(&self) -> Description {
        let name = || {
            ArgSpec::new("name")
                .summary("the participant's short name, as an entitlement names it")
                .class(xsd("string"))
                .binding()
        };
        let source = ActionSpec::new(Verb::Source)
            .summary(
                "the participant's statements in participants.ttl, for whoever administers \
                 this host: its class, label and for whom it acts, as Turtle or JSON",
            )
            .input(name())
            .input(as_spec(&[TURTLE, JSON]))
            .output(TURTLE)
            .output(JSON)
            .requires(CAP_ADMIN_READ);
        let mut description = Description::new("layers-participant-name")
            .title("Participant name")
            .summary(
                "One participant name. Exists, for the onboarding controller on a host with \
                 [onboard]: true when this host would refuse an entitlement naming it for a new \
                 certificate (it is the controller, a manifest grants it, enrollment.toml \
                 enrolls it, or a current entitlement holds it), false otherwise, one name at a \
                 time, listing nothing. Source, for whoever administers this host: the \
                 participant's statements",
            )
            .verb(Verb::Meta)
            .action(source);
        if let Some(cap) = &self.cap {
            description = description.action(
                ActionSpec::new(Verb::Exists)
                    .summary("whether the name is in use: true or false")
                    .input(name())
                    .input(as_spec(&[TEXT, JSON]))
                    .output(TEXT)
                    .output(JSON)
                    .requires(cap.clone()),
            );
        }
        description
    }
}

impl ParticipantName {
    /// Source: the participant's statements (ledger #4307).
    fn statements(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let name = inv.bindings.get("name").unwrap_or_default();
        if !crate::name::is_short_name(name) {
            return Err(Error::InvalidArgument {
                name: "name".into(),
                detail: format!(
                    "`{name}` is not a participant short name: lowercase letters, digits and \
                     hyphens, at most {} characters, not starting or ending with a hyphen",
                    crate::name::MAX_SHORT_NAME
                ),
            });
        }
        let as_json = face(inv, &[TURTLE, JSON])? == JSON;
        let iri = format!("{}{name}", crate::name::PARTICIPANT_PREFIX);
        let participants =
            crate::config::load_participants(self.host.config_dir()).map_err(host_error)?;
        let Some(member) = participants.members.get(&iri) else {
            return Err(Error::NotFound(format!(
                "participants.ttl names no participant {iri}"
            )));
        };
        let own: Vec<Triple> = participants
            .triples
            .iter()
            .filter(|t| rdf::subject_iri(&t.subject) == Some(iri.as_str()))
            .cloned()
            .collect();
        if !as_json {
            return Ok(turtle(rdf::to_turtle(&own)));
        }
        let on_behalf_of: Vec<&str> = own
            .iter()
            .filter(|t| t.predicate.as_str() == "http://www.w3.org/ns/prov#actedOnBehalfOf")
            .filter_map(|t| rdf::object_iri(&t.object))
            .collect();
        Ok(json_repr(serde_json::json!({
            "name": name,
            "participant": iri,
            "types": member.types,
            "label": member.label,
            "onBehalfOf": on_behalf_of,
        })))
    }
}

/// `urn:layers:participants`: who each principal is.
struct ParticipantsEndpoint {
    host: Arc<Host>,
}

#[async_trait]
impl Endpoint for ParticipantsEndpoint {
    async fn invoke(&self, _inv: &Invocation<'_>) -> Result<Representation> {
        let participants = self.host.participants().map_err(host_error)?;
        // Read from the file on every request (enrollment is live), so never cached.
        Ok(turtle(rdf::to_turtle(&participants.triples)))
    }

    fn name(&self) -> &str {
        "layers-participants"
    }

    fn describe(&self) -> Description {
        Description::new("layers-participants")
            .title("Layer participants")
            .summary(
                "The participants graph: who each principal this host's layers attribute is \
                 (a person, an agent acting for one, or a machine)",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .requires(CAP_PARTICIPANTS)
            .output(TURTLE)
    }
}

/// `urn:layers:join:count`: three aggregate numbers about the joined readers, bound only on a
/// host with a join. Read from the host's records on every request, so never cached.
struct JoinCount {
    host: Arc<Host>,
}

#[async_trait]
impl Endpoint for JoinCount {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let as_json = face(inv, &[TEXT, JSON])? == JSON;
        let now = inv.now().ok_or_else(|| {
            Error::Endpoint(
                "this host gives the kernel no clock, and the join count is taken as of today"
                    .into(),
            )
        })?;
        let counts = self.host.join().expect("bound with a join").counts(now);
        Ok(if as_json {
            json_repr(counts.json())
        } else {
            Representation::new(ReprType::new(TEXT), counts.text().into_bytes())
        })
    }

    fn name(&self) -> &str {
        "layers-join-count"
    }

    fn describe(&self) -> Description {
        Description::new("layers-join-count")
            .title("Joined reader count")
            .summary(
                "Three aggregate numbers, for the operator and the participants it names: the live joined identities, \
                 and those with a read in the last 7 and in the last 30 UTC days (a join \
                 counts as a read on its day). A count under 5, zero included, reads `fewer \
                 than 5`. The numbers are upper bounds on people, since one person may hold \
                 several certificates, and collaborators' enrolled identities are not \
                 counted, since their reads are not recorded",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .requires(CAP_JOIN_COUNT)
            .input(as_spec(&[TEXT, JSON]))
            .output(TEXT)
            .output(JSON)
    }
}

/// `urn:layers:me`: the caller's principal as its door minted it and, when that principal is
/// a participant, who the participants graph says it is and the collaborations whose
/// manifests grant it anything (ledger #1314).
///
/// A client otherwise has no way to learn which principal its door minted for it: gonk's
/// mirror and taker inferred it from the attribution on records they already held, which
/// cannot resolve a take whose reply was lost before the first take (ledger #1313).
///
/// **The capability.** It declares `urn:cap:collab:read:*`, the family every generated
/// grant already holds (each grant carries `urn:cap:collab:read:{name}` for every manifest
/// naming its participant), so no grant needs a new token. A collaboration is listed only
/// when the caller also holds its exact token: what an attenuated capability is answered
/// never exceeds what it could read at `urn:collab:{name}`. Under a generated grant the two
/// lists are the same.
///
/// **No principal is a refusal** (`Denied`), never an empty answer: a door that mints none
/// leaves its caller unable to write anything (every write is attributed), an empty Turtle
/// graph cannot be told from a broken read, and a capability that carries a principal would
/// succeed. Root names nobody, so root is refused too.
struct MeEndpoint {
    host: Arc<Host>,
}

/// One word for what a participant is, from its `rdf:type`s: a machine (`ik:Machine`,
/// itself a `prov:SoftwareAgent`, so checked first), a person (`foaf:Person`), an agent
/// (`prov:SoftwareAgent`), or `other`.
fn kind_of(types: &std::collections::BTreeSet<String>) -> &'static str {
    if types.contains(&rdf::ik_machine()) {
        "machine"
    } else if types.contains(rdf::FOAF_PERSON) {
        "person"
    } else if types.contains(rdf::PROV_SOFTWARE_AGENT) {
        "agent"
    } else {
        "other"
    }
}

#[async_trait]
impl Endpoint for MeEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let principal = inv.capability.principal().ok_or_else(|| {
            Error::Denied(
                "urn:layers:me answers the principal the door minted for the caller, and this \
                 request names nobody (root names nobody either)"
                    .into(),
            )
        })?;
        let as_json = face(inv, &[TURTLE, JSON])? == JSON;
        // Read from the files on every request (enrollment is live), so never cached.
        let participants = self.host.participants().map_err(host_error)?;
        let member = participants.members.get(principal);
        let collabs: Vec<String> = match member {
            None => Vec::new(),
            Some(_) => self
                .host
                .collabs_with(&participants)
                .map_err(host_error)?
                .values()
                .filter(|m| {
                    m.mounts
                        .iter()
                        .any(|mount| mount.grants.keys().any(|p| p.iri() == principal))
                })
                .filter(|m| inv.capability.allows(&collab_cap(&m.name)))
                .map(|m| collab_iri(&m.name))
                .collect(),
        };
        let about: Vec<&Triple> = participants
            .triples
            .iter()
            .filter(|t| rdf::subject_iri(&t.subject) == Some(principal))
            .collect();
        if as_json {
            let acts_for: Vec<&str> = about
                .iter()
                .filter(|t| t.predicate.as_str() == rdf::PROV_ACTED_FOR)
                .filter_map(|t| rdf::object_iri(&t.object))
                .collect();
            let body = serde_json::json!({
                "principal": principal,
                "participant": member.map(|_| principal),
                "kind": member.map(|m| kind_of(&m.types)),
                "types": member.map(|m| m.types.iter().collect::<Vec<_>>()).unwrap_or_default(),
                "label": member.and_then(|m| m.label.as_deref()),
                "actsFor": acts_for,
                "collaborations": collabs,
            });
            return Ok(Representation::new(
                ReprType::new(JSON),
                body.to_string().into_bytes(),
            ));
        }
        let me = node(principal);
        let mut triples = vec![Triple::new(
            node(ME),
            node(rdf::FOAF_PRIMARY_TOPIC),
            me.clone(),
        )];
        triples.extend(about.into_iter().cloned());
        for collab in &collabs {
            let c = node(collab);
            triples.push(Triple::new(
                c.clone(),
                node(rdf::RDF_TYPE),
                node(&rdf::ik_collaboration()),
            ));
            triples.push(Triple::new(c, node(rdf::DCT_CONTRIBUTOR), me.clone()));
        }
        Ok(turtle(rdf::to_turtle(&triples)))
    }

    fn name(&self) -> &str {
        "layers-me"
    }

    fn describe(&self) -> Description {
        Description::new("layers-me")
            .title("Who am I")
            .summary(
                "The caller's principal, as the door that authenticated it minted it (the \
                 subject of urn:layers:me's foaf:primaryTopic), and when it is a participant, \
                 what the participants graph says of it and each collaboration whose manifest \
                 grants it anything (dcterms:contributor); the JSON face adds its kind \
                 (person, agent, machine or other). Readable under any participant's grant; \
                 a request that names no principal is refused",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .requires(CAP_COLLAB_FAMILY)
            .input(as_spec(&[TURTLE, JSON]))
            .output(TURTLE)
            .output(JSON)
    }
}

/// `urn:collab:{name}:participants`: who takes part in one collaboration, the participants
/// graph restricted to the principals its manifest grants anything (ledger #1282).
///
/// The participants graph names every principal the host attributes, across every
/// collaboration, so it is the operator's ([`CAP_PARTICIPANTS`]). This is the slice a
/// participant may read: the same triples, about exactly the principals its own
/// collaboration's manifest already names as contributors, under the manifest's own token.
/// A mirror reads each participant's kind here, and an agent reads for whom it acts.
struct CollabParticipants {
    host: Arc<Host>,
}

#[async_trait]
impl Endpoint for CollabParticipants {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let name = inv.bindings.get("name").unwrap_or_default();
        // As `urn:collab:{name}`: the token is checked before anything is read, so an
        // absent collaboration is refused like an unheld one and the refusal names nothing.
        if !inv.capability.allows(&collab_cap(name)) {
            return Err(Error::Denied(
                format!(
                    "reading collaboration `{name}`'s participants needs {}",
                    collab_cap(name)
                )
                .into(),
            ));
        }
        let participants = self.host.participants().map_err(host_error)?;
        let collabs = self.host.collabs_with(&participants).map_err(host_error)?;
        let manifest = collabs
            .get(name)
            .ok_or_else(|| Error::NotFound(format!("no collaboration `{name}`")))?;
        let manifest = readable_manifest(manifest, &self.host);
        let members: std::collections::BTreeSet<&str> = manifest
            .mounts
            .iter()
            .flat_map(|m| m.grants.keys().map(Participant::iri))
            .collect();
        let slice: Vec<Triple> = participants
            .triples
            .iter()
            .filter(|t| match &t.subject {
                oxrdf::NamedOrBlankNode::NamedNode(n) => members.contains(n.as_str()),
                _ => false,
            })
            .cloned()
            .collect();
        // Read from the files on every request (enrollment is live), so never cached.
        Ok(turtle(rdf::to_turtle(&slice)))
    }

    fn name(&self) -> &str {
        "collab-participants"
    }

    fn describe(&self) -> Description {
        Description::new("collab-participants")
            .title("Collaboration participants")
            .summary(
                "Who takes part in one collaboration: each participant its manifest grants \
                 anything, as the participants graph describes it (a person, an agent and for \
                 whom it acts, or a machine). Needs the manifest's own \
                 urn:cap:collab:read:{name}",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .requires(CAP_COLLAB_FAMILY)
            .input(
                ArgSpec::new("name")
                    .summary("the collaboration's name")
                    .class(xsd("string"))
                    .binding(),
            )
            .output(TURTLE)
    }
}

/// A manifest as a participant may read it: on a feed it mounts, only the publishers are named,
/// so no answer counts or names a feed's readers (ledger #3284).
fn readable_manifest(manifest: &Manifest, host: &Host) -> Manifest {
    let mut readable = manifest.clone();
    for mount in &mut readable.mounts {
        if let Some(feed) = host.layer(&mount.layer).and_then(|s| s.def.feed.as_ref()) {
            mount
                .grants
                .retain(|p, _| feed.publishers.contains(p.iri()));
        }
    }
    readable
}

/// `urn:collab:{name}`: a collaboration's manifest.
struct CollabEndpoint {
    host: Arc<Host>,
}

impl CollabEndpoint {
    fn turtle(manifest: &Manifest) -> String {
        let s = node(&collab_iri(&manifest.name));
        let mut triples = vec![
            Triple::new(
                s.clone(),
                node(rdf::RDF_TYPE),
                node(&rdf::ik_collaboration()),
            ),
            Triple::new(
                s.clone(),
                node(rdf::RDFS_LABEL),
                Literal::new_simple_literal(manifest.label.as_deref().unwrap_or(&manifest.name)),
            ),
        ];
        let mut contributors = std::collections::BTreeSet::new();
        for mount in &manifest.mounts {
            triples.push(Triple::new(
                s.clone(),
                node(rdf::DCT_HAS_PART),
                node(&layer_iri(&mount.layer)),
            ));
            contributors.extend(mount.grants.keys().map(|p| p.iri().to_string()));
        }
        for p in contributors {
            triples.push(Triple::new(s.clone(), node(rdf::DCT_CONTRIBUTOR), node(&p)));
        }
        rdf::to_turtle(&triples)
    }

    fn json(manifest: &Manifest) -> String {
        let mounts: Vec<serde_json::Value> = manifest
            .mounts
            .iter()
            .map(|m| {
                let grants: BTreeMap<&str, Vec<&str>> = m
                    .grants
                    .iter()
                    .map(|(p, verbs)| (p.iri(), verbs.iter().map(String::as_str).collect()))
                    .collect();
                serde_json::json!({ "layer": m.layer, "grants": grants })
            })
            .collect();
        serde_json::json!({
            "collaboration": collab_iri(&manifest.name),
            "label": manifest.label,
            "mounts": mounts,
        })
        .to_string()
    }
}

#[async_trait]
impl Endpoint for CollabEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let name = inv.bindings.get("name").unwrap_or_default();
        // The family is declared; the manifest's own token is checked here, and an absent
        // manifest is refused like an unheld one, so the refusal names nothing.
        if !inv.capability.allows(&collab_cap(name)) {
            return Err(Error::Denied(
                format!("reading collaboration `{name}` needs {}", collab_cap(name)).into(),
            ));
        }
        let collabs = self.host.collabs().map_err(host_error)?;
        let manifest = collabs
            .get(name)
            .ok_or_else(|| Error::NotFound(format!("no collaboration `{name}`")))?;
        let manifest = readable_manifest(manifest, &self.host);
        let repr = if face(inv, &[TURTLE, JSON])? == JSON {
            Representation::new(ReprType::new(JSON), Self::json(&manifest).into_bytes())
        } else {
            turtle(Self::turtle(&manifest))
        };
        Ok(repr)
    }

    fn name(&self) -> &str {
        "collab"
    }

    fn describe(&self) -> Description {
        Description::new("collab")
            .title("Collaboration")
            .summary(
                "A collaboration's manifest: the layers it mounts (dcterms:hasPart) and who \
                 takes part (dcterms:contributor); the JSON face carries each participant's \
                 verbs on each layer. Needs the manifest's own urn:cap:collab:read:{name}",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .requires(CAP_COLLAB_FAMILY)
            .input(
                ArgSpec::new("name")
                    .summary("the collaboration's name")
                    .class(xsd("string"))
                    .binding(),
            )
            .input(as_spec(&[TURTLE, JSON]))
            .output(TURTLE)
            .output(JSON)
    }
}

#[cfg(test)]
mod message_tests {
    use super::violations;

    #[test]
    fn admission_refusal_uses_natural_plurals() {
        for (count, noun) in [
            (0, "violations"),
            (1, "violation"),
            (2, "violations"),
            (21, "violations"),
        ] {
            let report = serde_json::json!({"violations": vec![serde_json::json!({"path": "urn:body", "component": "urn:sh#MinCountConstraintComponent", "message": "a body is required"}); count]});
            let details =
                vec!["urn:body: MinCountConstraintComponent a body is required"; count.min(20)]
                    .join("; ");
            let details = if count > 20 {
                format!("{details}; and 1 more")
            } else {
                details
            };
            assert_eq!(
                violations("talk", &report),
                format!("does not conform to layer `talk`'s shapes ({count} {noun}): {details}")
            );
        }
    }
}
