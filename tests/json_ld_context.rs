//! A JSON-LD entry or tuple whose context has terms that lead to one another more than 64 deep
//! (`ikigai_rdf::MAX_JSON_LD_CONTEXT_DEPTH`) is refused before the parse (ledger #5512).
//!
//! Such a context is only two JSON levels deep, so the nesting bound alone does not refuse it,
//! and the parse runs on the caller's thread, which on a door has 2 MiB of stack. Each write
//! here runs in a CHILD PROCESS (this test binary re-executed with [`PROBE`] set) on its own
//! 2 MiB thread, as on a door, so that if a write ever stops the process, this test fails
//! naming the signal and the rest of the suite still reports. After each refusal the child
//! makes an ordinary write and reads it back: the host still answers the next request.

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;

use common::*;
use ikigai_core::{Capability, Verb};

/// The environment variable that turns [`probe_child`] on and names its case.
const PROBE: &str = "IKIGAI_LAYERS_CONTEXT_PROBE";

/// Every layer's `entry_max` raised to 1 MiB, so the size bound does not refuse these bodies
/// first: the bound under test is the context's.
fn raise_entry_max(f: &mut Fixture) {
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
        std::fs::write(
            &path,
            format!("entry_max = \"1MiB\"\n{}\n", kept.join("\n")),
        )
        .unwrap();
    }
    f.reopen();
}

/// Context members `"{name(0)}": "urn:ex:"`, then each term a compact IRI on the one before,
/// `n` terms in all: a chain `n` deep.
fn chain(n: usize, name: impl Fn(usize) -> String) -> String {
    let mut members = vec![format!("\"{}\": \"urn:ex:\"", name(0))];
    for i in 1..n {
        members.push(format!("\"{}\": \"{}:x\"", name(i), name(i - 1)));
    }
    members.join(", ")
}

fn terms(n: usize) -> String {
    chain(n, |i| format!("t{i}"))
}

/// A message entry whose context also carries `extra` members.
fn entry_with(extra: &str) -> String {
    format!(
        r#"{{"@context": {{"ik": "{IK}", {extra}}}, "@id": "urn:layer:new", "@type": "ik:Message", "ik:body": "chained"}}"#
    )
}

/// A tuple whose context also carries `extra` members.
fn tuple_with(extra: &str) -> String {
    format!(
        r#"{{"@context": {{"ik": "{IK}", "dcterms": "http://purl.org/dc/terms/", {extra}}}, "@id": "urn:layer:tasks-bobby:offer:chained", "@type": "ik:Offer", "dcterms:title": "Task chained", "ik:brief": "Do it.", "ik:repository": {{"@id": "https://github.com/ikigai-rs/ikigai-layers"}}}}"#
    )
}

/// The body of `case`, and whether it is a `say` (else an `out`).
fn case_body(case: &str) -> (String, bool) {
    match case {
        "chain-65" => (entry_with(&terms(65)), true),
        "chain-1500" => (entry_with(&terms(1500)), true),
        "chain-40000" => (entry_with(&terms(40_000)), true),
        "tuple-chain-1500" => (tuple_with(&terms(1500)), false),
        // An innocent `@context` first, and the chain in a second one.
        "repeated-context" => (
            format!(
                r#"{{"@context": {{"ik": "{IK}"}}, "@context": {{"ik": "{IK}", {}}}, "@id": "urn:layer:new", "@type": "ik:Message", "ik:body": "chained"}}"#,
                terms(1500)
            ),
            true,
        ),
        // A well-formed entry, then a second document with the chain.
        "text-after" => (
            format!("{}\n{}", message_json("first"), entry_with(&terms(1500))),
            true,
        ),
        // `@1`, `@2`, … are terms, not keywords: only `@` and letters is a keyword.
        "at-digit-terms" => (entry_with(&chain(1500, |i| format!("@{}", i + 1))), true),
        other => panic!("no case named {other}"),
    }
}

/// An ordinary JSON-LD message.
fn message_json(body: &str) -> String {
    format!(
        r#"{{"@context": {{"ik": "{IK}"}}, "@id": "urn:layer:new", "@type": "ik:Message", "ik:body": "{body}"}}"#
    )
}

/// The child's half: inert unless a parent named a case. It makes the write on its own 2 MiB
/// thread, then an ordinary write and a read on another, prints the outcome on one line, and
/// exits before the harness can.
#[test]
fn probe_child() {
    let Ok(case) = std::env::var(PROBE) else {
        return;
    };
    let mut f = fixture();
    raise_entry_max(&mut f);
    let (body, is_say) = case_body(&case);
    let (iri, cap): (&str, Capability) = if is_say {
        ("urn:layer:talk:say", member(&participant("bobby")))
    } else {
        (TUPLES, tasker(&gonk()))
    };
    let on_door_stack = |work: &(dyn Fn() -> String + Sync)| {
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn_scoped(scope, work)
                .expect("a thread")
                .join()
                .expect("the work returns rather than panicking")
        })
    };
    let outcome =
        on_door_stack(
            &|| match issue(&f.kernel, Verb::Sink, iri, &[("content", &body)], &cap) {
                Err(ikigai_core::Error::InvalidArgument { name, detail }) => {
                    format!("refused {name}: {detail}")
                }
                other => format!("not refused: {other:?}"),
            },
        );
    let next = on_door_stack(&|| {
        let said = match say(
            &f.kernel,
            "talk",
            &participant("bobby"),
            &message_json("next"),
        ) {
            Ok(iri) => iri,
            Err(e) => return format!("the next write failed: {e}"),
        };
        match issue(
            &f.kernel,
            Verb::Source,
            &said,
            &[],
            &member(&participant("bobby")),
        ) {
            Ok(repr) if text(&repr).contains("next") => "answered".to_string(),
            other => format!("the next read failed: {other:?}"),
        }
    });
    println!(
        "\nOUTCOME {} | NEXT {}",
        outcome.replace('\n', " "),
        next.replace('\n', " ")
    );
    // `exit` runs no destructors: remove the scratch directories first.
    drop(f);
    std::process::exit(0);
}

