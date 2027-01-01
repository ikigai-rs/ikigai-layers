//! Newest first (`order=desc` with `before=`), entries without their bodies (`omit=body`) and
//! the head (ledger #4741).
//!
//! Before: `order=`, `before=` and `omit=` were arguments no entry list declared, so they were
//! ignored: `order=desc limit=3` answered the three oldest entries, and `omit=body` answered
//! every body.

#![cfg(feature = "host")]

mod common;

use common::*;
use ikigai_core::{Capability, Error, Iri, Request, Resolution, Scope, Space, Verb};

const ENTRIES: &str = "urn:layer:talk:entries";
const METADATA: &str = "urn:layer:talk:entry-metadata";
const GRAPH: &str = "urn:layer:talk:graph:bobby";
const CONTINUE_AFTER: &str = "https://ikigai-rs.dev/ns/layers#continueAfter";
const CONTINUE_BEFORE: &str = "https://ikigai-rs.dev/ns/layers#continueBefore";
const ENTRY_BYTES: &str = "https://ikigai-rs.dev/ns/layers#entryBytes";

fn author() -> String {
    participant("bobby")
}

/// A reader of `talk`: its read capability only.
fn reader() -> Capability {
    cap(&author(), &["urn:cap:layer:read:talk"])
}

fn say_many(f: &Fixture, n: usize) -> Vec<String> {
    (1..=n)
        .map(|i| {
            say(
                &f.kernel,
                "talk",
                &author(),
                &message(&format!("body {i} {}", "x".repeat(600))),
            )
            .unwrap()
        })
        .collect()
}

