//! A write is refused past `channel::parsed_max` bytes once parsed, each name counted in full, or
//! past `channel::stored_max` bytes once stored, and a host admits one write at a time. Stored
//! entries are not held to either. The bytes held are measured by this binary's allocator
//! (`common/peak.rs`).

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;
#[path = "common/peak.rs"]
mod peaks;

use common::*;
use ikigai_core::{Error, Verb};
use ikigai_layers::channel::{parsed_max, stored_max};
use ikigai_layers::config::DEFAULT_ENTRY_MAX;
use peaks::{alone, peak};

const MIB: usize = 1 << 20;

/// Every layer's `entry_max` set to `size`, or left to its default.
fn set_entry_max(f: &mut Fixture, size: Option<&str>) {
    for entry in std::fs::read_dir(f.config.path().join("layers")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let mut kept: Vec<String> = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("entry_max"))
            .map(String::from)
            .collect();
        kept.splice(0..0, size.map(|size| format!("entry_max = \"{size}\"")));
        std::fs::write(&path, kept.join("\n")).unwrap();
    }
    f.reopen();
}

/// `item(0)`, `item(1)`, … with commas, to about `bytes`.
fn list(bytes: usize, item: impl Fn(usize) -> String) -> String {
    let mut out = item(0);
    for i in 1.. {
        if out.len() >= bytes {
            break;
        }
        out += ",";
        out += &item(i);
    }
    out
}

/// What `out` is told about, and what `say` is, in Turtle: `pairs` more of its predicates.
fn turtle(tuple: bool, declared: &str, pairs: &str) -> String {
    if tuple {
        format!(
            "@prefix ik: <{IK}> . @prefix dcterms: <http://purl.org/dc/terms/> . {declared} \
             <urn:layer:tasks-bobby:offer:one> a ik:Offer ; dcterms:title \"One\" ; \
             ik:brief \"Do it.\" ; ik:repository <https://github.com/ikigai-rs/ikigai-layers> \
             {pairs} ."
        )
    } else {
        format!(
            "@prefix ik: <{IK}> . @prefix dcterms: <http://purl.org/dc/terms/> . {declared} \
             <urn:layer:new> a ik:Question ; ik:body \"one\" {pairs} ."
        )
    }
}

fn json_ld(tuple: bool, terms: &str, pairs: &str) -> String {
    if tuple {
        format!(
            r#"{{"@context": {{"ik": "{IK}", "dcterms": "http://purl.org/dc/terms/"{terms}}}, "@id": "urn:layer:tasks-bobby:offer:one", "@type": "ik:Offer", "dcterms:title": "One", "ik:brief": "Do it.", "ik:repository": {{"@id": "https://github.com/ikigai-rs/ikigai-layers"}}{pairs}}}"#
        )
    } else {
        format!(
            r#"{{"@context": {{"ik": "{IK}", "dcterms": "http://purl.org/dc/terms/"{terms}}}, "@id": "urn:layer:new", "@type": "ik:Question", "ik:body": "one"{pairs}}}"#
        )
    }
}

