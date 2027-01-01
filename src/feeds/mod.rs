//! Feed layers (ledger #3284): the host's one shared copy of what a feed answers.
//!
//! A feed is a channel with `feed = true`, read by many and written only by its `publishers`.
//! A door's kernel keys its cache by the caller's whole capability, principal included, so a
//! feed read cached there would be one copy per reader, and `Capability::attenuate` cannot
//! produce a capability that two readers share. So this module holds a kernel of the HOST'S
//! OWN, bound into no space a door serves (the pattern [`crate::json::Egress`] set): a feed's
//! reads run there under the host's authority narrowed to `urn:cap:layer:read:{layer}` with no
//! principal, so one request has one cache entry whoever asked. The door's endpoint checks the
//! caller's own `urn:cap:layer:read:{layer}` first and answers from this copy without keeping
//! one of its own, so nothing is cached per reader.
//!
//! The reads hang from the layer's say thread, which the host cuts after every
//! committed `say` before warming the default `entries` page and the `graph`: the first reader
//! after a publish hits the cache, and read latency says nothing about other readers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use ikigai_core::{
    Capability, Description, Endpoint, Error, Exact, Fallback, Invocation, Kernel, ReprType,
    Representation, Request, Result, Space, Verb,
};
use oxrdf::{Literal, Triple};
use oxrdfio::{RdfFormat, RdfSerializer};

use crate::endpoints;
use crate::host::{Host, LayerState};
use crate::name::{layer_cap, layer_iri};
use crate::rdf::{self, node};

/// The SPARQL CONSTRUCT that lifts a feed's entries to ikigai-feed's form, unioned with its
/// scheme.
pub const GRAPH_QUERY: &str = include_str!("graph.rq");
/// The SPARQL SELECT behind `entries concept=` and the Atom face; see [`entries_query`].
pub const ENTRIES_QUERY: &str = include_str!("entries.rq");
/// The stylesheet that writes the SELECT's rows as an Atom 1.0 document.
pub const ATOM_XSLT: &str = include_str!("atom.xsl");
/// The JSON-LD context of `urn:layer:{layer}:graph`, whatever the layer's own egress context.
pub const GRAPH_CONTEXT: &str = include_str!("graph.context.jsonld");

pub mod standard;

/// The media type of the Atom face.
pub const ATOM: &str = "application/atom+xml";

/// The media type of the feed graph's RSS 2.0 face.
pub const RSS: &str = "application/rss+xml";

const TURTLE: &str = "text/turtle";

/// The resource holding what the graph query reads: the feed's definition, its scheme and every
/// entry. Bound only in the private kernel.
fn source_iri(layer: &str) -> String {
    format!("{}:source", layer_iri(layer))
}

/// The [`ENTRIES_QUERY`] for a concept count and checked integer page bounds.
/// Concept IRIs never enter the query text: issue this query with [`entries_bindings`].
///
/// ```
/// let concepts = vec!["urn:example:c".to_string()];
/// let q = ikigai_layers::feeds::entries_query(&concepts, 3, 7);
/// assert!(!q.contains("urn:example:c"));
/// assert!(q.contains("?wanted0"));
/// assert!(q.contains("FILTER(?seq > 3)"));
/// assert!(q.contains("LIMIT 7"));
/// ```
pub fn entries_query(concepts: &[String], after: u64, limit: u64) -> String {
    query_with(concepts, &format!("?seq > {after}"), limit)
}

/// The [`ENTRIES_QUERY`] for a concept count, answering only the entries whose `ik:seq` is one
/// of `seqs` (ledger #4749): how the Atom face answers exactly the entries its window, its
/// metadata filters and the byte budget kept. Only integers enter the query text.
///
/// ```
/// let q = ikigai_layers::feeds::entries_query_in(&[], &[1, 3, 5]);
/// assert!(q.contains("FILTER(?seq IN (1, 3, 5))"));
/// assert!(q.contains("LIMIT 3"));
/// let none = ikigai_layers::feeds::entries_query_in(&[], &[]);
/// assert!(none.contains("FILTER(false)"));
/// assert!(none.contains("LIMIT 1"));
/// ```
pub fn entries_query_in(concepts: &[String], seqs: &[u64]) -> String {
    let filter = if seqs.is_empty() {
        // Nothing kept: the optional match fails and the one row left describes the feed.
        "false".to_string()
    } else {
        let list: Vec<String> = seqs.iter().map(u64::to_string).collect();
        format!("?seq IN ({})", list.join(", "))
    };
    query_with(concepts, &filter, seqs.len().max(1) as u64)
}

