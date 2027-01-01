//! Feed layers (ledger #3284): publishers only, hidden membership, one shared copy, a SKOS
//! scheme, the graph, filtered entries, the Atom face and the JSON faces.

#![cfg(feature = "host")]

mod common;

use common::*;
use ikigai_core::{Capability, Error, Verb};
use ikigai_layers::Host;

const LAYER: &str = "releases";
const ENTRIES: &str = "urn:layer:releases:entries";
const GRAPH: &str = "urn:layer:releases:graph";
const SCHEME: &str = "urn:layer:releases:scheme";
const DEFINITION: &str = "urn:layer:releases";
const RELEASE: &str = "urn:example:concept:release";
const PATCH: &str = "urn:example:concept:patch";
const FEATURE: &str = "urn:example:concept:feature";

const FEED_SHAPES: &str = r#"@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix ik: <https://ikigai-rs.dev/ns#> .
@prefix prov: <http://www.w3.org/ns/prov#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .

<urn:example:shape:announcement> a sh:NodeShape ;
  sh:targetClass ik:Message, <urn:example:Special> ;
  sh:closed true ;
  sh:ignoredProperties ( rdf:type ) ;
  sh:property [ sh:path dcterms:title ; sh:minCount 1 ; sh:maxCount 2 ; sh:datatype xsd:string ] ,
              [ sh:path ik:body ; sh:maxCount 1 ; sh:datatype xsd:string ] ,
              [ sh:path dcterms:subject ; sh:nodeKind sh:IRI ] ,
              [ sh:path prov:wasAttributedTo ; sh:minCount 1 ; sh:maxCount 1 ; sh:nodeKind sh:IRI ] ,
              [ sh:path dcterms:created ; sh:minCount 1 ; sh:maxCount 1 ; sh:datatype xsd:dateTime ] ,
              [ sh:path ik:seq ; sh:minCount 1 ; sh:maxCount 1 ; sh:datatype xsd:integer ] .
"#;

const FEED_CONTEXT: &str = r#"{ "@context": {
  "ik": "https://ikigai-rs.dev/ns#",
  "dcterms": "http://purl.org/dc/terms/",
  "title": "dcterms:title",
  "body": "ik:body",
  "subject": { "@id": "dcterms:subject", "@type": "@id" }
} }"#;

const SCHEME_TTL: &str = r#"@prefix skos: <http://www.w3.org/2004/02/skos/core#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
<urn:example:scheme:releases> a skos:ConceptScheme ; rdfs:label "Release types" .
<urn:example:concept:release> a skos:Concept ; skos:prefLabel "Release" ; skos:notation "1" .
<urn:example:concept:patch> a skos:Concept ; skos:prefLabel "Patch" ; skos:notation "1.1" ;
  skos:broader <urn:example:concept:release> .
<urn:example:concept:feature> a skos:Concept ; skos:prefLabel "Feature" ; skos:notation "2" .
"#;

/// A host with the `releases` feed, read by Bobby and Chris and published by Brian.
fn feed_fixture() -> Fixture {
    feed_fixture_with_scheme(SCHEME_TTL)
}

fn feed_fixture_with_scheme(scheme: &str) -> Fixture {
    feed_fixture_with_scheme_and_options(scheme,
        "model = \"channel\"\nlabel = \"Releases\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nshared = [\"audience\"]\nfeed = true\npublic = true\npublishers = [\"brian\"]\nscheme = \"releases.scheme.ttl\"\n",
        "[[mount]]\nlayer = \"releases\"\nbrian = [\"read\", \"feed\", \"say\"]\nbobby = [\"read\", \"feed\"]\nchris = [\"read\"]\n",
    )
    .expect("the feed fixture opens")
}

fn feed_fixture_with(definition: &str, audience: &str) -> Result<Fixture, String> {
    feed_fixture_with_scheme_and_options(SCHEME_TTL, definition, audience)
}

fn feed_fixture_with_scheme_and_options(
    scheme: &str,
    definition: &str,
    audience: &str,
) -> Result<Fixture, String> {
    let config = Scratch::new("config");
    write_config(&config);
    config.write("layers/feed.shapes.ttl", FEED_SHAPES);
    config.write("layers/feed.context.jsonld", FEED_CONTEXT);
    config.write("layers/releases.scheme.ttl", scheme);
    config.write("layers/releases.toml", definition);
    config.write("collabs/audience.toml", audience);
    let state = Scratch::new("state");
    let host =
        Host::open(config.path(), state.path(), &key(config.path())).map_err(|e| e.to_string())?;
    let kernel = kernel_over(&host);
    Ok(Fixture {
        config,
        state,
        host,
        kernel,
    })
}

fn publisher() -> Capability {
    cap(
        &participant("brian"),
        &["urn:cap:layer:read:releases", "urn:cap:layer:say:releases"],
    )
}

fn publish(f: &Fixture, title: &str, concepts: &[&str]) -> String {
    publish_as(f, title, concepts, &publisher())
}

fn publish_as(f: &Fixture, title: &str, concepts: &[&str], author: &Capability) -> String {
    let subjects: String = concepts
        .iter()
        .map(|c| format!(" dcterms:subject <{c}> ;"))
        .collect();
    let content = format!(
        "@prefix ik: <{IK}> .\n@prefix dcterms: <http://purl.org/dc/terms/> .\n\
         <urn:layer:new> a ik:Message ;{subjects} dcterms:title \"{title}\" ; ik:body \"About {title}.\" .\n"
    );
    text(
        &issue(
            &f.kernel,
            Verb::Sink,
            "urn:layer:releases:say",
            &[("content", &content)],
            author,
        )
        .expect("a publisher says"),
    )
}

fn reader(name: &str) -> Capability {
    // Different grants: what a reader holds beyond the read token differs.
    if name == "bobby" {
        cap(
            &participant(name),
            &[
                "urn:cap:layer:read:releases",
                "urn:cap:layer:feed:releases",
                "urn:cap:layer:read:talk",
            ],
        )
    } else {
        cap(&participant(name), &["urn:cap:layer:read:releases"])
    }
}

#[test]
fn a_non_publisher_with_a_say_grant_is_refused_naming_the_feed() {
    let f = feed_fixture();
    let bobby = cap(
        &participant("bobby"),
        &["urn:cap:layer:say:releases", "urn:cap:layer:read:releases"],
    );
    let content = format!(
        "@prefix dcterms: <http://purl.org/dc/terms/> .\n@prefix ik: <{IK}> .\n<urn:layer:new> a ik:Message ; dcterms:title \"nope\" .\n"
    );
    match issue(
        &f.kernel,
        Verb::Sink,
        "urn:layer:releases:say",
        &[("content", &content)],
        &bobby,
    ) {
        Err(Error::Denied(why)) => assert!(
            why.contains("releases") && why.contains("feed"),
            "the refusal names the layer as a feed: {why}"
        ),
        other => panic!("expected Denied, got {other:?}"),
    }
}