fn seqs(turtle: &str) -> Vec<u64> {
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

fn literal_of(turtle: &str, predicate: &str) -> Option<u64> {
    triples(turtle)
        .iter()
        .find(|t| t.predicate.as_str() == predicate)
        .map(|t| match &t.object {
            oxrdf::Term::Literal(l) => l.value().parse().unwrap(),
            other => panic!("{other}"),
        })
}

fn read(f: &Fixture, iri: &str, args: &[(&str, &str)]) -> Result<String, Error> {
    issue(&f.kernel, Verb::Source, iri, args, &reader()).map(|r| text(&r))
}

fn meta_read(f: &Fixture, args: &[(&str, &str)]) -> Result<String, Error> {
    let both = cap(
        &author(),
        &[
            "urn:cap:layer:read:talk",
            "urn:cap:layer:read-metadata:talk",
        ],
    );
    issue(&f.kernel, Verb::Source, METADATA, args, &both).map(|r| text(&r))
}

fn refused(result: Result<String, Error>) -> (String, String) {
    match result {
        Err(Error::InvalidArgument { name, detail }) => (name, detail),
        other => panic!("expected InvalidArgument, got {other:?}"),
    }
}

#[test]
fn order_desc_with_limit_answers_the_newest_first() {
    let f = fixture();
    let said = say_many(&f, 5);
    let three = read(&f, ENTRIES, &[("order", "desc"), ("limit", "3")]).unwrap();
    assert_eq!(seqs(&three), [5, 4, 3], "{three}");
    assert!(
        three.contains(&said[4]) && !three.contains(&said[1]),
        "{three}"
    );
    // Each entry is whole, the same bytes its own IRI answers, newest first.
    let one = read(&f, &said[4], &[]).unwrap();
    assert!(three.starts_with(&one), "{three}");
    // With no limit= the default page, the whole layer here, newest first.
    let all = read(&f, ENTRIES, &[("order", "desc")]).unwrap();
    assert_eq!(seqs(&all), [5, 4, 3, 2, 1]);
    // The graph and the metadata take it too.
    let graph = read(&f, GRAPH, &[("order", "desc"), ("limit", "2")]).unwrap();
    assert_eq!(seqs(&graph), [5, 4]);
    let meta = meta_read(&f, &[("order", "desc"), ("limit", "2")]).unwrap();
    assert_eq!(seqs(&meta), [5, 4], "{meta}");
}

#[test]
fn before_pages_back_across_a_page_boundary() {
    let f = fixture();
    say_many(&f, 7);
    let first = read(&f, ENTRIES, &[("order", "desc"), ("limit", "3")]).unwrap();
    assert_eq!(seqs(&first), [7, 6, 5]);
    // The last ik:seq received is the next before=.
    let second = read(
        &f,
        ENTRIES,
        &[("order", "desc"), ("before", "5"), ("limit", "3")],
    )
    .unwrap();
    assert_eq!(seqs(&second), [4, 3, 2], "{second}");
    let third = read(
        &f,
        ENTRIES,
        &[("order", "desc"), ("before", "2"), ("limit", "3")],
    )
    .unwrap();
    assert_eq!(seqs(&third), [1], "the last page is short");
    let past = read(&f, ENTRIES, &[("order", "desc"), ("before", "1")]).unwrap();
    assert!(seqs(&past).is_empty(), "{past}");
    // No page repeats or skips an entry, and none says a budget cut it.
    for page in [&first, &second, &third] {
        assert_eq!(literal_of(page, CONTINUE_BEFORE), None);
        assert_eq!(literal_of(page, CONTINUE_AFTER), None);
    }
}

#[test]
fn a_cursor_a_reader_holds_keeps_working() {
    let f = fixture();
    say_many(&f, 4);
    let forward = read(&f, ENTRIES, &[("after", "2")]).unwrap();
    assert_eq!(seqs(&forward), [3, 4]);
    assert_eq!(
        forward,
        read(&f, ENTRIES, &[("after", "2"), ("order", "asc")]).unwrap()
    );
    let last = read(&f, ENTRIES, &[("last", "2")]).unwrap();
    assert_eq!(seqs(&last), [3, 4], "last= is still in feed order");
}

#[test]
fn order_before_and_omit_are_refused_where_they_mean_nothing() {
    let f = fixture();
    say_many(&f, 2);
    let (name, detail) = refused(read(&f, ENTRIES, &[("before", "2")]));
    assert_eq!(name, "before");
    assert!(detail.contains("order=desc"), "{detail}");
    for other in [("after", "1"), ("last", "1")] {
        let asked = [("order", "desc"), other];
        let result = read(&f, ENTRIES, &asked);
        let (name, detail) = refused(result);
        assert!(
            ["order", "before", "last", "after"].contains(&name.as_str()),
            "{name}: {detail}"
        );
    }
    let (name, _) = refused(read(&f, ENTRIES, &[("order", "sideways")]));
    assert_eq!(name, "order");
    let (name, _) = refused(read(&f, ENTRIES, &[("omit", "author")]));
    assert_eq!(name, "omit");
    let (name, detail) = refused(read(&f, ENTRIES, &[("order", "desc"), ("limit", "0")]));
    assert_eq!(
        (name.as_str(), detail.as_str()),
        ("limit", "0 is outside 1..=1000; page with before=")
    );
}

/// `before=0` would answer an empty page, which reads as "the layer is empty": it is refused,
/// naming the argument, as `limit=0` is.
#[test]
fn before_zero_is_refused_naming_it() {
    let f = fixture();
    say_many(&f, 2);
    let (name, detail) = refused(read(&f, ENTRIES, &[("order", "desc"), ("before", "0")]));
    assert_eq!(name, "before");
    assert_eq!(
        detail,
        "0 is below every ik:seq, the first of which is 1: give before= a sequence number \
         of 1 or more, or leave it out to start from the newest"
    );
    let (name, _) = refused(meta_read(&f, &[("order", "desc"), ("before", "0")]));
    assert_eq!(name, "before");
    let (name, _) = refused(read(&f, GRAPH, &[("order", "desc"), ("before", "0")]));
    assert_eq!(name, "before");
}

#[test]
fn omit_body_answers_the_metadata_and_no_body_text() {
    let f = fixture();
    let said = say_many(&f, 3);
    let listed = read(&f, ENTRIES, &[("omit", "body")]).unwrap();
    assert!(!listed.contains("body 1"), "{listed}");
    assert!(!listed.contains(&"x".repeat(600)), "{listed}");
    assert!(!listed.contains(&format!("{IK}body")), "{listed}");
    assert_eq!(seqs(&listed), [1, 2, 3]);
    let t = triples(&listed);
    for iri in &said {
        let about: Vec<&oxrdf::Triple> = t
            .iter()
            .filter(|t| t.subject.to_string() == format!("<{iri}>"))
            .collect();
        let predicates: Vec<&str> = about.iter().map(|t| t.predicate.as_str()).collect();
        for wanted in [
            format!("{IK}seq"),
            "http://www.w3.org/ns/prov#wasAttributedTo".to_string(),
            "http://purl.org/dc/terms/created".to_string(),
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#type".to_string(),
            ENTRY_BYTES.to_string(),
        ] {
            assert!(
                predicates.contains(&wanted.as_str()),
                "{iri} lacks {wanted}: {listed}"
            );
        }
        // The size is the entry's own answer, the read a lister would make next.
        let whole = read(&f, iri, &[]).unwrap();
        let size = about
            .iter()
            .find(|t| t.predicate.as_str() == ENTRY_BYTES)
            .map(|t| match &t.object {
                oxrdf::Term::Literal(l) => l.value().parse::<usize>().unwrap(),
                other => panic!("{other}"),
            })
            .unwrap();
        assert_eq!(size, whole.len(), "{iri}");
        assert!(
            whole.contains("body "),
            "the entry itself still has its body"
        );
    }
    // Newest first without bodies: the last three in one small read.
    let newest = read(
        &f,
        ENTRIES,
        &[("order", "desc"), ("limit", "2"), ("omit", "body")],
    )
    .unwrap();
    assert_eq!(seqs(&newest), [3, 2]);
    assert!(!newest.contains("xxxx"), "{newest}");
    // And as JSON-LD.
    let ld = read(
        &f,
        ENTRIES,
        &[("omit", "body"), ("as", "application/ld+json")],
    )
    .unwrap();
    assert!(!ld.contains("xxxx"), "{ld}");
    assert!(ld.contains("\"entryBytes\""), "{ld}");
}

#[test]
fn omit_body_needs_the_same_read_capability() {
    let f = fixture();
    say_many(&f, 1);
    for wrong in [
        "urn:cap:layer:read-metadata:talk",
        "urn:cap:layer:read:notes",
    ] {
        let denied = issue(
            &f.kernel,
            Verb::Source,
            ENTRIES,
            &[("omit", "body")],
            &cap(&author(), &[wrong]),
        );
        assert!(
            matches!(denied, Err(Error::Denied(_))),
            "{wrong}: {denied:?}"
        );
    }
}

#[test]
fn the_head_moves_on_a_post() {
    let f = fixture();
    say_many(&f, 2);
    let head = |f: &Fixture| {
        let answer = read(
            f,
            ENTRIES,
            &[("order", "desc"), ("limit", "1"), ("omit", "body")],
        )
        .unwrap();
        seqs(&answer)
    };
    assert_eq!(head(&f), [2]);
    let metadata_head = meta_read(&f, &[("last", "1")]).unwrap();
    assert_eq!(seqs(&metadata_head), [2]);
    say_many(&f, 1);
    assert_eq!(head(&f), [3], "the head moved on the post");
    assert_eq!(seqs(&meta_read(&f, &[("last", "1")]).unwrap()), [3]);
}

#[test]
fn order_before_and_omit_are_declared() {
    let f = fixture();
    for iri in [ENTRIES, METADATA, GRAPH] {
        let request = Request::new(Verb::Meta, Iri::parse(iri).unwrap());
        let Resolution::Hit(resolved) = root_over(&f.host).resolve(&request, &Scope::empty())
        else {
            panic!("unresolved {iri}");
        };
        let description = resolved.endpoint.describe();
        description.validate().expect("a valid description");
        let action = description
            .action_specs()
            .into_iter()
            .find(|action| action.verb == Verb::Source)
            .expect("a read");
        let input = |name: &str| action.inputs.iter().find(|i| i.name == name);
        let order = input("order").unwrap_or_else(|| panic!("{iri} declares no order="));
        assert!(!order.required);
        let before = input("before").unwrap_or_else(|| panic!("{iri} declares no before="));
        assert!(!before.required);
        assert_eq!(
            input("omit").is_some(),
            iri != METADATA,
            "{iri}: omit= is for the lists with bodies"
        );
        let groups: Vec<Vec<String>> = action.groups.iter().map(|g| g.members.clone()).collect();
        assert!(
            groups.contains(&vec!["after".into(), "before".into()]),
            "{groups:?}"
        );
        assert!(
            groups.contains(&vec!["before".into(), "last".into()]),
            "{groups:?}"
        );
    }
}

/// With a byte budget, a newest-first page ends on an entry boundary and names the `before=`
/// to continue from, as `layers:continueBefore`.
#[test]
fn the_budget_ends_a_newest_first_page_with_a_before_cursor() {
    let mut f = fixture();
    let said = say_many(&f, 4);
    let sizes: Vec<usize> = said
        .iter()
        .map(|iri| read(&f, iri, &[]).unwrap().len())
        .collect();
    let budget = sizes[3] + sizes[2] + sizes[1] - 1;
    // Every layer's entry_max at 1 byte, so a budget of a few entries is one a host takes.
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

    let first = read(&f, ENTRIES, &[("order", "desc")]).unwrap();
    assert_eq!(seqs(&first), [4, 3], "{first}");
    assert!(
        first.starts_with(&format!(
            "# Truncated: the next entry would pass this host's entries budget of {budget} \
             bytes. Continue with before=3.\n"
        )),
        "{first}"
    );
    assert_eq!(literal_of(&first, CONTINUE_BEFORE), Some(3));
    assert_eq!(literal_of(&first, CONTINUE_AFTER), None);
    let rest = read(&f, ENTRIES, &[("order", "desc"), ("before", "3")]).unwrap();
    assert_eq!(seqs(&rest), [2, 1], "{rest}");
    assert_eq!(literal_of(&rest, CONTINUE_BEFORE), None);
    // Without bodies the whole layer fits.
    let listed = read(&f, ENTRIES, &[("order", "desc"), ("omit", "body")]).unwrap();
    assert_eq!(seqs(&listed), [4, 3, 2, 1]);
}

/// The talk layer's message shape with an optional `dcterms:title`, so an entry can carry one.
fn with_titles(f: &mut Fixture) {
    f.config.write(
        "layers/msg.shapes.ttl",
        &SHAPES.replacen(
            "sh:property [ sh:path ik:body ;",
            "sh:property [ sh:path dcterms:title ; sh:maxCount 1 ; sh:datatype xsd:string ] ,\n              [ sh:path ik:body ;",
            1,
        ),
    );
    f.reopen();
}

fn objects_of(turtle: &str, subject: &str, predicate: &str) -> Vec<String> {
    triples(turtle)
        .iter()
        .filter(|t| t.subject.to_string() == format!("<{subject}>"))
        .filter(|t| t.predicate.as_str() == predicate)
        .map(|t| match &t.object {
            oxrdf::Term::Literal(l) => l.value().to_string(),
            oxrdf::Term::NamedNode(n) => n.as_str().to_string(),
            other => panic!("{other}"),
        })
        .collect()
}

/// A title, a reply link and a supersede link are each in the `omit=body` answer, in
/// Turtle and in JSON-LD, with no body text.
#[test]
fn omit_body_keeps_the_title_and_the_reply_and_supersede_links() {
    let mut f = fixture();
    with_titles(&mut f);
    let titled = say(
        &f.kernel,
        "talk",
        &author(),
        &format!(
            "@prefix ik: <{IK}> .\n@prefix dcterms: <http://purl.org/dc/terms/> .\n\
             <urn:layer:new> a ik:Message ; dcterms:title \"Plan A\" ; ik:body \"secret one\" .\n"
        ),
    )
    .unwrap();
    let reply = say(
        &f.kernel,
        "talk",
        &author(),
        &format!(
            "@prefix ik: <{IK}> .\n<urn:layer:new> a ik:Message ; ik:inReplyTo <{titled}> ; \
             ik:body \"secret two\" .\n"
        ),
    )
    .unwrap();
    let correction = say(
        &f.kernel,
        "talk",
        &author(),
        &format!(
            "@prefix ik: <{IK}> .\n<urn:layer:new> a ik:Message ; ik:supersedes <{reply}> ; \
             ik:body \"secret three\" .\n"
        ),
    )
    .unwrap();
    let listed = read(&f, ENTRIES, &[("omit", "body")]).unwrap();
    assert!(!listed.contains("secret"), "{listed}");
    assert_eq!(
        objects_of(&listed, &titled, "http://purl.org/dc/terms/title"),
        ["Plan A"],
        "{listed}"
    );
    assert_eq!(
        objects_of(&listed, &reply, &format!("{IK}inReplyTo")),
        std::slice::from_ref(&titled),
        "{listed}"
    );
    assert_eq!(
        objects_of(&listed, &correction, &format!("{IK}supersedes")),
        std::slice::from_ref(&reply),
        "{listed}"
    );
    // Newest first, the same.
    let newest = read(&f, ENTRIES, &[("omit", "body"), ("order", "desc")]).unwrap();
    assert_eq!(seqs(&newest), [3, 2, 1]);
    assert_eq!(triples(&newest).len(), triples(&listed).len(), "{newest}");
    // And as JSON-LD.
    let ld = read(
        &f,
        ENTRIES,
        &[("omit", "body"), ("as", "application/ld+json")],
    )
    .unwrap();
    assert!(!ld.contains("secret"), "{ld}");
    // The talk context names no title, so its JSON-LD face prunes it, as for the whole entry;
    // the feed layer's context does (tests/feed_layers.rs).
    assert!(ld.contains(&format!("\"inReplyTo\":\"{titled}\"")), "{ld}");
    assert!(ld.contains(&format!("\"supersedes\":\"{reply}\"")), "{ld}");
}

/// The `omit=body` Turtle writes its prefixes once for the whole answer, not once per entry.
#[test]
fn omit_body_turtle_writes_each_prefix_once() {
    let f = fixture();
    say_many(&f, 5);
    let listed = read(&f, ENTRIES, &[("omit", "body")]).unwrap();
    assert_eq!(seqs(&listed), [1, 2, 3, 4, 5]);
    let headers: Vec<&str> = listed
        .lines()
        .filter(|l| l.starts_with("@prefix"))
        .collect();
    let mut distinct = headers.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(headers.len(), distinct.len(), "{listed}");
}

/// A layer context that already defines `byteSize` (as layers carrying files do) keeps its
/// own meaning for it, and the `omit=body` answer's size is still there, as `entryBytes`.
#[test]
fn a_layer_term_byte_size_keeps_its_meaning_and_entry_bytes_is_answered() {
    let mut f = fixture();
    f.config.write(
        "layers/msg.context.jsonld",
        &CONTEXT.replacen(
            "\"body\": \"ik:body\",",
            "\"body\": \"ik:body\",\n  \"byteSize\": { \"@id\": \"ik:byteSize\", \"@type\": \"xsd:integer\" },",
            1,
        ),
    );
    f.reopen();
    let said = say_many(&f, 2);
    let ld = read(
        &f,
        ENTRIES,
        &[("omit", "body"), ("as", "application/ld+json")],
    )
    .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&ld).unwrap();
    assert_eq!(doc["@context"]["byteSize"]["@id"], "ik:byteSize", "{ld}");
    let nodes = doc["@graph"].as_array().expect("a @graph");
    assert_eq!(nodes.len(), 2, "{ld}");
    for (node, iri) in nodes.iter().zip(&said) {
        assert_eq!(node["@id"], iri.as_str(), "{ld}");
        let whole = read(&f, iri, &[]).unwrap();
        let size = match &node["entryBytes"] {
            serde_json::Value::String(s) => s.parse::<usize>().unwrap(),
            serde_json::Value::Number(n) => n.as_u64().unwrap() as usize,
            other => panic!("no entryBytes: {other} in {ld}"),
        };
        assert_eq!(size, whole.len(), "{ld}");
        assert!(node.get("byteSize").is_none(), "{ld}");
    }
    // Turtle says the same, under the host's term.
    let listed = read(&f, ENTRIES, &[("omit", "body")]).unwrap();
    assert_eq!(
        objects_of(&listed, &said[0], ENTRY_BYTES).len(),
        1,
        "{listed}"
    );
}