fn query_with(concepts: &[String], seq_filter: &str, limit: u64) -> String {
    let variables: Vec<_> = (0..concepts.len()).map(|i| format!("?wanted{i}")).collect();
    let filter = if variables.is_empty() {
        "true".to_string()
    } else {
        format!(
            "EXISTS {{ ?entry dcterms:subject/(skos:broader|^skos:narrower)* ?ancestor . FILTER(?ancestor IN ({})) }}",
            variables.join(", ")
        )
    };
    ENTRIES_QUERY
        .replace("__WANTED__", &variables.join(" "))
        .replace("__FILTER__", &filter)
        .replace("__SEQ__", seq_filter)
        .replace("__LIMIT__", &limit.to_string())
}

/// RDF term bindings for [`entries_query`], in the SPARQL endpoint's JSON format.
pub fn entries_bindings(concepts: &[String]) -> String {
    let bindings: serde_json::Map<String, serde_json::Value> = concepts
        .iter()
        .enumerate()
        .map(|(i, concept)| {
            (
                format!("wanted{i}"),
                serde_json::json!({"type": "uri", "value": concept}),
            )
        })
        .collect();
    serde_json::Value::Object(bindings).to_string()
}

/// What `ikigai_xslt` turned the SELECT's rows into, or the host's own error.
pub(crate) fn atom_from_rows(rows: &str) -> Result<String> {
    ikigai_xslt::transform_xml(rows, ATOM_XSLT, false)
        .map_err(|e| Error::Endpoint(format!("the feed's Atom stylesheet failed: {e}")))
}