#[test]
fn the_grant_generator_refuses_say_on_a_feed_to_a_non_publisher_naming_both() {
    let err = match feed_fixture_with(
        "model = \"channel\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nfeed = true\npublishers = [\"brian\"]\nscheme = \"releases.scheme.ttl\"\n",
        "[[mount]]\nlayer = \"releases\"\nbobby = [\"read\", \"say\"]\n",
    ) {
        Err(e) => e,
        Ok(_) => panic!("a manifest granting say on a feed to a non-publisher must be refused"),
    };
    assert!(
        err.contains("releases") && err.contains("urn:collab:participant:bobby"),
        "the refusal names the feed and the participant: {err}"
    );
}

#[test]
fn a_feed_definition_is_typed_feed_and_names_no_collaboration() {
    let f = feed_fixture();
    let body = source(&f.kernel, DEFINITION, &[], &reader("bobby"));
    assert!(body.contains("https://ikigai-rs.dev/ns#Feed") || body.contains("ik:Feed"));
    assert!(body.contains("ik:Layer") || body.contains("ns#Layer"));
    assert!(
        !body.contains("isPartOf") && !body.contains("urn:collab:audience"),
        "a feed definition names no collaboration: {body}"
    );
}

#[test]
fn no_collaboration_answer_names_a_feeds_readers() {
    let f = feed_fixture();
    let bobby = cap(
        &participant("bobby"),
        &[
            "urn:cap:layer:read:releases",
            "urn:cap:collab:read:audience",
        ],
    );
    let brian_named = "urn:collab:participant:brian";
    for iri in ["urn:collab:audience", "urn:collab:audience:participants"] {
        let body = source(&f.kernel, iri, &[], &bobby);
        assert!(body.contains(brian_named), "the publisher is named: {body}");
        assert!(
            !body.contains("urn:collab:participant:bobby")
                && !body.contains("urn:collab:participant:chris"),
            "{iri} names no reader: {body}"
        );
    }
    let json = source(
        &f.kernel,
        "urn:collab:audience",
        &[("as", "application/json")],
        &bobby,
    );
    assert!(!json.contains("urn:collab:participant:bobby"));
}

#[test]
fn a_plain_channels_definition_still_lists_its_collaborations() {
    let f = feed_fixture();
    let talk = cap(&participant("bobby"), &["urn:cap:layer:read:talk"]);
    let body = source(&f.kernel, "urn:layer:talk", &[], &talk);
    assert!(
        body.contains("isPartOf") || body.contains("hasPart"),
        "{body}"
    );
    assert!(body.contains("urn:collab:bobby"), "{body}");
    assert!(!body.contains("Feed"), "{body}");
}

#[test]
fn two_readers_with_different_grants_share_one_computation_and_answer_byte_identically() {
    let f = feed_fixture();
    publish(&f, "Release 1.0", &[RELEASE]);
    let warmed = f.host.feed_computations(LAYER);

    let bobby = source(&f.kernel, ENTRIES, &[], &reader("bobby"));
    let chris = source(&f.kernel, ENTRIES, &[], &reader("chris"));
    assert_eq!(bobby, chris, "byte-identical answers for different grants");
    assert_eq!(
        f.host.feed_computations(LAYER),
        warmed,
        "a publish warmed the default page, so neither reader computed anything"
    );

    // A page nothing warmed: one miss, whoever comes first.
    let asked = &[("limit", "5")];
    let bobby = source(&f.kernel, ENTRIES, asked, &reader("bobby"));
    let after_first = f.host.feed_computations(LAYER);
    assert_eq!(after_first, warmed + 1, "one computation for the new page");
    let chris = source(&f.kernel, ENTRIES, asked, &reader("chris"));
    assert_eq!(bobby, chris);
    assert_eq!(
        f.host.feed_computations(LAYER),
        after_first,
        "and no second"
    );
}

#[test]
fn a_publish_warms_the_default_page_and_the_graph_and_cuts_the_old_copy() {
    let f = feed_fixture();
    let before = f.host.feed_computations(LAYER);
    let entry = publish(&f, "Release 1.0", &[RELEASE]);
    assert_eq!(
        f.host.feed_computations(LAYER),
        before + 2,
        "the default entries page and the graph are computed once at publish"
    );
    assert!(source(&f.kernel, GRAPH, &[], &reader("chris")).contains("Release 1.0"));
    assert_eq!(f.host.feed_computations(LAYER), before + 2, "already warm");
    let second = publish(&f, "Release 2.0", &[FEATURE]);
    let page = source(&f.kernel, ENTRIES, &[], &reader("bobby"));
    assert!(page.contains(entry.as_str()) && page.contains(second.as_str()));
}

#[test]
fn reading_a_feed_needs_the_callers_own_read_token() {
    let f = feed_fixture();
    publish(&f, "Release 1.0", &[RELEASE]);
    let outsider = cap(&participant("chris"), &["urn:cap:layer:read:talk"]);
    match issue(&f.kernel, Verb::Source, ENTRIES, &[], &outsider) {
        Err(Error::Denied(_) | Error::NotFound(_)) => {}
        other => panic!("a reader without the token is refused, got {other:?}"),
    }
}

#[test]
fn an_entry_subject_outside_the_scheme_is_refused_naming_it() {
    let f = feed_fixture();
    let content = format!(
        "@prefix ik: <{IK}> .\n@prefix dcterms: <http://purl.org/dc/terms/> .\n\
         <urn:layer:new> a ik:Message ; dcterms:title \"bad\" ; dcterms:subject <urn:example:concept:nope> .\n"
    );
    match issue(
        &f.kernel,
        Verb::Sink,
        "urn:layer:releases:say",
        &[("content", &content)],
        &publisher(),
    ) {
        Err(Error::InvalidArgument { detail, .. }) => {
            assert!(detail.contains("urn:example:concept:nope"), "{detail}")
        }
        other => panic!("expected InvalidArgument, got {other:?}"),
    }
}

#[test]
fn the_graph_is_the_ikigai_feed_form_unioned_with_the_scheme() {
    let f = feed_fixture();
    let entry = publish(&f, "Release 1.0", &[PATCH]);
    let body = source(&f.kernel, GRAPH, &[], &reader("bobby"));
    let graph = triples(&body);
    let has = |s: &str, p: &str, o_part: &str| {
        graph.iter().any(|t| {
            t.subject.to_string().contains(s)
                && t.predicate.as_str() == p
                && t.object.to_string().contains(o_part)
        })
    };
    assert!(has(
        &entry,
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
        "http://purl.org/rss/1.0/item"
    ));
    assert!(has(&entry, "http://purl.org/rss/1.0/title", "Release 1.0"));
    assert!(has(
        &entry,
        "http://purl.org/rss/1.0/modules/content/encoded",
        "About Release 1.0"
    ));
    assert!(has(
        &entry,
        "http://purl.org/dc/terms/issued",
        "XMLSchema#dateTime"
    ));
    assert!(has(
        &entry,
        "http://purl.org/dc/elements/1.1/creator",
        "urn:collab:participant:brian"
    ));
    assert!(has(&entry, "http://purl.org/dc/terms/subject", PATCH));
    assert!(has(
        &entry,
        "http://purl.org/dc/terms/isPartOf",
        "urn:layer:releases"
    ));
    assert!(has(
        PATCH,
        "http://www.w3.org/2004/02/skos/core#broader",
        RELEASE
    ));
}

