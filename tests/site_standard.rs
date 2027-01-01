//! The `site.standard` faces of a feed (ledger #5047): a publication view per feed layer and a
//! document face per entry, checked offline against the two vendored record shapes. Nothing
//! here publishes or reaches the network.

#![cfg(feature = "host")]

mod common;

use common::*;
use ikigai_core::{Capability, Error, Verb};
use ikigai_layers::feeds::standard::{self, check_document, check_publication, cut, tid};
use ikigai_layers::Host;
use serde_json::{json, Value};

const PUBLICATION: &str = "urn:layer:news:publication";

// `dcterms:title` is optional here, so an entry without one can be said.
const SHAPES: &str = r#"@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix ik: <https://ikigai-rs.dev/ns#> .
@prefix prov: <http://www.w3.org/ns/prov#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .

<urn:example:shape:news> a sh:NodeShape ;
  sh:targetClass ik:Message ;
  sh:closed true ;
  sh:ignoredProperties ( rdf:type ) ;
  sh:property [ sh:path dcterms:title ; sh:maxCount 1 ; sh:datatype xsd:string ] ,
              [ sh:path ik:body ; sh:maxCount 1 ; sh:datatype xsd:string ] ,
              [ sh:path prov:wasAttributedTo ; sh:minCount 1 ; sh:maxCount 1 ; sh:nodeKind sh:IRI ] ,
              [ sh:path dcterms:created ; sh:minCount 1 ; sh:maxCount 1 ; sh:datatype xsd:dateTime ] ,
              [ sh:path ik:seq ; sh:minCount 1 ; sh:maxCount 1 ; sh:datatype xsd:integer ] .
"#;

const CONTEXT: &str = r#"{ "@context": { "ik": "https://ikigai-rs.dev/ns#", "dcterms": "http://purl.org/dc/terms/" } }"#;

const SCHEME: &str = r#"@prefix skos: <http://www.w3.org/2004/02/skos/core#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
<urn:example:scheme:news> a skos:ConceptScheme ; rdfs:label "News kinds" .
<urn:example:concept:note> a skos:Concept ; skos:prefLabel "Note" ; skos:notation "1" .
"#;

fn news(options: &str) -> Result<Fixture, String> {
    let config = Scratch::new("config");
    write_config(&config);
    config.write("layers/news.shapes.ttl", SHAPES);
    config.write("layers/news.context.jsonld", CONTEXT);
    config.write("layers/news.scheme.ttl", SCHEME);
    config.write(
        "layers/news.toml",
        &format!(
            "model = \"channel\"\nlabel = \"News\"\nshapes = \"news.shapes.ttl\"\n\
             context = \"news.context.jsonld\"\nshared = [\"audience\"]\nfeed = true\n\
             publishers = [\"brian\"]\nscheme = \"news.scheme.ttl\"\n{options}"
        ),
    );
    config.write(
        "collabs/audience.toml",
        "[[mount]]\nlayer = \"news\"\nbrian = [\"read\", \"say\"]\nchris = [\"read\"]\n",
    );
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
        &["urn:cap:layer:read:news", "urn:cap:layer:say:news"],
    )
}

fn reader() -> Capability {
    cap(&participant("chris"), &["urn:cap:layer:read:news"])
}

/// Say an entry; `title` None says one with no title. Answers the entry's IRI.
fn say_entry(f: &Fixture, title: Option<&str>, body: &str) -> String {
    let title = title
        .map(|t| format!(" dcterms:title {} ;", serde_json::to_string(t).unwrap()))
        .unwrap_or_default();
    let content = format!(
        "@prefix ik: <{IK}> .\n@prefix dcterms: <http://purl.org/dc/terms/> .\n\
         <urn:layer:new> a ik:Message ;{title} ik:body {} .\n",
        serde_json::to_string(body).unwrap()
    );
    text(
        &issue(
            &f.kernel,
            Verb::Sink,
            "urn:layer:news:say",
            &[("content", &content)],
            &publisher(),
        )
        .expect("the publisher says"),
    )
}

fn read(f: &Fixture, iri: &str) -> Result<Value, Error> {
    issue(&f.kernel, Verb::Source, iri, &[], &reader())
        .map(|r| serde_json::from_str(&text(&r)).expect("a JSON answer"))
}