/// The parent's half: run `case` in a child process and return the outcome it printed, or fail
/// naming how the child died.
fn probe(case: &str) -> String {
    let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
        .args(["--exact", "probe_child", "--nocapture", "--test-threads=1"])
        .env(PROBE, case)
        .output()
        .expect("the probe child runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the `{case}` write did not survive a 2 MiB thread ({}): {}",
        out.status,
        stderr
            .lines()
            .find(|l| l.contains("overflow"))
            .unwrap_or(&stderr)
    );
    let at = stdout
        .find("\nOUTCOME ")
        .unwrap_or_else(|| panic!("the `{case}` probe reported nothing: {stdout}"));
    stdout[at + "\nOUTCOME ".len()..]
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

#[test]
fn a_chained_context_is_refused_before_the_parse() {
    for case in [
        "chain-65",
        "chain-1500",
        "chain-40000",
        "tuple-chain-1500",
        "repeated-context",
        "at-digit-terms",
    ] {
        let outcome = probe(case);
        assert!(
            outcome.starts_with("refused content: ")
                && outcome.contains("terms lead to one another more than 64 deep"),
            "`{case}`: a refusal of the context chain, not {outcome}"
        );
        assert!(outcome.ends_with("| NEXT answered"), "`{case}`: {outcome}");
    }
    let outcome = probe("text-after");
    assert!(
        outcome.starts_with("refused content: ") && outcome.contains("not well-formed JSON"),
        "text after the body: a refusal, not {outcome}"
    );
    assert!(outcome.ends_with("| NEXT answered"), "{outcome}");
}

/// A chain at the bound, and a context of many independent terms, are still written: the
/// rule refuses only chains no entry needs.
#[test]
fn a_context_within_the_bound_is_written() {
    let mut f = fixture();
    raise_entry_max(&mut f);
    let bobby = participant("bobby");
    say(&f.kernel, "talk", &bobby, &entry_with(&terms(64))).expect("a chain 64 deep");
    let independent: Vec<String> = (0..2000)
        .map(|i| format!("\"u{i}\": \"urn:ex:{i}\""))
        .collect();
    say(
        &f.kernel,
        "talk",
        &bobby,
        &entry_with(&independent.join(", ")),
    )
    .expect("2000 independent terms");
}

/// An entry stored before this check, from JSON-LD the check now refuses, is stored as the
/// Turtle of its triples: the context is not kept, so nothing read, followed or opened again
/// is checked against it. Its triples are written as such a write stored them (parsed here on
/// a large stack), and the host reads them, answers the feed, and opens again over them.
#[test]
fn an_entry_stored_from_a_chained_context_still_reads_and_opens() {
    let mut f = fixture();
    let bobby = participant("bobby");
    let refused = entry_with(&terms(65));
    assert!(
        say(&f.kernel, "talk", &bobby, &refused).is_err(),
        "now refused"
    );
    // What a host before this check stored for that write: the Turtle of its triples.
    let turtle = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            let mut out = String::new();
            for quad in oxrdfio::RdfParser::from_format(
                oxrdfio::RdfFormat::from_media_type("application/ld+json").expect("JSON-LD"),
            )
            .for_slice(refused.as_bytes())
            {
                let quad = quad.expect("the chain parses on a large stack");
                out.push_str(&format!(
                    "{} {} {} .\n",
                    quad.subject, quad.predicate, quad.object
                ));
            }
            out
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(turtle.contains("chained"), "{turtle}");
    let iri = say(&f.kernel, "talk", &bobby, &turtle).expect("its triples are an entry");
    let stored: Vec<_> = files(f.state.path());
    assert!(!stored.is_empty());
    for file in &stored {
        let text = unsealed(f.config.path(), &std::fs::read(file).unwrap());
        assert!(
            !String::from_utf8_lossy(&text).contains("@context"),
            "{} keeps no JSON-LD context",
            file.display()
        );
    }
    f.reopen();
    let cap = member(&bobby);
    assert!(source(&f.kernel, &iri, &[], &cap).contains("chained"));
    assert!(source(&f.kernel, "urn:layer:talk:feed", &[("after", "0")], &cap).contains(&iri));
}

/// Every regular file under `dir`, recursively.
fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path));
        } else if path.extension().is_some_and(|x| x == "ttl") {
            out.push(path);
        }
    }
    out
}