#[test]
fn concept_filter_reaches_narrower_concepts_and_leaves_others_out() {
    let f = feed_fixture();
    let patch = publish(&f, "Patch 1.0.1", &[PATCH]);
    let feature = publish(&f, "Feature x", &[FEATURE]);
    let body = source(
        &f.kernel,
        ENTRIES,
        &[("concept", RELEASE)],
        &reader("bobby"),
    );
    assert!(
        body.contains(&patch),
        "a narrower concept is reached: {body}"
    );
    assert!(!body.contains(&feature), "and one outside is not: {body}");
    let both = source(
        &f.kernel,
        ENTRIES,
        &[("concept", &format!("{FEATURE},{RELEASE}"))],
        &reader("chris"),
    );
    assert!(both.contains(&patch) && both.contains(&feature), "{both}");
}

#[test]
fn an_unknown_concept_is_refused_naming_it() {
    let f = feed_fixture();
    match issue(
        &f.kernel,
        Verb::Source,
        ENTRIES,
        &[("concept", "urn:example:concept:nope")],
        &reader("bobby"),
    ) {
        Err(Error::InvalidArgument { name, detail }) => {
            assert_eq!(name, "concept");
            assert!(detail.contains("urn:example:concept:nope"), "{detail}");
        }
        other => panic!("expected InvalidArgument, got {other:?}"),
    }
}

#[test]
fn the_atom_face_carries_every_element_atom_requires() {
    let f = feed_fixture();
    let entry = publish(&f, "Release 1.0", &[RELEASE]);
    let atom = source(
        &f.kernel,
        ENTRIES,
        &[("as", "application/atom+xml")],
        &reader("bobby"),
    );
    assert!(atom.contains("http://www.w3.org/2005/Atom"), "{atom}");
    assert!(atom.contains("<feed"), "{atom}");
    assert!(atom.contains("<id>urn:layer:releases</id>"), "{atom}");
    assert!(atom.contains("<title>Releases</title>"), "{atom}");
    assert!(atom.contains("<updated>"), "{atom}");
    assert!(atom.contains("<entry>"), "{atom}");
    assert!(atom.contains(&format!("<id>{entry}</id>")), "{atom}");
    assert!(atom.contains("<title>Release 1.0</title>"), "{atom}");
    assert!(atom.contains("<published>"), "{atom}");
    assert!(
        atom.contains("<author><name>urn:collab:participant:brian</name></author>"),
        "{atom}"
    );
    assert!(atom.contains("About Release 1.0."), "{atom}");
    let empty = source(
        &f.kernel,
        ENTRIES,
        &[("as", "application/atom+xml"), ("concept", FEATURE)],
        &reader("chris"),
    );
    assert!(empty.contains("<title>Releases</title>"), "{empty}");
    assert!(!empty.contains("<entry>"), "{empty}");
}

#[test]
fn the_definition_json_is_exactly_its_shape() {
    let f = feed_fixture();
    let body = source(
        &f.kernel,
        DEFINITION,
        &[("as", "application/json")],
        &reader("bobby"),
    );
    let got: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        got,
        serde_json::json!({
            "layer": "releases", "label": "Releases", "model": "channel", "kind": null,
            "types": ["Layer", "Feed"], "feed": true, "public": true, "entry_max": 16384,
        })
    );
    let talk = cap(&participant("bobby"), &["urn:cap:layer:read:talk"]);
    let plain = source(
        &f.kernel,
        "urn:layer:talk",
        &[("as", "application/json")],
        &talk,
    );
    let got: serde_json::Value = serde_json::from_str(&plain).unwrap();
    assert_eq!(
        got,
        serde_json::json!({
            "layer": "talk", "label": "Talk", "model": "channel", "kind": "talk",
            "types": ["Layer"], "feed": false, "public": false, "entry_max": 16384,
        })
    );
}

#[test]
fn the_scheme_json_is_exactly_its_shape_in_notation_order() {
    let f = feed_fixture();
    let body = source(
        &f.kernel,
        SCHEME,
        &[("as", "application/json")],
        &reader("bobby"),
    );
    let got: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        got,
        serde_json::json!({
            "scheme": "urn:example:scheme:releases",
            "label": "Release types",
            "concepts": [
                {"@id": RELEASE, "prefLabel": "Release", "notation": "1", "broader": []},
                {"@id": PATCH, "prefLabel": "Patch", "notation": "1.1", "broader": [RELEASE]},
                {"@id": FEATURE, "prefLabel": "Feature", "notation": "2", "broader": []},
            ],
        })
    );
    let turtle = source(&f.kernel, SCHEME, &[], &reader("bobby"));
    assert!(turtle.contains("ConceptScheme"), "{turtle}");
}

#[test]
fn feed_options_are_refused_where_they_mean_nothing() {
    let cases = [
        (
            "model = \"channel\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nfeed = true\npublishers = [\"brian\"]\npublic_authors = { chris = \"Chris\" }\nscheme = \"releases.scheme.ttl\"\n",
            "Give the publisher's chosen name after opt-in or omit this entry",
        ),
        (
            "model = \"tuplespace\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nfeed = true\n",
            "`feed` is a channel option",
        ),
        (
            "model = \"channel\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\npublishers = [\"brian\"]\n",
            "`publishers` is a feed option",
        ),
        (
            "model = \"channel\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nfeed = true\nscheme = \"releases.scheme.ttl\"\n",
            "needs `publishers",
        ),
        (
            "model = \"channel\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nfeed = true\npublishers = [\"brian\"]\n",
            "needs `scheme",
        ),
        (
            "model = \"channel\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nfeed = true\npublishers = [\"nobody\"]\nscheme = \"releases.scheme.ttl\"\n",
            "does not name",
        ),
    ];
    for (definition, expected) in cases {
        let err = feed_fixture_with(definition, "label = \"empty\"\n")
            .err()
            .unwrap_or_else(|| panic!("should refuse: {definition}"));
        assert!(err.contains(expected), "{expected} in {err}");
    }
}

#[test]
fn an_unmatched_requested_concept_does_not_consume_a_page_slot() {
    let f = feed_fixture();
    let entry = publish(&f, "Release", &[RELEASE]);
    let concepts = format!("{FEATURE},{RELEASE}");
    for face in ["text/turtle", "application/atom+xml"] {
        let page = source(
            &f.kernel,
            ENTRIES,
            &[("concept", &concepts), ("limit", "1"), ("as", face)],
            &reader("bobby"),
        );
        assert!(page.contains(&entry), "{face}: {page}");
    }
}