#[test]
fn every_sample_entry_validates_and_the_publication_is_discoverable() {
    let f = news("url = \"https://news.example.org/\"\n").unwrap();
    let samples = [
        ("Release 1.0", "Plain text."),
        ("Café ✓ — ünïcödé", "Accents, a check mark and a dash."),
        ("👩‍👩‍👧 family", "One grapheme of several code points."),
        (
            "<b>not markup</b> & co",
            "<i>The body is text</i>, kept as the entry says it.",
        ),
    ];
    for (title, body) in samples {
        let entry = say_entry(&f, Some(title), body);
        let answer = read(&f, &format!("{entry}:document")).unwrap();
        let record = &answer["value"];
        check_document(record).unwrap_or_else(|e| panic!("{title}: {e}"));
        assert_eq!(record["$type"], "site.standard.document");
        assert_eq!(
            record["site"], "https://news.example.org",
            "trailing slash removed"
        );
        assert_eq!(record["title"], title);
        assert_eq!(record["textContent"], body);
        assert!(record["publishedAt"].as_str().unwrap().starts_with("20"));
        assert!(record.get("path").is_none(), "no page of its own: no path");
        assert!(
            record.get("contributors").is_none(),
            "no DID: no contributors"
        );
        assert_eq!(answer["notes"], json!([]));
        // Never a principal, in the record or the notes.
        assert!(!answer.to_string().contains("urn:participant"), "{answer}");
        // The entry itself still answers as an entry.
        let turtle = source(&f.kernel, &entry, &[], &reader());
        assert!(turtle.contains(&entry), "{turtle}");
    }
    let answer = read(&f, PUBLICATION).unwrap();
    check_publication(&answer["value"]).unwrap();
    assert_eq!(
        answer["value"],
        json!({
            "$type": "site.standard.publication",
            "url": "https://news.example.org",
            "name": "News",
            "preferences": { "showInDiscover": true },
        })
    );
    assert!(!answer.to_string().contains("urn:participant"), "{answer}");
}

#[test]
fn an_over_long_title_is_cut_at_a_grapheme_boundary_and_flagged() {
    let f = news("url = \"https://news.example.org\"\n").unwrap();
    // 600 graphemes of "e" + U+0301: each is one grapheme of two code points and three bytes.
    let title = "e\u{301}".repeat(600);
    let entry = say_entry(&f, Some(&title), "Long.");
    let answer = read(&f, &format!("{entry}:document")).unwrap();
    let kept = answer["value"]["title"].as_str().unwrap();
    assert_eq!(kept, "e\u{301}".repeat(500), "cut after whole graphemes");
    check_document(&answer["value"]).unwrap();
    let notes = answer["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{answer}");
    let note = notes[0].as_str().unwrap();
    assert!(
        note.contains("600 graphemes") && note.contains("500 graphemes") && note.contains("title"),
        "{note}"
    );
    // The byte limit cuts too, and never inside a grapheme: 2000 three-byte graphemes is
    // 6000 bytes, past 5000, while 500 graphemes of one byte is within both.
    let (bytes_cut, was_cut) = cut(&"€".repeat(2000), 500, 5000);
    assert!(was_cut);
    assert_eq!(bytes_cut.chars().count(), 500);
    let (wide, was_cut) = cut(&"👩‍👩‍👧".repeat(300), 500, 5000);
    assert!(was_cut && wide.len() <= 5000);
    assert!(wide.ends_with("👩‍👩‍👧"), "never inside a cluster");
}