/// Group the CONSTRUCT by subject, with type first so the RDF/XML writer opens
/// typed elements. Only an opted-in author's chosen name crosses into the stylesheet.
pub(crate) fn rss_from_graph(graph: &str, names: &BTreeMap<String, String>) -> Result<String> {
    let mut triples = rdf::parse_turtle(graph).map_err(|e| {
        Error::Endpoint(format!(
            "the feed graph does not parse: {e}. Check the layer's scheme and entries."
        ))
    })?;
    // Select subjects before RDF/XML serialization: scheme predicates need not have XML names.
    let item_subjects: HashSet<_> = triples
        .iter()
        .filter(|t| {
            t.predicate.as_str() == rdf::RDF_TYPE
                && rdf::object_iri(&t.object) == Some("http://purl.org/rss/1.0/item")
        })
        .map(|t| t.subject.clone())
        .collect();
    let mut items: Vec<_> = triples
        .iter()
        .filter_map(|t| {
            if t.predicate.as_str() != "https://ikigai-rs.dev/ns#seq"
                || !item_subjects.contains(&t.subject)
            {
                return None;
            }
            let oxrdf::Term::Literal(seq) = &t.object else {
                return None;
            };
            Some((seq.value().parse::<u64>().ok()?, t.subject.clone()))
        })
        .collect();
    items.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
    items.truncate(100);
    let rank: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(i, (_, subject))| (subject.clone(), i + 1))
        .collect();
    let mut subjects: HashSet<_> = items.into_iter().map(|(_, subject)| subject).collect();
    subjects.extend(
        triples
            .iter()
            .filter(|t| {
                t.predicate.as_str() == rdf::RDF_TYPE
                    && rdf::object_iri(&t.object) == Some("https://ikigai-rs.dev/ns#Feed")
            })
            .map(|t| t.subject.clone()),
    );
    triples.retain_mut(|t| {
        if !subjects.contains(&t.subject) {
            return false;
        }
        if t.predicate.as_str() == "http://purl.org/rss/1.0/modules/content/encoded" {
            if let oxrdf::Term::Literal(body) = &t.object {
                t.object =
                    Literal::new_simple_literal(ikigai_fn::html::html_text(body.value())).into();
            }
        }

        if t.predicate.as_str() == "http://purl.org/dc/elements/1.1/creator" {
            let Some(name) = rdf::object_iri(&t.object).and_then(|iri| names.get(iri)) else {
                return false;
            };
            t.object = Literal::new_simple_literal(name.as_str()).into();
        }
        true
    });
    triples.sort_by(|a, b| {
        rank.get(&a.subject)
            .copied()
            .unwrap_or(0)
            .cmp(&rank.get(&b.subject).copied().unwrap_or(0))
            .then_with(|| rdf::subject_iri(&a.subject).cmp(&rdf::subject_iri(&b.subject)))
            .then_with(|| {
                (a.predicate.as_str() != rdf::RDF_TYPE)
                    .cmp(&(b.predicate.as_str() != rdf::RDF_TYPE))
            })
            .then_with(|| a.predicate.as_str().cmp(b.predicate.as_str()))
            .then_with(|| a.object.to_string().cmp(&b.object.to_string()))
    });
    let failed = |e: std::io::Error| {
        Error::Endpoint(format!(
            "the feed graph cannot be written as RDF/XML: {e}. Request text/turtle instead."
        ))
    };
    let mut writer = RdfSerializer::from_format(RdfFormat::RdfXml).for_writer(Vec::new());
    for t in &triples {
        writer.serialize_triple(t).map_err(failed)?;
    }
    let xml = String::from_utf8(writer.finish().map_err(failed)?).map_err(|e| {
        Error::Endpoint(format!(
            "the feed graph is not UTF-8: {e}. Request text/turtle instead."
        ))
    })?;
    ikigai_xslt::transform_xml(&xml, include_str!("rss.xsl"), false).map_err(|e| {
        Error::Endpoint(format!(
            "the feed's RSS stylesheet failed: {e}. Request text/turtle instead."
        ))
    })
}

/// Every feed layer's one shared copy: the kernel, and how often each layer's reads were
/// computed rather than served from it.
pub(crate) struct FeedShare {
    kernel: Kernel,
    computed: BTreeMap<String, Arc<AtomicU64>>,
}

impl FeedShare {
    /// The share over `layers`' feeds. The kernel holds the host only weakly: the host owns this
    /// kernel, and a strong reference back would keep it, and its state directory's lock, alive
    /// forever.
    pub(crate) fn new(host: Weak<Host>, layers: &BTreeMap<String, Arc<LayerState>>) -> FeedShare {
        let mut computed = BTreeMap::new();
        let mut spaces: Vec<Arc<dyn Space>> = vec![Arc::new(ikigai_sparql::space_with_budget(
            std::time::Duration::from_secs(10),
        ))];
        for (name, state) in layers.iter().filter(|(_, s)| s.def.is_feed()) {
            computed.insert(name.clone(), Arc::new(AtomicU64::new(0)));
            let space = endpoints::feed_share_space(host.clone(), Arc::clone(state)).bind(
                Exact::new(source_iri(name)),
                FeedSource {
                    state: Arc::clone(state),
                },
            );
            spaces.push(Arc::new(space));
        }
        FeedShare {
            kernel: Kernel::new(Arc::new(Fallback::new(spaces))),
            computed,
        }
    }

    /// `layer`'s read token under the host's own authority: no principal, so one request has
    /// one cache entry for every reader.
    fn authority(layer: &str) -> Capability {
        Capability::root().attenuate([layer_cap("read", layer)])
    }

    /// Answer a feed read from the shared copy, computing it only when it is not there.
    pub(crate) async fn read(&self, layer: &str, request: Request) -> Result<Representation> {
        self.kernel.issue(request, &Self::authority(layer)).await
    }