#[test]
fn concept_and_type_filters_apply_before_the_page_limit() {
    let f = feed_fixture();
    publish(&f, "First", &[RELEASE]);
    let content = format!("@prefix ik: <{IK}> . @prefix dcterms: <http://purl.org/dc/terms/> . <urn:layer:new> a ik:Message, <urn:example:Special> ; dcterms:title \"Second\" ; dcterms:subject <{RELEASE}> .");
    let entry = text(
        &issue(
            &f.kernel,
            Verb::Sink,
            "urn:layer:releases:say",
            &[("content", &content)],
            &publisher(),
        )
        .unwrap(),
    );
    let page = source(
        &f.kernel,
        ENTRIES,
        &[
            ("concept", RELEASE),
            ("type", "urn:example:Special"),
            ("limit", "1"),
        ],
        &reader("bobby"),
    );
    assert!(page.contains(&entry), "{page}");
}

#[test]
fn concept_filter_follows_mixed_hierarchy_directions_transitively() {
    let scheme = SCHEME_TTL.replace(
        "skos:broader <urn:example:concept:release>",
        "skos:narrower <urn:example:concept:feature>",
    ) + "\n<urn:example:concept:release> skos:narrower <urn:example:concept:patch> .";
    let f = feed_fixture_with_scheme(&scheme);
    let entry = publish(&f, "Deep descendant", &[FEATURE]);
    let page = source(
        &f.kernel,
        ENTRIES,
        &[("concept", RELEASE)],
        &reader("bobby"),
    );
    assert!(page.contains(&entry), "{page}");
}

#[test]
fn the_graph_jsonld_preserves_scheme_relationships() {
    let scheme = SCHEME_TTL.to_string() + "\n<urn:example:concept:release> skos:narrower <urn:example:concept:patch> ; skos:exactMatch <urn:other:release> ; skos:closeMatch <urn:other:similar> ; <urn:example:annotation> \"An annotation\"@en .";
    let f = feed_fixture_with_scheme(&scheme);
    publish(&f, "Release", &[RELEASE]);
    publish(&f, "Patch", &[PATCH]);
    let turtle = source(&f.kernel, GRAPH, &[], &reader("bobby"));
    let ld = source(
        &f.kernel,
        GRAPH,
        &[("as", "application/ld+json")],
        &reader("bobby"),
    );
    use oxrdfio::{RdfFormat, RdfParser};
    let expanded: std::collections::HashSet<_> = RdfParser::from_format(RdfFormat::JsonLd {
        profile: Default::default(),
    })
    .for_reader(ld.as_bytes())
    .map(|q| {
        let q = q.unwrap();
        oxrdf::Triple::new(q.subject, q.predicate, q.object)
    })
    .collect();
    let original: std::collections::HashSet<_> = triples(&turtle).into_iter().collect();
    assert_eq!(expanded, original);
}

#[test]
fn a_concept_iri_is_not_rewritten_as_a_query_placeholder() {
    let concept = "urn:example:concept:__AFTER____LIMIT__";
    let scheme = SCHEME_TTL.replace(RELEASE, concept);
    let f = feed_fixture_with_scheme(&scheme);
    let entry = publish(&f, "Placeholder in IRI", &[concept]);
    let page = source(
        &f.kernel,
        ENTRIES,
        &[("concept", concept)],
        &reader("bobby"),
    );
    assert!(page.contains(&entry), "{page}");
}

#[test]
fn hierarchy_cycles_terminate_and_mappings_and_labels_do_not_expand_the_filter() {
    let scheme = SCHEME_TTL.to_string()
        + r#"
<urn:example:concept:release> skos:broader <urn:example:concept:patch> ;
    skos:exactMatch <urn:example:concept:feature> ; skos:closeMatch <urn:other:release> .
<urn:example:concept:feature> skos:prefLabel "Release" .
"#;
    let f = feed_fixture_with_scheme(&scheme);
    let patch = publish(&f, "In cycle", &[PATCH]);
    let unrelated = publish(&f, "Same label and mapping", &[FEATURE]);
    let page = source(
        &f.kernel,
        ENTRIES,
        &[("concept", RELEASE)],
        &reader("bobby"),
    );
    assert!(page.contains(&patch), "{page}");
    assert!(!page.contains(&unrelated), "{page}");
    assert!(matches!(issue(&f.kernel, Verb::Source, ENTRIES,
        &[("concept", "urn:other:release")], &reader("bobby")),
        Err(Error::InvalidArgument { name, .. }) if name == "concept"));
}

#[test]
fn entry_pages_stay_in_sequence_when_a_publish_arrives_between_requests() {
    let f = feed_fixture();
    let first = publish(&f, "First", &[PATCH, RELEASE]);
    let second = publish(&f, "Second", &[RELEASE]);
    let third = publish(&f, "Third", &[PATCH]);
    let concepts = format!("{PATCH},{RELEASE},{FEATURE}");
    for face in ["text/turtle", "application/atom+xml"] {
        let page = source(
            &f.kernel,
            ENTRIES,
            &[("concept", &concepts), ("limit", "2"), ("as", face)],
            &reader("bobby"),
        );
        assert!(
            page.find(&first).unwrap() < page.find(&second).unwrap(),
            "{page}"
        );
        assert!(!page.contains(&third), "{page}");
        if face == "application/atom+xml" {
            assert_eq!(page.matches("<entry>").count(), 2, "{page}");
        }
    }
    let fourth = publish(&f, "Fourth", &[RELEASE]);
    for face in ["text/turtle", "application/atom+xml"] {
        let page = source(
            &f.kernel,
            ENTRIES,
            &[
                ("concept", &concepts),
                ("after", "2"),
                ("limit", "2"),
                ("as", face),
            ],
            &reader("bobby"),
        );
        assert!(
            page.find(&third).unwrap() < page.find(&fourth).unwrap(),
            "{page}"
        );
        assert!(!page.contains(&first) && !page.contains(&second), "{page}");
        let empty = source(
            &f.kernel,
            ENTRIES,
            &[("concept", &concepts), ("after", "4"), ("as", face)],
            &reader("bobby"),
        );
        assert!(!empty.contains(&fourth), "{empty}");
        if face == "application/atom+xml" {
            assert_eq!(page.matches("<entry>").count(), 2, "{page}");
            assert!(empty.contains("<id>urn:layer:releases</id>"), "{empty}");
        }
    }
}

#[test]
fn empty_graph_and_jsonld_faces_describe_the_same_feed_and_scheme() {
    let f = feed_fixture();
    let turtle = source(&f.kernel, GRAPH, &[], &reader("bobby"));
    let ld = source(
        &f.kernel,
        GRAPH,
        &[("as", "application/ld+json")],
        &reader("bobby"),
    );
    let parsed: std::collections::HashSet<_> =
        oxrdfio::RdfParser::from_format(oxrdfio::RdfFormat::JsonLd {
            profile: Default::default(),
        })
        .for_reader(ld.as_bytes())
        .map(|q| {
            let q = q.unwrap();
            oxrdf::Triple::new(q.subject, q.predicate, q.object)
        })
        .collect();
    assert_eq!(parsed, triples(&turtle).into_iter().collect());
    assert!(turtle.contains("urn:layer:releases"));
}