#[test]
fn a_missing_required_field_is_refused_naming_it() {
    let whole = json!({
        "$type": "site.standard.document",
        "site": "https://news.example.org",
        "title": "A title",
        "publishedAt": "2026-11-10T12:00:00Z",
    });
    check_document(&whole).unwrap();
    for field in ["site", "title", "publishedAt"] {
        let mut record = whole.clone();
        record.as_object_mut().unwrap().remove(field);
        let why = check_document(&record).unwrap_err();
        assert!(
            why.contains(&format!("`{field}`")) && why.contains("required"),
            "{why}"
        );
    }
    let publication = json!({ "$type": "site.standard.publication", "url": "https://x.example" });
    let why = check_publication(&publication).unwrap_err();
    assert!(why.contains("`name`"), "{why}");
    // Both limits are checked where the lexicon states two.
    let mut long = whole.clone();
    long["title"] = json!("x".repeat(501));
    let why = check_document(&long).unwrap_err();
    assert!(
        why.contains("501 graphemes") && why.contains("500 graphemes"),
        "{why}"
    );
    long["title"] = json!("€".repeat(1700));
    let why = check_document(&long).unwrap_err();
    assert!(
        why.contains("5100 bytes") && why.contains("5000 bytes"),
        "{why}"
    );
    long["title"] = json!("ok");
    long["tags"] = json!(["x".repeat(129)]);
    assert!(check_document(&long).unwrap_err().contains("`tags`"));
}