    /// One computation of one of `layer`'s reads (a read served from the copy counts nothing).
    pub(crate) fn count(&self, layer: &str) {
        if let Some(counter) = self.computed.get(layer) {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// How many of `layer`'s reads were computed rather than served from the copy.
    pub(crate) fn computed(&self, layer: &str) -> u64 {
        self.computed
            .get(layer)
            .map_or(0, |c| c.load(Ordering::Relaxed))
    }

    /// A `say` stored on `layer`, its event not yet visible: every answer computed from the
    /// old entries is stale from now (ledger #5495). [`published`](Self::published) warms the
    /// copy once the write is done.
    pub(crate) fn changed(&self, layer: &str) {
        self.kernel.cut(endpoints::say_thread_of(layer));
    }

    /// A `say` committed on `layer`: every answer computed from the old entries is stale, and
    /// the default `entries` page and the `graph` are computed now, so the first reader finds
    /// them. A failed warm costs only that first reader a computation, and the entry stands.
    pub(crate) async fn published(&self, layer: &str) {
        self.kernel.cut(endpoints::say_thread_of(layer));
        for request in [
            endpoints::feed_entries_request(layer),
            endpoints::feed_graph_request(layer),
        ] {
            if let Err(e) = self.read(layer, request).await {
                eprintln!(
                    "ikigai-layers: feed `{layer}`: warming its shared copy after a publish \
                     failed ({e}); the first reader computes it instead"
                );
            }
        }
    }
}

/// `urn:layer:{layer}:source`, private to the [`FeedShare`] kernel: the feed's definition, its
/// scheme and every stored entry as Turtle, for the graph query to read.
struct FeedSource {
    state: Arc<LayerState>,
}

#[async_trait]
impl Endpoint for FeedSource {
    async fn invoke(&self, _inv: &Invocation<'_>) -> Result<Representation> {
        let def = &self.state.def;
        let layer = node(&layer_iri(&def.name));
        let mut about = vec![
            Triple::new(
                layer.clone(),
                node(rdf::RDF_TYPE),
                node(&rdf::ik_feed_class()),
            ),
            Triple::new(
                layer.clone(),
                node(rdf::RDFS_LABEL),
                Literal::new_simple_literal(def.label.as_deref().unwrap_or(&def.name)),
            ),
        ];
        let feed = def
            .feed
            .as_ref()
            .expect("FeedSource is bound only on feed layers");
        if let Some(rights) = &feed.rights {
            about.push(Triple::new(
                layer.clone(),
                node("http://purl.org/dc/elements/1.1/rights"),
                Literal::new_simple_literal(rights.as_str()),
            ));
        }
        if let Some(license) = &feed.license {
            about.push(Triple::new(
                layer,
                node("http://www.iana.org/assignments/relation/license"),
                license.clone(),
            ));
        }
        let mut text = rdf::to_turtle(about.iter());
        text.push_str(&feed.scheme.turtle);
        {
            let channel = self.state.channel().read().expect("channel lock");
            for meta in channel.entries() {
                text.push_str(&channel.turtle(meta).map_err(Error::Endpoint)?);
            }
        }
        Ok(
            Representation::new(ReprType::new(TURTLE), text.into_bytes())
                .cacheable()
                .depends_on(endpoints::say_thread_of(&def.name)),
        )
    }

    fn name(&self) -> &str {
        "feed-source"
    }

    fn describe(&self) -> Description {
        Description::new(format!("layer-{}-feed-source", self.state.def.name))
            .verb(Verb::Source)
            .requires(layer_cap("read", &self.state.def.name))
            .output(TURTLE)
    }
}

#[cfg(test)]
mod tests {
    use super::{atom_from_rows, rss_from_graph};
    use std::collections::BTreeMap;

    // Fixed SELECT rows keep timestamps and entry identifiers stable across engine upgrades.
    const FEED: &str = r#"<binding name="layer"><uri>urn:layer:releases</uri></binding><binding name="feedLabel"><literal>Releases &amp; News</literal></binding>"#;

    fn rows(results: &str) -> String {
        format!(
            r#"<sparql xmlns="http://www.w3.org/2005/sparql-results#"><head/><results>{results}</results></sparql>"#
        )
    }

    #[test]
    fn rss_limits_and_orders_by_numeric_sequence() {
        let mut graph = String::from(
            r#"@prefix ik: <https://ikigai-rs.dev/ns#> .
@prefix rss: <http://purl.org/rss/1.0/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
<urn:layer:releases> a ik:Feed ; rdfs:label "Releases" .
"#,
        );
        for seq in 1..=101 {
            graph.push_str(&format!("<urn:entry:{seq}> a rss:item ; ik:seq {seq} ; dcterms:issued \"2026-10-10T00:00:00Z\" .\n"));
        }
        let xml = rss_from_graph(&graph, &BTreeMap::new()).unwrap();
        assert_eq!(xml.matches("<item>").count(), 100);
        assert!(!xml.contains(">urn:entry:1</guid>"), "{xml}");
        let positions: Vec<_> = (2..=101)
            .rev()
            .map(|seq| xml.find(&format!(">urn:entry:{seq}</guid>")).unwrap())
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{xml}");
    }

    #[test]
    fn an_atom_entry_without_a_body_still_has_content() {
        let xml = rows(&format!(
            r#"<result>{FEED}<binding name="entry"><uri>urn:entry:Empty</uri></binding><binding name="issued"><literal>2026-11-10T12:00:00Z</literal></binding><binding name="creator"><uri>urn:participant:Brian</uri></binding></result>"#
        ));
        let atom = atom_from_rows(&xml).unwrap();
        // RFC 4287 section 4.1.2: content or an alternate link is required.
        assert!(atom.contains("<content type='text'"), "{atom}");
    }

    #[test]
    fn empty_atom_is_byte_stable() {
        let xml = rows(&format!("<result>{FEED}</result>"));
        assert_eq!(
            atom_from_rows(&xml).unwrap(),
            concat!(
                "<feed xmlns='http://www.w3.org/2005/Atom'>",
                "<id>urn:layer:releases</id>",
                "<title>Releases &amp; News</title>",
                "<updated>1970-01-01T00:00:00Z</updated>",
                "</feed>",
            )
        );
    }

    #[test]
    fn populated_atom_is_byte_stable() {
        let xml = rows(&format!(
            r#"<result>{FEED}<binding name="entry"><uri>urn:entry:First</uri></binding><binding name="title"><literal>Release &amp; News</literal></binding><binding name="issued"><literal>2026-11-10T12:00:00Z</literal></binding><binding name="creator"><uri>urn:participant:Brian</uri></binding><binding name="content"><literal>Read &lt;this&gt;.</literal></binding></result><result>{FEED}<binding name="entry"><uri>urn:entry:Second</uri></binding><binding name="issued"><literal>2026-11-10T13:00:00Z</literal></binding><binding name="creator"><uri>urn:participant:Brian</uri></binding></result>"#
        ));
        assert_eq!(
            atom_from_rows(&xml).unwrap(),
            concat!(
                "<feed xmlns='http://www.w3.org/2005/Atom'>",
                "<id>urn:layer:releases</id>",
                "<title>Releases &amp; News</title>",
                "<updated>2026-11-10T13:00:00Z</updated>",
                "<entry>",
                "<id>urn:entry:First</id>",
                "<title>Release &amp; News</title>",
                "<updated>2026-11-10T12:00:00Z</updated>",
                "<published>2026-11-10T12:00:00Z</published>",
                "<author>",
                "<name>urn:participant:Brian</name>",
                "</author>",
                "<content type='text'>Read &lt;this&gt;.</content>",
                "</entry>",
                "<entry>",
                "<id>urn:entry:Second</id>",
                "<title>(untitled)</title>",
                "<updated>2026-11-10T13:00:00Z</updated>",
                "<published>2026-11-10T13:00:00Z</published>",
                "<author>",
                "<name>urn:participant:Brian</name>",
                "</author><content type='text'></content></entry>",
                "</feed>",
            )
        );
    }
}