#[test]
fn multiple_titles_do_not_repeat_an_entry_or_consume_its_neighbors_page_slot() {
    let f = feed_fixture();
    let content = format!("@prefix ik: <{IK}> . @prefix dcterms: <http://purl.org/dc/terms/> . <urn:layer:new> a ik:Message ; dcterms:title \"Alpha\", \"Beta\" ; dcterms:subject <{RELEASE}> .");
    let first = text(
        &issue(
            &f.kernel,
            Verb::Sink,
            "urn:layer:releases:say",
            &[("content", &content)],
            &publisher(),
        )
        .unwrap(),
    );
    let second = publish(&f, "Second", &[RELEASE]);
    for face in ["text/turtle", "application/atom+xml"] {
        let page = source(
            &f.kernel,
            ENTRIES,
            &[("concept", RELEASE), ("limit", "2"), ("as", face)],
            &reader("bobby"),
        );
        assert!(
            page.contains(&first) && page.contains(&second),
            "{face}: {page}"
        );
        if face == "application/atom+xml" {
            assert_eq!(page.matches("<entry>").count(), 2, "{page}");
        }
    }
}

#[test]
fn concept_and_author_filters_apply_before_the_page_limit() {
    let f = feed_fixture_with(
        "model = \"channel\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nfeed = true\npublishers = [\"brian\", \"chris\"]\nscheme = \"releases.scheme.ttl\"\n",
        "[[mount]]\nlayer = \"releases\"\nbrian = [\"read\", \"say\"]\nbobby = [\"read\"]\nchris = [\"read\", \"say\"]\n",
    ).unwrap();
    publish(&f, "Brian first", &[RELEASE]);
    let content = format!("@prefix ik: <{IK}> . @prefix dcterms: <http://purl.org/dc/terms/> . <urn:layer:new> a ik:Message ; dcterms:title \"Chris second\" ; dcterms:subject <{RELEASE}> .");
    let chris = cap(&participant("chris"), &["urn:cap:layer:say:releases"]);
    let entry = text(
        &issue(
            &f.kernel,
            Verb::Sink,
            "urn:layer:releases:say",
            &[("content", &content)],
            &chris,
        )
        .unwrap(),
    );
    let page = source(
        &f.kernel,
        ENTRIES,
        &[
            ("concept", RELEASE),
            ("from", &participant("chris")),
            ("limit", "1"),
        ],
        &reader("bobby"),
    );
    assert!(page.contains(&entry), "{page}");
}

// ---- last= and the byte budget on a feed (ledger #4749) -----------------------------------

#[test]
fn last_on_a_feed_counts_back_through_concept_and_type_in_every_face() {
    let f = feed_fixture();
    let first = publish(&f, "First", &[PATCH]);
    let second = publish(&f, "Second", &[FEATURE]);
    let third = publish(&f, "Third", &[RELEASE]);
    let fourth = publish(&f, "Fourth", &[FEATURE]);
    for face in ["text/turtle", "application/ld+json", "application/atom+xml"] {
        // The newest two of the layer.
        let newest = source(
            &f.kernel,
            ENTRIES,
            &[("last", "2"), ("as", face)],
            &reader("bobby"),
        );
        assert!(
            newest.find(&third).unwrap() < newest.find(&fourth).unwrap(),
            "{face}: {newest}"
        );
        assert!(
            !newest.contains(&first) && !newest.contains(&second),
            "{face}: {newest}"
        );
        // The newest two that reach `release`: the patch, then the release, not the features.
        let released = source(
            &f.kernel,
            ENTRIES,
            &[("concept", RELEASE), ("last", "2"), ("as", face)],
            &reader("chris"),
        );
        assert!(
            released.find(&first).unwrap() < released.find(&third).unwrap(),
            "{face}: {released}"
        );
        assert!(
            !released.contains(&second) && !released.contains(&fourth),
            "{face}: {released}"
        );
        let one = source(
            &f.kernel,
            ENTRIES,
            &[("concept", RELEASE), ("last", "1"), ("as", face)],
            &reader("chris"),
        );
        assert!(
            one.contains(&third) && !one.contains(&first),
            "{face}: {one}"
        );
        if face == "application/atom+xml" {
            assert_eq!(newest.matches("<entry>").count(), 2, "{newest}");
            assert_eq!(one.matches("<entry>").count(), 1, "{one}");
        }
    }
    let from = source(
        &f.kernel,
        ENTRIES,
        &[
            ("concept", FEATURE),
            ("from", &participant("brian")),
            ("last", "1"),
        ],
        &reader("bobby"),
    );
    assert!(from.contains(&fourth) && !from.contains(&second), "{from}");
    // Two readers asking the same last= share one computation, as for after=.
    let computed = f.host.feed_computations(LAYER);
    let a = source(&f.kernel, ENTRIES, &[("last", "3")], &reader("bobby"));
    let b = source(&f.kernel, ENTRIES, &[("last", "3")], &reader("chris"));
    assert_eq!(a, b);
    assert_eq!(f.host.feed_computations(LAYER), computed + 1);
}

#[test]
fn the_byte_budget_ends_a_feed_answer_in_every_face_and_says_where_to_continue() {
    let mut f = feed_fixture();
    // About a kilobyte each stored, so a budget (at least entry_max and the stored overhead)
    // holds two and a half.
    let entries: Vec<String> = (1..=3)
        .map(|i| publish(&f, &format!("Entry {i} {}", "x".repeat(900)), &[RELEASE]))
        .collect();
    let sizes: Vec<usize> = entries
        .iter()
        .map(|iri| source(&f.kernel, iri, &[], &reader("bobby")).len())
        .collect();
    let budget = sizes[0] + sizes[1] + sizes[2] / 2;
    with_budget(&mut f, budget);
    let note = format!(
        "Truncated: the next entry would pass this host's entries budget of {budget} bytes. \
         Continue with after=2."
    );
    for args in [vec![], vec![("concept", RELEASE)]] {
        let turtle = source(&f.kernel, ENTRIES, &args, &reader("bobby"));
        assert!(turtle.starts_with(&format!("# {note}\n")), "{turtle}");
        assert!(
            turtle.contains(&entries[1]) && !turtle.contains(&entries[2]),
            "{turtle}"
        );
        let mut atom_args = args.clone();
        atom_args.push(("as", "application/atom+xml"));
        let atom = source(&f.kernel, ENTRIES, &atom_args, &reader("bobby"));
        assert!(atom.contains(&format!("<!-- {note} -->")), "{atom}");
        assert_eq!(atom.matches("<entry>").count(), 2, "{atom}");
        assert!(!atom.contains(&entries[2]), "{atom}");
        // The note sits before the root element, after any XML declaration.
        assert!(
            atom.find("<!--").unwrap() < atom.find("<feed").unwrap(),
            "{atom}"
        );
        let mut rest_args = args.clone();
        rest_args.push(("after", "2"));
        let rest = source(&f.kernel, ENTRIES, &rest_args, &reader("bobby"));
        assert!(
            rest.contains(&entries[2]) && !rest.contains("Truncated"),
            "{rest}"
        );
    }
}