#[test]
fn an_entry_with_no_title_has_no_document_and_is_told_why() {
    let f = news("url = \"https://news.example.org\"\n").unwrap();
    let entry = say_entry(&f, None, "No title here.");
    match read(&f, &format!("{entry}:document")) {
        Err(Error::Refused(why)) => {
            assert!(why.contains("no title") && why.contains("`title`"), "{why}");
            assert!(why.contains(&entry) && why.contains("supersedes"), "{why}");
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[test]
fn without_url_both_faces_are_refused_naming_the_key_and_the_layer() {
    let f = news("").unwrap();
    let entry = say_entry(&f, Some("Hello"), "Body.");
    for iri in [PUBLICATION.to_string(), format!("{entry}:document")] {
        match read(&f, &iri) {
            Err(Error::NotFound(why)) => {
                assert!(why.contains("`url`") && why.contains("`news`"), "{why}")
            }
            other => panic!("{iri}: expected NotFound, got {other:?}"),
        }
    }
    // Nothing else about the feed changes: its graph and RSS still answer.
    let graph = source(&f.kernel, "urn:layer:news:graph", &[], &reader());
    assert!(graph.contains(&entry), "{graph}");
}

#[test]
fn url_must_be_a_plain_https_address() {
    for bad in [
        "http://news.example.org",
        "https://news.example.org/?page=1",
        "https://news.example.org/#top",
        "https://someone@news.example.org",
        "news.example.org",
        "https://",
    ] {
        let why = news(&format!("url = \"{bad}\"\n")).err().expect(bad);
        assert!(
            why.contains("`url`") && why.contains("`news`"),
            "{bad}: {why}"
        );
    }
    let f = news("url = \"https://example.org/news//\"\n").unwrap();
    let answer = read(&f, PUBLICATION).unwrap();
    assert_eq!(answer["value"]["url"], "https://example.org/news");
}

#[test]
fn url_is_a_feed_option() {
    let config = Scratch::new("config");
    write_config(&config);
    config.write("layers/news.shapes.ttl", SHAPES);
    config.write("layers/news.context.jsonld", CONTEXT);
    config.write(
        "layers/news.toml",
        "model = \"channel\"\nshapes = \"news.shapes.ttl\"\ncontext = \"news.context.jsonld\"\nurl = \"https://x.example\"\n",
    );
    let state = Scratch::new("state");
    let why = Host::open(config.path(), state.path(), &key(config.path()))
        .err()
        .expect("url on a plain channel is refused")
        .to_string();
    assert!(why.contains("`url` is a feed option"), "{why}");
}

#[test]
fn the_license_line_ends_the_text() {
    let f = news(
        "url = \"https://news.example.org\"\nrights = \"© 2027 The Editors.\"\n\
         license = \"https://creativecommons.org/licenses/by/4.0/\"\n",
    )
    .unwrap();
    let entry = say_entry(&f, Some("Licensed"), "The body.");
    let answer = read(&f, &format!("{entry}:document")).unwrap();
    assert_eq!(
        answer["value"]["textContent"],
        "The body.\n\n© 2027 The Editors. License: https://creativecommons.org/licenses/by/4.0/"
    );
}

#[test]
fn the_faces_need_the_feeds_read_token_and_name_nothing_that_is_not_there() {
    let f = news("url = \"https://news.example.org\"\n").unwrap();
    let entry = say_entry(&f, Some("Hello"), "Body.");
    let stranger = cap(&participant("bobby"), &["urn:cap:layer:read:other"]);
    for iri in [PUBLICATION.to_string(), format!("{entry}:document")] {
        assert!(matches!(
            issue(&f.kernel, Verb::Source, &iri, &[], &stranger),
            Err(Error::Denied(_))
        ));
    }
    let missing = "urn:layer:news:entry:0000000000000000000000z:document";
    assert!(matches!(read(&f, missing), Err(Error::NotFound(_))));
    // Neither name can be taken for an entry: an entry id never holds `:`, and
    // `publication` is not under `:entry:`.
    assert!(!ikigai_layers::id::is_id("x:document"));
}

#[test]
fn a_new_entry_changes_the_faces() {
    let f = news("url = \"https://news.example.org\"\n").unwrap();
    let first = say_entry(&f, Some("First"), "One.");
    let document = format!("{first}:document");
    let before = read(&f, &document).unwrap();
    let computed = f.host.feed_computations("news");
    assert_eq!(read(&f, &document).unwrap(), before);
    assert_eq!(
        f.host.feed_computations("news"),
        computed,
        "served from the shared copy"
    );
    let second = say_entry(&f, Some("Second"), "Two.");
    assert!(read(&f, &format!("{second}:document")).is_ok());
    let after = f.host.feed_computations("news");
    read(&f, &document).unwrap();
    assert!(
        f.host.feed_computations("news") > after,
        "the publish cut the document's answer, so it is computed again"
    );
}

#[test]
fn a_record_key_is_the_exact_derived_tid() {
    // Independently computed: 1794312000123456 µs << 10 | the top ten bits of
    // SHA-256("urn:layer:releases:entry:x"), in the sortable base32 alphabet.
    assert_eq!(
        tid("2026-11-10T12:00:00.123456Z", "urn:layer:releases:entry:x").unwrap(),
        "3mzxfcq6gm2cm"
    );
    // The same instant in another zone is the same key.
    assert_eq!(
        tid(
            "2026-11-10T13:00:00.123456+01:00",
            "urn:layer:releases:entry:x"
        )
        .unwrap(),
        "3mzxfcq6gm2cm"
    );
    for bad in ["2026-11-10T12:00:00", "yesterday", "1969-12-31T23:59:59Z"] {
        let why = tid(bad, "urn:layer:releases:entry:x").unwrap_err();
        assert!(why.contains("dcterms:issued"), "{bad}: {why}");
    }
}

#[test]
fn two_entries_with_the_same_key_are_refused() {
    // These two names share their top ten SHA-256 bits (clock identifier 588).
    let a = "urn:layer:releases:entry:clash31";
    let b = "urn:layer:releases:entry:clash45";
    let at = "2026-11-10T12:00:00Z";
    assert_eq!(tid(at, a).unwrap(), tid(at, b).unwrap());
    let why = standard::keys("releases", [(a, at), (b, at)]).unwrap_err();
    assert!(
        why.contains(a)
            && why.contains(b)
            && why.contains("same record key")
            && why.contains("say both again"),
        "{why}"
    );
    let keys = standard::keys("releases", [(a, at), (b, "2026-11-10T12:00:01Z")]).unwrap();
    assert_eq!(keys.len(), 2);
}

#[test]
fn the_vendored_lexicon_carries_its_source_and_license() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lexicons/site.standard");
    let license = std::fs::read_to_string(dir.join("LICENSE")).unwrap();
    assert!(license.starts_with("MIT License") && license.contains("Standard.site"));
    let source = std::fs::read_to_string(dir.join("SOURCE.md")).unwrap();
    assert!(source.contains("tangled.org/standard.site/lexicons"));
    assert!(source.contains("040df64aeeb4435bad1ee09a37a3068db7326757"));
    let document = std::fs::read_to_string(dir.join("site.standard.document.ts")).unwrap();
    // The limits the checker holds are the vendored ones.
    assert!(document.contains("maxLength: 5000") && document.contains("maxGraphemes: 500"));
    assert!(document.contains("maxLength: 1280") && document.contains("maxGraphemes: 128"));
    let publication = std::fs::read_to_string(dir.join("site.standard.publication.ts")).unwrap();
    assert!(publication.contains("showInDiscover") && publication.contains("required: true"));
}