/// Writes of about `size` bytes that share one long name among many short uses of it.
fn with_one_long_name(tuple: bool, size: usize) -> Vec<(&'static str, String)> {
    let (long, rest) = ("x".repeat(size / 2), size * 2 / 5);
    let base = format!("@base <http://e/{long}> .");
    let prefix = format!("@prefix p: <http://e/{long}/> .");
    let term = format!(r#", "p": "http://e/{long}/""#);
    let members = |value: &str| list(rest, |i| format!(r#""t{i}":"{value}""#));
    vec![
        (
            "a prefix used many times",
            turtle(
                tuple,
                &prefix,
                &format!("; dcterms:subject {}", list(rest, |i| format!("p:{i}"))),
            ),
        ),
        (
            "prefixes that stand for the base",
            turtle(
                tuple,
                &format!(
                    "{base} {}",
                    list(rest, |i| format!("@prefix a{i}:<>.")).replace(',', "")
                ),
                "",
            ),
        ),
        (
            "prefixes whose names begin with `base.`",
            turtle(
                tuple,
                &format!(
                    "{base} {}",
                    list(rest, |i| format!("@prefix base.{i}:<>.")).replace(',', "")
                ),
                "",
            ),
        ),
        (
            "a prefix inside open brackets",
            turtle(
                tuple,
                &prefix,
                &format!(
                    "; dcterms:subject {}1{}",
                    "[p:a ".repeat(rest / 6),
                    "]".repeat(rest / 6)
                ),
            ),
        ),
        (
            "a JSON-LD prefix used many times",
            json_ld(
                tuple,
                &term,
                &format!(
                    r#", "dcterms:subject": [{}]"#,
                    list(rest, |_| r#"{"@id":"p:"}"#.into())
                ),
            ),
        ),
        (
            "terms that stand for a term",
            json_ld(tuple, &format!("{term}, {}", members("p:")), ""),
        ),
        (
            "terms under a term",
            json_ld(tuple, &format!("{term}, {}", members("p:a")), ""),
        ),
        (
            "one long property",
            json_ld(
                tuple,
                "",
                &format!(
                    r#", "http://e/{long}": [{}]"#,
                    list(rest, |i| (i % 10).to_string())
                ),
            ),
        ),
    ]
}

fn write(f: &Fixture, tuple: bool, content: &str) -> Result<String, Error> {
    if tuple {
        issue(
            &f.kernel,
            Verb::Sink,
            TUPLES,
            &[("content", content)],
            &tasker(&gonk()),
        )
        .map(|repr| text(&repr))
    } else {
        say(&f.kernel, "talk", &participant("bobby"), content)
    }
}

/// Every regular file under `dir`, with its bytes.
fn stored(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(stored(&path));
        } else if path.extension().is_some_and(|x| x == "ttl") {
            out.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
    out.sort();
    out
}

#[test]
fn a_write_past_the_maximum_is_refused_and_nothing_is_written() {
    let _one = alone();
    let mut f = fixture();
    for (size, bytes) in [(None, 15 << 10), (Some("128KiB"), 120 << 10)] {
        set_entry_max(&mut f, size);
        let max = parsed_max(size.map_or(DEFAULT_ENTRY_MAX, |_| 128 << 10));
        for tuple in [false, true] {
            let before = stored(f.state.path());
            let mut refused = 0;
            for (what, content) in with_one_long_name(tuple, bytes) {
                let (outcome, held) = peak(|| write(&f, tuple, &content));
                let past = matches!(&outcome, Err(e) if e.to_string().contains("once"));
                let large = matches!(&outcome, Err(e) if e.to_string().contains("stored, stamped"));
                match outcome {
                    Err(Error::InvalidArgument { name, detail }) => {
                        assert_eq!(name, "content", "{what}");
                        if past {
                            assert!(detail.contains(&format!("{max} bytes")), "{what}: {detail}");
                            assert!(detail.contains("horten the IRIs"), "{what}: {detail}");
                            assert!(
                                detail.ends_with(". Nothing was written"),
                                "{what}: {detail}"
                            );
                            refused += 1;
                        } else {
                            // Small enough to parse, and named in full too large to store; or its
                            // names stay in the parser, and the shapes admit what is left.
                            assert!(large || detail.contains("conform"), "{what}: {detail}");
                        }
                    }
                    // A small one may be an entry like any other.
                    other => assert!(size.is_none(), "{what}, {bytes} bytes: {other:?}"),
                }
                // Past either maximum it held the parse and its stamped copy at most, and within
                // both the validator had no more than `stored_max` to copy.
                assert!(held <= 3 * max + 4 * MIB, "{what}: {held} bytes held");
            }
            assert!(
                refused >= if size.is_none() { 4 } else { 7 },
                "{refused} refused"
            );
            if size.is_some() {
                assert_eq!(stored(f.state.path()), before, "nothing was written");
            }
            write(&f, tuple, &turtle(tuple, "", "")).expect("the next write is answered");
        }
        // `out` takes a tuple's name once.
        f = fixture();
    }
}

/// Entries at the size bound that write their names out are written, in either syntax.
#[test]
fn ordinary_writes_at_the_size_bound_are_written() {
    let _one = alone();
    let mut f = fixture();
    for (size, bytes) in [
        (None, DEFAULT_ENTRY_MAX),
        (Some("64KiB"), 64 << 10),
        (Some("256KiB"), 256 << 10),
    ] {
        set_entry_max(&mut f, size);
        let room = bytes - 1024;
        let about = |i: usize| format!("https://example.org/item/{i}");
        for content in [
            turtle(
                false,
                "",
                &format!(
                    "; dcterms:subject {}",
                    list(room, |i| format!("<{}>", about(i)))
                ),
            ),
            json_ld(
                false,
                "",
                &format!(
                    r#", "dcterms:subject": [{}]"#,
                    list(room, |i| format!(r#"{{"@id":"{}"}}"#, about(i)))
                ),
            ),
            json_ld(
                false,
                &format!(
                    ", {}",
                    list(room, |i| format!(
                        r#""term{i}": {{"@id": "ik:term{i}", "@type": "@id"}}"#
                    ))
                ),
                "",
            ),
            json_ld(
                false,
                "",
                &format!(
                    r#", "dcterms:subject": {{"@id": "urn:{}"}}"#,
                    "words-".repeat(room / 6)
                ),
            ),
        ] {
            assert!(
                content.len() <= bytes && content.len() > bytes - 2048,
                "{}",
                content.len()
            );
            write(&f, false, &content)
                .unwrap_or_else(|e| panic!("{} bytes, {}…: {e}", content.len(), &content[..200]));
        }
    }
}

/// The boundary is one byte: one more byte in one name takes a write past the maximum.
#[test]
fn a_write_at_the_maximum_is_written_and_one_byte_more_is_not() {
    let _one = alone();
    let mut f = fixture();
    set_entry_max(&mut f, Some("1MiB"));
    let max = parsed_max(MIB);
    // `uses` of one short name, and another padded by `pad`.
    let content = |uses: usize, pad: usize| {
        turtle(
            false,
            "@prefix p: <http://e/> .",
            &format!(
                "; dcterms:subject {}<urn:{}>",
                "p:a,".repeat(uses),
                "y".repeat(pad)
            ),
        )
    };
    let count = |content: &str| {
        let mut held =
            ikigai_rdf::ParsedBytes::for_turtle(content, None, usize::MAX, "content").unwrap();
        for triple in ikigai_layers::rdf::parse_turtle(content).unwrap() {
            held.add_triple(&triple).unwrap();
        }
        held.bytes()
    };
    let one = count(&content(2, 1)) - count(&content(1, 1));
    let uses = 1 + (max - count(&content(1, 1))) / one;
    let pad = 1 + max - count(&content(uses, 1));
    assert_eq!(count(&content(uses, pad)), max);
    write(&f, false, &content(uses, pad)).expect("at the maximum");
    let refusal = write(&f, false, &content(uses, pad + 1))
        .unwrap_err()
        .to_string();
    assert!(
        refusal.contains(&format!("more than {max} bytes")),
        "{refusal}"
    );
}

/// The size in a refusal that says `would be {n} bytes`.
fn would_be(refusal: &str) -> usize {
    let (_, rest) = refusal.split_once("would be ").expect(refusal);
    rest.split_once(" bytes").unwrap().0.parse().unwrap()
}

/// An entry and a tuple are held to `stored_max` as the host stores them: one byte past it is
/// refused with both sizes, before the shapes are asked, and nothing is written.
#[test]
fn a_write_is_stored_within_the_maximum_and_not_one_byte_past_it() {
    let _one = alone();
    for (size, entry_max) in [("8KiB", 8 << 10), ("16KiB", 16 << 10)] {
        for (tuple, noun) in [(false, "entry"), (true, "tuple")] {
            let mut f = fixture();
            set_entry_max(&mut f, Some(size));
            let max = stored_max(entry_max);
            // Names the host writes in full, and one more padded by `pad`.
            let content = |pad: usize| {
                turtle(
                    tuple,
                    &format!("@prefix p: <http://e/{}/> .", "x".repeat(1000)),
                    &format!(
                        "; dcterms:subject {}<urn:{}>",
                        (0..max / 1024 - 1)
                            .map(|i| format!("p:{i},"))
                            .collect::<String>(),
                        "y".repeat(pad)
                    ),
                )
            };
            let before = stored(f.state.path());
            let refusal = write(&f, tuple, &content(3000)).unwrap_err().to_string();
            let pad = 3000 - (would_be(&refusal) - max);
            let refusal = write(&f, tuple, &content(pad + 1)).unwrap_err().to_string();
            assert!(
                refusal.contains(&format!("this {noun} would be {} bytes", max + 1))
                    && refusal.contains(&format!("the {max} bytes layer `"))
                    && refusal.contains("send a smaller"),
                "{refusal}"
            );
            assert_eq!(stored(f.state.path()), before, "nothing was written");
            match write(&f, tuple, &content(pad)) {
                Ok(iri) => {
                    assert!(!tuple);
                    let kept = source(&f.kernel, &iri, &[], &member(&participant("bobby")));
                    assert_eq!(kept.len(), max);
                }
                // An offer's shapes admit no subject: its size is no longer what refuses it.
                Err(e) => assert!(tuple && e.to_string().contains("does not conform"), "{e}"),
            }
        }
    }
}

/// With an entries budget too, the smaller of the two applies, and says which it is.
#[test]
fn the_smaller_of_the_budget_and_the_maximum_applies() {
    let _one = alone();
    let mut f = fixture();
    let [content, tuple] = [false, true].map(|tuple| {
        turtle(
            tuple,
            &format!("@prefix p: <http://e/{}/> .", "x".repeat(1000)),
            &format!("; dcterms:subject {}", list(1 << 10, |i| format!("p:{i}"))),
        )
    });
    for (budget, said) in [
        (32 << 10, "entries budget of 32768 bytes"),
        (1 << 20, "the 131072 bytes layer `talk` stores of one"),
    ] {
        f.config
            .write("layers.toml", &format!("[entries]\nmax_bytes = {budget}\n"));
        f.reopen();
        let refusal = write(&f, false, &content).unwrap_err().to_string();
        assert!(refusal.contains(said), "{refusal}");
        let refusal = write(&f, true, &tuple).unwrap_err().to_string();
        assert!(
            refusal.contains("this tuple would be")
                && refusal.contains(&said.replace("`talk`", "`tasks-bobby`")),
            "{refusal}"
        );
    }
}

/// What people write, as large as a layer takes it, is stored within the maximum.
#[test]
fn ordinary_writes_at_the_size_bound_are_stored() {
    let _one = alone();
    let mut f = fixture();
    let context: serde_json::Value = serde_json::from_str(CONTEXT).unwrap();
    let context = &context["@context"];
    for entry_max in [2 << 10, 16 << 10, 64 << 10, 256 << 10] {
        set_entry_max(&mut f, Some(&format!("{}KiB", entry_max >> 10)));
        let room = entry_max - 1200;
        let question = |body: &str, subjects: String| {
            format!(
                r#"{{"@context":{context},"@id":"urn:layer:new","@type":"Question","body":"{body}","subject":[{subjects}]}}"#
            )
        };
        for (what, content) in [
            (
                "a body of control characters",
                turtle(false, "", "").replace("\"one\"", &format!("\"{}\"", "\u{1}".repeat(room))),
            ),
            (
                "a body of short lines",
                turtle(false, "", "").replace(
                    "\"one\"",
                    &format!("\"\"\"{}\"\"\"", "- a\n".repeat(room / 4)),
                ),
            ),
            (
                "prefixed names",
                turtle(
                    false,
                    "@prefix ex: <https://example.org/vocabulary/items/> .",
                    &format!(
                        "; dcterms:subject {}",
                        list(room, |i| format!("ex:item{i}"))
                    ),
                ),
            ),
            (
                "names in full, in the layer's context",
                question(
                    "one",
                    list(room, |i| format!(r#""https://example.org/item/{i}""#)),
                ),
            ),
            (
                "names under a prefix, in the layer's context",
                question("one", list(room, |i| format!(r#""ik:item{i}""#))),
            ),
        ] {
            assert!(content.len() <= entry_max, "{what}: {}", content.len());
            let iri = write(&f, false, &content)
                .unwrap_or_else(|e| panic!("{what}, {} bytes: {e}", content.len()));
            let kept = source(&f.kernel, &iri, &[], &member(&participant("bobby"))).len();
            println!(
                "{entry_max:>7} {what:<46} {:>7} sent {kept:>8} stored, {:.2} times entry_max",
                content.len(),
                kept as f64 / entry_max as f64
            );
            assert!(kept <= stored_max(entry_max));
        }
    }
}

/// Stored entries are not held to either maximum: one past both opens, reads and is followed.
#[test]
fn an_entry_stored_past_the_maximum_still_reads_and_opens() {
    let _one = alone();
    let mut f = fixture();
    let iri = write(&f, false, &turtle(false, "", "")).expect("a small entry");
    let [(path, small)] = &stored(f.state.path())[..] else {
        panic!("one entry is one file");
    };
    // The same file with more in it, sealed as the host seals it.
    let small = String::from_utf8(unsealed(f.config.path(), small)).unwrap();
    let long = "x".repeat(8000);
    let large = small.replacen(
        "ik:body \"one\"",
        &format!(
            "dcterms:subject {} ;\n\tik:body \"one\"",
            list(9 * MIB, |i| format!("<http://e/{long}/{i}>"))
        ),
        1,
    );
    assert!(large.len() > parsed_max(DEFAULT_ENTRY_MAX) && large.len() > 9 * MIB);
    std::fs::write(path, sealed(f.config.path(), large.as_bytes())).unwrap();
    f.reopen();
    let cap = member(&participant("bobby"));
    assert_eq!(source(&f.kernel, &iri, &[], &cap), large);
    assert!(source(&f.kernel, "urn:layer:talk:feed", &[("after", "0")], &cap).contains(&iri));
    assert!(source(&f.kernel, "urn:layer:talk:entries", &[], &cap).contains(&large));
    write(&f, false, &turtle(false, "", "")).expect("the next write");
}

/// The host's own answers are read with no maximum on their triples.
#[test]
fn a_large_answer_the_host_wrote_is_read() {
    let _one = alone();
    let long = "x".repeat(64 << 10);
    let text = format!(
        "@prefix ik: <{IK}> .\n<urn:layer:talk:entry:1> <http://e/{long}> {} .",
        list(5 << 10, |i| i.to_string())
    );
    let triples = ikigai_layers::rdf::parse_turtle(&text).unwrap();
    assert!(triples.len() * long.len() > ikigai_rdf::DEFAULT_MAX_PARSED_BYTES);
    // Five thousand entries one after another, each with the prefixes the host writes.
    let entry = |i: usize| {
        format!(
            "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
             @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
             @prefix dcterms: <http://purl.org/dc/terms/> .\n\
             @prefix prov: <http://www.w3.org/ns/prov#> .\n\
             @prefix ik: <{IK}> .\n@prefix layers: <https://ikigai-rs.dev/ns/layers#> .\n\
             <urn:layer:talk:entry:{i}> a ik:Message ; ik:body \"{i}\" ; ik:seq {i} .\n"
        )
    };
    let many: String = (0..5_000).map(entry).collect();
    assert_eq!(
        ikigai_layers::rdf::parse_turtle(&many).unwrap().len(),
        15_000
    );
}

/// What another host's door answered is counted, and what this host stored is not.
#[test]
fn an_answer_from_another_host_is_read_within_a_maximum() {
    use ikigai_layers::{gateway, rdf};

    let _one = alone();
    let representation = ikigai_core::Representation::new(
        ikigai_core::ReprType::new("text/plain"),
        "x".repeat(700 << 10).into_bytes(),
    );
    let asked = gateway::Asked {
        subject: "urn:layer:gw:request:c".into(),
        correlation: "c".into(),
        asker: participant("bobby"),
        ask: gateway::Ask::new(Verb::Source, ikigai_core::Iri::parse("urn:data:a").unwrap()),
    };
    let reply = gateway::reply_turtle("gw", &asked, &Ok(representation.clone()));
    // As large as a layer takes it.
    let answer = gateway::parse_reply("gw", "c", &reply).unwrap().unwrap();
    assert_eq!(answer.bytes, representation.bytes);

    let long = format!(
        "@prefix p: <http://e/{}/> .\n{reply}\n<urn:s> <urn:p> {} .",
        "x".repeat(16 << 10),
        list(32 << 10, |i| format!("p:{i}"))
    );
    let (outcome, held) = peak(|| gateway::parse_reply("gw", "c", &long).map(|_| ()));
    let refusal = outcome.unwrap_err();
    assert!(
        refusal.contains(&format!("more than {} bytes", rdf::MAX_ANSWER_PARSED)),
        "{refusal}"
    );
    assert!(held <= 2 * rdf::MAX_ANSWER_PARSED, "{held} bytes held");
    assert!(gateway::parse_request("gw", &long).is_err());
    rdf::parse_turtle(&long).expect("not counted");
}

/// A refusal by the shapes names each property briefly, however long its IRI is.
#[test]
fn a_shapes_refusal_is_short_however_long_the_names_are() {
    let _one = alone();
    let f = fixture();
    let content = turtle(
        false,
        &format!("@prefix p: <http://e/{}/> .", "x".repeat(2000)),
        &(0..40).map(|i| format!("; p:{i} 1")).collect::<String>(),
    );
    let refusal = write(&f, false, &content).unwrap_err().to_string();
    assert!(refusal.contains("does not conform"), "{}", refusal.len());
    assert!(refusal.len() <= 16 << 10, "{} bytes", refusal.len());
}

/// Ten of the largest entries a layer takes answer within ten times what it stores of one.
#[test]
fn an_answer_of_many_entries_is_bounded() {
    let _one = alone();
    let f = fixture();
    let max = stored_max(DEFAULT_ENTRY_MAX);
    let content = turtle(
        false,
        &format!("@prefix p: <http://e/{}/> .", "x".repeat(8000)),
        &format!(
            "; dcterms:subject {}",
            (0..15)
                .map(|i| format!("p:{i}"))
                .collect::<Vec<_>>()
                .join(",")
        ),
    );
    for _ in 0..10 {
        write(&f, false, &content).expect("within the maximum");
    }
    let cap = member(&participant("bobby"));
    let (answer, held) = peak(|| source(&f.kernel, "urn:layer:talk:entries", &[], &cap).len());
    assert!(
        answer > 9 * max && answer <= 10 * max,
        "{answer} bytes answered"
    );
    assert!(held <= 40 * max, "{held} bytes held");
}

/// Answers one entry's name, and never: a write that names it waits there, holding its turn.
struct Waits;

#[async_trait::async_trait]
impl ikigai_core::Endpoint for Waits {
    async fn invoke(
        &self,
        _: &ikigai_core::Invocation<'_>,
    ) -> ikigai_core::Result<ikigai_core::Representation> {
        futures::future::pending().await
    }
    fn name(&self) -> &str {
        "waits"
    }
}

/// One write at a time on a host, on whichever layers; reads and takes do not wait; and a write
/// abandoned while it waits, or while it holds the turn, holds nobody up.
#[test]
fn writes_take_turns_and_an_abandoned_one_frees_its_turn() {
    use futures::FutureExt;
    use ikigai_core::{EndpointSpace, Exact, Fallback, Iri, Space};
    use std::sync::Arc;

    let _one = alone();
    let mut f = fixture();
    let talk = std::fs::read_to_string(f.config.path().join("layers/talk.toml")).unwrap();
    f.config.write(
        "layers/talk.toml",
        &format!(
            "{talk}\n[[reference]]\npath = \"{IK}inReplyTo\"\nlayer = \"notes\"\nclass = \"{IK}Message\"\n"
        ),
    );
    f.reopen();
    let target = "urn:layer:notes:entry:01m4hhr0z80000000000001";
    let mut waits = EndpointSpace::new();
    waits = waits.bind(Exact::new(Iri::parse(target).unwrap()), Waits);
    let spaces: Vec<Arc<dyn Space>> =
        vec![Arc::new(waits), Arc::new(ikigai_layers::space(&f.host))];
    let kernel = kernel_from(Arc::new(Fallback::new(spaces)));
    let bobby = member(&participant("bobby"));
    let gonk = tasker(&gonk());
    let reply = format!(
        "@prefix ik: <{IK}> . <urn:layer:new> a ik:Message ; ik:body \"b\" ; ik:inReplyTo <{target}> ."
    );
    let (note, one, two) = (message("note"), offer("one"), offer("two"));
    let out =
        |content: &str| kernel.issue(request(Verb::Sink, TUPLES, &[("content", content)]), &gonk);
    let say = |layer: &str, content: &str| {
        kernel.issue(
            request(
                Verb::Sink,
                &format!("urn:layer:{layer}:say"),
                &[("content", content)],
            ),
            &bobby,
        )
    };

    out(&two)
        .now_or_never()
        .expect("nobody holds the turn")
        .unwrap();
    let mut holds = Box::pin(say("talk", &reply));
    assert!(
        (&mut holds).now_or_never().is_none(),
        "it waits for what it names"
    );
    // On other layers, and either verb.
    let mut waiting = Box::pin(say("notes", &note));
    let mut abandoned = Box::pin(out(&one));
    let mut last = Box::pin(out(&one));
    for write in [&mut waiting, &mut abandoned, &mut last] {
        assert!(write.now_or_never().is_none(), "one write at a time");
    }
    // Reads, and a take, which parses nothing its caller sent.
    for (iri, args) in [
        ("urn:layer:talk:entries", &[][..]),
        ("urn:layer:notes:feed", &[("after", "0")][..]),
    ] {
        kernel
            .issue(request(Verb::Source, iri, args), &bobby)
            .now_or_never()
            .expect("a read does not wait")
            .unwrap();
    }
    let two = offer_iri("two");
    kernel
        .issue(request(Verb::Delete, TUPLES, &[("tuple", &two)]), &gonk)
        .now_or_never()
        .expect("a take does not wait")
        .unwrap();
    drop(abandoned);
    drop(holds);
    // In the order they asked.
    assert!((&mut last).now_or_never().is_none());
    waiting.now_or_never().expect("its turn").unwrap();
    last.now_or_never().expect("its turn").unwrap();
}

/// Twenty writes at once hold what one does, and what each was sent.
#[test]
fn twenty_writes_at_once_hold_what_one_does() {
    let _one = alone();
    let mut f = fixture();
    set_entry_max(&mut f, Some("64KiB"));
    // Within the maximum once parsed, and too large to store, so nothing of it is kept.
    let content = turtle(
        false,
        &format!("@prefix p: <http://e/{}/> .", "x".repeat(4000)),
        &format!("; dcterms:subject {}", list(30 << 10, |i| format!("p:{i}"))),
    );
    let refused = || {
        let refusal = write(&f, false, &content).unwrap_err().to_string();
        assert!(refusal.contains("stored, stamped"), "{refusal}");
    };
    let ((), one) = peak(refused);
    let ((), twenty) = peak(|| {
        std::thread::scope(|scope| {
            for _ in 0..20 {
                scope.spawn(refused);
            }
        })
    });
    assert!(one > 16 * MIB, "{one} bytes held by one");
    assert!(
        twenty <= one + 20 * 4 * content.len() + MIB,
        "{one} bytes held by one, {twenty} by twenty"
    );
}