/// Every layer's `entry_max` lowered to 1 byte (a host refuses a budget below its largest plus
/// the stored overhead), then `layers.toml` says `[entries] max_bytes = budget`.
fn with_budget(f: &mut Fixture, budget: usize) {
    assert!(
        budget > ikigai_layers::config::ENTRY_STORED_OVERHEAD,
        "{budget}"
    );
    let dir = f.config.path().join("layers");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let kept: Vec<&str> = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("entry_max"))
            .collect();
        std::fs::write(&path, format!("entry_max = \"1B\"\n{}\n", kept.join("\n"))).unwrap();
    }
    f.config
        .write("layers.toml", &format!("[entries]\nmax_bytes = {budget}\n"));
    f.reopen();
}

/// Publish an entry about `concept` with a body of `pad` bytes.
fn publish_padded(f: &Fixture, title: &str, concept: &str, pad: usize) -> String {
    let content = format!(
        "@prefix ik: <{IK}> .\n@prefix dcterms: <http://purl.org/dc/terms/> .\n\
         <urn:layer:new> a ik:Message ; dcterms:subject <{concept}> ; dcterms:title \"{title}\" ; \
         ik:body \"{}\" .\n",
        "x".repeat(pad)
    );
    text(
        &issue(
            &f.kernel,
            Verb::Sink,
            "urn:layer:releases:say",
            &[("content", &content)],
            &publisher(),
        )
        .unwrap(),
    )
}

/// The entry IRIs an Atom answer holds, in order.
fn atom_entries(atom: &str) -> Vec<String> {
    atom.split("<entry>")
        .skip(1)
        .map(|entry| {
            let start = entry.find("<id>").expect("an entry id") + "<id>".len();
            let end = entry.find("</id>").expect("an entry id");
            entry[start..end].to_string()
        })
        .collect()
}

/// Ten entries, seqs 1..=10: about `release` at the odd ones and `feature` at the even ones.
fn alternating(f: &Fixture, pad: usize) -> Vec<String> {
    (1..=10)
        .map(|i| {
            let concept = if i % 2 == 1 { RELEASE } else { FEATURE };
            publish_padded(f, &format!("Entry {i}"), concept, pad)
        })
        .collect()
}

/// The Atom face filters by `concept=` only: `from=` and `type=` with it are refused naming
/// `as`, as before, with or without a budget and with `last=` too, never answered with other
/// entries.
#[test]
fn atom_with_from_or_type_is_refused_naming_as_with_or_without_a_budget() {
    let mut f = feed_fixture();
    alternating(&f, 900);
    let brian = participant("brian");
    let class = format!("{IK}Message");
    let refusals = |f: &Fixture| {
        for args in [
            vec![("from", brian.as_str())],
            vec![("type", class.as_str())],
            vec![("from", brian.as_str()), ("last", "2")],
            vec![
                ("type", class.as_str()),
                ("concept", RELEASE),
                ("after", "3"),
            ],
        ] {
            let mut atom_args = args.clone();
            atom_args.push(("as", "application/atom+xml"));
            match issue(
                &f.kernel,
                Verb::Source,
                ENTRIES,
                &atom_args,
                &reader("chris"),
            ) {
                Err(Error::InvalidArgument { name, detail }) => {
                    assert_eq!(name, "as", "{args:?}");
                    assert!(detail.contains("from= and type="), "{args:?}: {detail}");
                }
                other => panic!("{args:?}: expected InvalidArgument, got {other:?}"),
            }
            // The graph faces take them.
            source(&f.kernel, ENTRIES, &args, &reader("chris"));
        }
    };
    refusals(&f);
    with_budget(&mut f, ikigai_layers::config::ENTRY_STORED_OVERHEAD + 1);
    refusals(&f);
}

/// The Atom face of `concept=` answers exactly the entries reaching it, by `ik:seq`, with or
/// without a budget; with one, its cursor continues from the last entry the page holds, so
/// following it reads every matching entry once, in order.
#[test]
fn atom_with_a_concept_answers_exactly_its_entries_and_follows_its_cursor() {
    let mut f = feed_fixture();
    let said = alternating(&f, 900);
    let pick = |seqs: &[usize]| seqs.iter().map(|s| said[s - 1].clone()).collect::<Vec<_>>();
    let atom = |f: &Fixture, args: &[(&str, &str)]| {
        let mut args = args.to_vec();
        args.push(("as", "application/atom+xml"));
        source(&f.kernel, ENTRIES, &args, &reader("chris"))
    };
    // No budget: exactly the matching entries, and nothing says it was cut.
    for (args, expected) in [
        (vec![("concept", RELEASE)], pick(&[1, 3, 5, 7, 9])),
        (vec![("concept", FEATURE), ("last", "2")], pick(&[8, 10])),
        (
            vec![("concept", RELEASE), ("after", "4"), ("limit", "2")],
            pick(&[5, 7]),
        ),
        (vec![("last", "3")], pick(&[8, 9, 10])),
    ] {
        let answer = atom(&f, &args);
        assert_eq!(atom_entries(&answer), expected, "{args:?}: {answer}");
        assert!(!answer.contains("Truncated"), "{args:?}: {answer}");
    }
    // A budget of two whole entries and part of a third.
    let size = |f: &Fixture, iri: &str| source(&f.kernel, iri, &[], &reader("chris")).len();
    let budget = size(&f, &said[0]) + size(&f, &said[2]) + size(&f, &said[4]) / 2;
    with_budget(&mut f, budget);
    for (concept, kept) in [(RELEASE, [1, 3, 5, 7, 9]), (FEATURE, [2, 4, 6, 8, 10])] {
        let mut read = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let mut args = vec![("concept", concept)];
            if let Some(a) = &after {
                args.push(("after", a.as_str()));
            }
            let answer = atom(&f, &args);
            let page = atom_entries(&answer);
            assert!(!page.is_empty() && page.len() <= 2, "{args:?}: {answer}");
            read.extend(page.iter().cloned());
            let Some(at) = answer.find("Continue with after=") else {
                break;
            };
            let rest = &answer[at + "Continue with after=".len()..];
            let next = rest[..rest.find('.').unwrap()].to_string();
            // The cursor is the last entry the page holds.
            let last = said
                .iter()
                .position(|iri| *iri == page[page.len() - 1])
                .unwrap()
                + 1;
            assert_eq!(next, last.to_string(), "{answer}");
            after = Some(next);
        }
        assert_eq!(read, pick(&kept), "{concept}");
    }
}

#[test]
fn rss_defaults_to_the_publisher_without_an_opt_in_table() {
    let f = feed_fixture();
    publish(&f, "Release 1.0", &[PATCH]);
    let xml = source(
        &f.kernel,
        GRAPH,
        &[("as", "application/rss+xml")],
        &reader("bobby"),
    );
    assert!(!xml.contains("brian"), "{xml}");
    let lifted = ikigai_feed::lift(xml.as_bytes(), None).unwrap();
    assert!(
        lifted.iter().any(
            |t| t.predicate.as_str() == "http://purl.org/dc/elements/1.1/creator"
                && t.object == oxrdf::Literal::new_simple_literal("Releases").into()
        ),
        "{xml}"
    );
}

#[test]
fn rss_round_trips_the_feed_graph_without_private_names() {
    use ikigai_layers::rdf::{object_iri, subject_iri};
    use oxrdf::{Literal, Term};
    use std::collections::HashSet;

    const ID: &str = "http://purl.org/dc/elements/1.1/identifier";
    const CREATOR: &str = "http://purl.org/dc/elements/1.1/creator";
    const CATEGORY: &str = "http://purl.org/dc/elements/1.1/subject";
    const SUBJECT: &str = "http://purl.org/dc/terms/subject";
    const ISSUED: &str = "http://purl.org/dc/terms/issued";
    let f = feed_fixture_with(
        r#"model = "channel"
label = "Releases"
shapes = "feed.shapes.ttl"
context = "feed.context.jsonld"
shared = ["audience"]
feed = true
publishers = ["brian", "chris"]
public_authors = { chris = "C. Lee" }
scheme = "releases.scheme.ttl"
"#,
        "[[mount]]\nlayer = \"releases\"\nbrian = [\"read\", \"say\"]\nchris = [\"read\", \"say\"]\nbobby = [\"read\"]\n",
    ).unwrap();
    let rss = || {
        source(
            &f.kernel,
            GRAPH,
            &[("as", "application/rss+xml")],
            &reader("bobby"),
        )
    };
    let empty = rss();
    assert!(
        empty.contains("<title>Releases</title>") && !empty.contains("<item>"),
        "{empty}"
    );
    let private = publish(&f, "Vec<T> & <script>x</script>", &[PATCH, FEATURE]);
    let public = publish_as(
        &f,
        "Release 2.0",
        &[],
        &cap(&participant("chris"), &["urn:cap:layer:say:releases"]),
    );
    let graph = triples(&source(&f.kernel, GRAPH, &[], &reader("bobby")));
    let xml = rss();
    assert!(
        !xml.contains("brian") && !xml.contains("chris") && !xml.contains("urn:collab:"),
        "{xml}"
    );
    assert!(
        xml.contains("<rss version='2.0'") && xml.contains("<pubDate>"),
        "{xml}"
    );
    assert!(
        xml.contains("isPermaLink=\"false\"") || xml.contains("isPermaLink='false'"),
        "{xml}"
    );
    let lifted = ikigai_feed::lift(xml.as_bytes(), None).unwrap();
    // The lift scopes item IRIs to the channel. Join on the original GUID.
    let ids: Vec<_> = lifted
        .iter()
        .filter(|t| t.predicate.as_str() == ID)
        .collect();
    assert_eq!(ids.len(), 2, "{xml}");
    for (entry, byline) in [(private, "Releases"), (public, "C. Lee")] {
        let item = &ids
            .iter()
            .find(|t| t.object == Literal::new_simple_literal(&entry).into())
            .unwrap()
            .subject;
        let expected: HashSet<_> = graph
            .iter()
            .filter(|t| subject_iri(&t.subject) == Some(entry.as_str()))
            .filter_map(|t| {
                let p = t.predicate.as_str();
                Some(match p {
                    "https://ikigai-rs.dev/ns#seq" => return None,
                    CREATOR => (CREATOR, Literal::new_simple_literal(byline).into()),
                    // The lift also creates a category node. dc:subject holds the term.
                    SUBJECT => (
                        CATEGORY,
                        Literal::new_simple_literal(object_iri(&t.object).unwrap()).into(),
                    ),
                    // RSS content is HTML-escaped on purpose before the XML encoding.
                    "http://purl.org/rss/1.0/modules/content/encoded" => {
                        let Term::Literal(body) = &t.object else {
                            panic!()
                        };
                        (
                            p,
                            Literal::new_simple_literal(ikigai_fn::html::html_text(body.value()))
                                .into(),
                        )
                    }
                    ISSUED => {
                        let Term::Literal(date) = &t.object else {
                            panic!()
                        };
                        (
                            ISSUED,
                            Literal::new_typed_literal(
                                date.value().replace(".000Z", "Z"),
                                date.datatype().into_owned(),
                            )
                            .into(),
                        )
                    }
                    _ => (p, t.object.clone()),
                })
            })
            .collect();
        let actual: HashSet<_> = lifted
            .iter()
            .filter(|t| &t.subject == item)
            .filter(|t| {
                !matches!(
                    t.predicate.as_str(),
                    ID | SUBJECT | "http://purl.org/dc/elements/1.1/date"
                )
            })
            .map(|t| (t.predicate.as_str(), t.object.clone()))
            .collect();
        assert_eq!(expected, actual, "{xml}");
    }
}

#[test]
fn rss_ignores_scheme_annotations_and_shares_a_computation() {
    let scheme = format!(
        "{SCHEME_TTL}\n<urn:example:scheme:releases> <http://example.org/2024> \"annotation\" .\n"
    );
    let f = feed_fixture_with_scheme(&scheme);
    publish(&f, "One", &[]);
    let before = f.host.feed_computations(LAYER);
    let a = source(
        &f.kernel,
        GRAPH,
        &[("as", "application/rss+xml")],
        &reader("bobby"),
    );
    let after = f.host.feed_computations(LAYER);
    let b = source(
        &f.kernel,
        GRAPH,
        &[("as", "application/rss+xml")],
        &reader("chris"),
    );
    assert_eq!(after, before + 1);
    assert_eq!(f.host.feed_computations(LAYER), after);
    assert_eq!(a, b);
    ikigai_feed::lift(a.as_bytes(), None).unwrap();
}

#[test]
fn rss_accepts_an_entry_without_title_or_body() {
    let config = Scratch::new("config");
    write_config(&config);
    config.write(
        "layers/feed.shapes.ttl",
        &FEED_SHAPES.replace("sh:minCount 1 ; sh:maxCount 2", "sh:maxCount 2"),
    );
    config.write("layers/feed.context.jsonld", FEED_CONTEXT);
    config.write("layers/releases.scheme.ttl", SCHEME_TTL);
    config.write("layers/releases.toml", "model = \"channel\"\nlabel = \"Releases\"\nshapes = \"feed.shapes.ttl\"\ncontext = \"feed.context.jsonld\"\nshared = [\"audience\"]\nfeed = true\npublishers = [\"brian\"]\nscheme = \"releases.scheme.ttl\"\n");
    config.write(
        "collabs/audience.toml",
        "[[mount]]\nlayer = \"releases\"\nbrian = [\"read\", \"say\"]\nbobby = [\"read\"]\n",
    );
    let state = Scratch::new("state");
    let host = Host::open(config.path(), state.path(), &key(config.path())).unwrap();
    let kernel = kernel_over(&host);
    let content = format!("<urn:layer:new> a <{IK}Message> .");
    issue(
        &kernel,
        Verb::Sink,
        "urn:layer:releases:say",
        &[("content", &content)],
        &publisher(),
    )
    .unwrap();
    let xml = source(
        &kernel,
        GRAPH,
        &[("as", "application/rss+xml")],
        &reader("bobby"),
    );
    assert!(xml.contains("<title>(untitled)</title>"), "{xml}");
    let lifted = ikigai_feed::lift(xml.as_bytes(), None).unwrap();
    assert!(lifted
        .iter()
        .any(|t| t.predicate.as_str() == "http://purl.org/dc/elements/1.1/identifier"));
}

#[test]
fn rss_orders_same_timestamp_by_sequence() {
    use std::sync::Arc;
    let mut f = feed_fixture();
    f.kernel = kernel_from(root_over(&f.host))
        .with_clock(Arc::new(ikigai_core::FixedClock::at(1_791_590_400_000)));
    let entries: Vec<_> = (0..3)
        .map(|i| publish(&f, &format!("Same time {i}"), &[]))
        .collect();
    let xml = source(
        &f.kernel,
        GRAPH,
        &[("as", "application/rss+xml")],
        &reader("bobby"),
    );
    let positions: Vec<_> = entries
        .iter()
        .rev()
        .map(|entry| xml.find(entry).unwrap())
        .collect();
    assert!(positions.windows(2).all(|p| p[0] < p[1]), "{xml}");
    assert_eq!(xml.matches("10 Oct 2026 00:00:00 +0000").count(), 3);
}

/// The `ik:seq`s of a Turtle answer, in the order it gives them.
fn seqs_of(turtle: &str) -> Vec<u64> {
    let seq = format!("{IK}seq");
    triples(turtle)
        .iter()
        .filter(|t| t.predicate.as_str() == seq)
        .map(|t| match &t.object {
            oxrdf::Term::Literal(l) => l.value().parse().unwrap(),
            other => panic!("{other}"),
        })
        .collect()
}

/// A feed's shared read keeps `order=desc`, `limit=` and `before=` (ledger #4741): two pages
/// newest first, the second starting below the first, in the graph faces, with and without a
/// concept, for two readers sharing one computation per page.
#[test]
fn a_feed_pages_newest_first_with_before_across_a_page_boundary() {
    let f = feed_fixture();
    let said: Vec<String> = (1..=5)
        .map(|i| publish(&f, &format!("Entry {i}"), &[RELEASE]))
        .collect();
    for concept in [vec![], vec![("concept", RELEASE)]] {
        let page = |more: &[(&str, &str)], who: &str| {
            let mut args = concept.clone();
            args.extend_from_slice(more);
            source(&f.kernel, ENTRIES, &args, &reader(who))
        };
        let first = page(&[("order", "desc"), ("limit", "2")], "bobby");
        assert_eq!(seqs_of(&first), [5, 4], "{first}");
        assert_eq!(first, page(&[("order", "desc"), ("limit", "2")], "chris"));
        let second = page(
            &[("order", "desc"), ("before", "4"), ("limit", "2")],
            "chris",
        );
        assert_eq!(seqs_of(&second), [3, 2], "{second}");
        assert!(second.contains(&said[2]) && !second.contains(&said[4]));
        let third = page(
            &[("order", "desc"), ("before", "2"), ("limit", "2")],
            "bobby",
        );
        assert_eq!(seqs_of(&third), [1], "{third}");
        let ld = page(
            &[
                ("order", "desc"),
                ("before", "4"),
                ("limit", "2"),
                ("as", "application/ld+json"),
            ],
            "bobby",
        );
        assert!(
            ld.find(&said[2]).unwrap() < ld.find(&said[1]).unwrap(),
            "{ld}"
        );
        assert!(!ld.contains(&said[3]) && !ld.contains(&said[4]), "{ld}");
    }
}

/// A feed's shared read keeps `omit=body`: every entry's metadata and title, and no body
/// text, in Turtle and in JSON-LD, with and without a concept and newest first.
#[test]
fn a_feed_answers_omit_body_without_any_body_text() {
    let f = feed_fixture();
    let said: Vec<String> = (1..=3)
        .map(|i| publish(&f, &format!("Entry {i}"), &[RELEASE]))
        .collect();
    let entry_bytes = "https://ikigai-rs.dev/ns/layers#entryBytes";
    for concept in [vec![], vec![("concept", RELEASE)]] {
        for order in ["asc", "desc"] {
            let mut args = concept.clone();
            args.extend([("omit", "body"), ("order", order)]);
            let listed = source(&f.kernel, ENTRIES, &args, &reader("bobby"));
            assert!(!listed.contains("About "), "{listed}");
            assert!(!listed.contains(&format!("{IK}body")), "{listed}");
            let expected: Vec<u64> = if order == "asc" {
                vec![1, 2, 3]
            } else {
                vec![3, 2, 1]
            };
            assert_eq!(seqs_of(&listed), expected, "{listed}");
            let t = triples(&listed);
            for (i, iri) in said.iter().enumerate() {
                let about = |p: &str| {
                    t.iter()
                        .filter(|t| t.subject.to_string() == format!("<{iri}>"))
                        .filter(|t| t.predicate.as_str() == p)
                        .count()
                };
                assert_eq!(about("http://purl.org/dc/terms/title"), 1, "{listed}");
                assert_eq!(about(entry_bytes), 1, "{listed}");
                assert!(listed.contains(&format!("Entry {}", i + 1)), "{listed}");
            }
            args.push(("as", "application/ld+json"));
            let ld = source(&f.kernel, ENTRIES, &args, &reader("chris"));
            assert!(!ld.contains("About "), "{ld}");
            // The context names `body`; the graph uses no such key.
            let graph = &ld[ld.find("\"@graph\"").expect("a @graph")..];
            assert!(!graph.contains("\"body\""), "{ld}");
            assert_eq!(graph.matches("\"entryBytes\"").count(), 3, "{ld}");
            assert!(graph.contains("\"title\":\"Entry 2\""), "{ld}");
        }
    }
    // The bodies are still there for a whole read.
    let whole = source(&f.kernel, ENTRIES, &[], &reader("bobby"));
    assert!(whole.contains("About Entry 1."), "{whole}");
}

/// Atom answers in feed order with each entry whole: `order=desc` and `omit=body` with it are
/// refused, naming `as`, with or without a concept.
#[test]
fn atom_with_order_desc_or_omit_body_is_refused_naming_as() {
    let f = feed_fixture();
    publish(&f, "Only", &[RELEASE]);
    for concept in [vec![], vec![("concept", RELEASE)]] {
        for extra in [
            vec![("order", "desc")],
            vec![("order", "desc"), ("before", "2")],
            vec![("omit", "body")],
        ] {
            let mut args = concept.clone();
            args.extend(extra.iter().copied());
            args.push(("as", "application/atom+xml"));
            match issue(&f.kernel, Verb::Source, ENTRIES, &args, &reader("bobby")) {
                Err(Error::InvalidArgument { name, detail }) => {
                    assert_eq!(name, "as", "{args:?}");
                    assert_eq!(
                        detail,
                        "application/atom+xml answers in feed order with each entry whole; \
                         order=desc and omit=body are for the graph faces, text/turtle and \
                         application/ld+json",
                        "{args:?}"
                    );
                }
                other => panic!("{args:?}: expected a refusal, got {other:?}"),
            }
        }
    }
    // order=asc is feed order, which Atom answers.
    let atom = source(
        &f.kernel,
        ENTRIES,
        &[("order", "asc"), ("as", "application/atom+xml")],
        &reader("bobby"),
    );
    assert_eq!(atom.matches("<entry>").count(), 1, "{atom}");
}
