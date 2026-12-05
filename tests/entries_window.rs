//! The newest-first read (`last=`) and the byte budget on every entries answer (ledger #4749).
//!
//! Before: `last=` was an argument no entry list declared, so it was ignored and the read
//! answered from the start of the layer, and nothing bounded an answer by size, so a reader
//! wanting the newest few entries got the whole layer with every body.

#![cfg(feature = "host")]

mod common;

use common::*;
use ikigai_core::{Capability, Error, Iri, Request, Resolution, Scope, Space, Verb};
use ikigai_layers::config;

const ENTRIES: &str = "urn:layer:talk:entries";
const METADATA: &str = "urn:layer:talk:entry-metadata";
const CONTINUE_AFTER: &str = "https://ikigai-rs.dev/ns/layers#continueAfter";

fn author() -> String {
    participant("bobby")
}

/// A reader of `talk`'s entries and its metadata.
fn reader() -> Capability {
    cap(
        &author(),
        &[
            "urn:cap:layer:read:talk",
            "urn:cap:layer:read-metadata:talk",
        ],
    )
}

/// Say `n` messages on the fixture's `talk`, answering their IRIs in feed order. Each is about
/// a kilobyte stored, so a budget (at least `entry_max` plus the stored overhead) holds a few.
fn say_many(f: &Fixture, n: usize) -> Vec<String> {
    (1..=n)
        .map(|i| {
            say(
                &f.kernel,
                "talk",
                &author(),
                &message(&format!("message {i} {}", "x".repeat(600))),
            )
            .unwrap()
        })
        .collect()
}

/// The `ik:seq`s an entries answer holds, in the order it holds them.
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

/// The `layers:continueAfter` an answer carries, if any.
fn continue_after(turtle: &str) -> Option<(String, u64)> {
    triples(turtle)
        .iter()
        .find(|t| t.predicate.as_str() == CONTINUE_AFTER)
        .map(|t| match &t.object {
            oxrdf::Term::Literal(l) => (t.subject.to_string(), l.value().parse().unwrap()),
            other => panic!("{other}"),
        })
}

fn read(f: &Fixture, iri: &str, args: &[(&str, &str)]) -> Result<String, Error> {
    issue(&f.kernel, Verb::Source, iri, args, &reader()).map(|r| text(&r))
}

fn refused_argument(result: Result<String, Error>) -> (String, String) {
    match result {
        Err(Error::InvalidArgument { name, detail }) => (name, detail),
        other => panic!("expected InvalidArgument, got {other:?}"),
    }
}

/// Every layer's `entry_max` set to `size` (a host refuses a budget below the largest), so a
/// test can use a budget of a few entries.
fn lower_entry_max(f: &Fixture, size: &str) {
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
        // Top-level keys come before any table, so the new one goes first.
        std::fs::write(
            &path,
            format!("entry_max = \"{size}\"\n{}\n", kept.join("\n")),
        )
        .unwrap();
    }
}

/// The fixture again with `layers.toml` saying `[entries] max_bytes = budget`, and every layer's
/// `entry_max` at 1 byte (entries already said stay as they are), so the smallest budget a host
/// takes is [`config::ENTRY_STORED_OVERHEAD`] and one more byte.
fn with_budget(f: &mut Fixture, budget: usize) {
    assert!(budget > config::ENTRY_STORED_OVERHEAD, "{budget}");
    lower_entry_max(f, "1B");
    f.config
        .write("layers.toml", &format!("[entries]\nmax_bytes = {budget}\n"));
    f.reopen();
}

/// Each entry's stored Turtle, the measure the budget counts, as the entry itself answers it.
fn size_of(f: &Fixture, iri: &str) -> usize {
    read(f, iri, &[]).unwrap().len()
}

#[test]
fn last_answers_the_newest_entries_in_feed_order() {
    let f = fixture();
    let said = say_many(&f, 5);
    let one = read(&f, ENTRIES, &[("last", "1")]).unwrap();
    assert_eq!(seqs(&one), [5], "{one}");
    assert!(one.contains(&said[4]) && !one.contains(&said[3]), "{one}");
    let three = read(&f, ENTRIES, &[("last", "3")]).unwrap();
    assert_eq!(seqs(&three), [3, 4, 5], "in feed order: {three}");
    // The layer's size, and above it: the whole layer, the same answer.
    let all = read(&f, ENTRIES, &[("last", "5")]).unwrap();
    assert_eq!(seqs(&all), [1, 2, 3, 4, 5]);
    assert_eq!(read(&f, ENTRIES, &[("last", "6")]).unwrap(), all);
    assert_eq!(read(&f, ENTRIES, &[("last", "1000")]).unwrap(), all);
    // And the same entries a forward read answers: nothing about an entry differs.
    assert_eq!(all, read(&f, ENTRIES, &[]).unwrap());
    assert_eq!(
        three,
        read(&f, ENTRIES, &[("after", "2"), ("limit", "3")]).unwrap()
    );
    // No entry says a budget cut it.
    assert_eq!(continue_after(&all), None);
}

#[test]
fn last_on_an_empty_layer_answers_nothing() {
    let f = fixture();
    let none = read(&f, ENTRIES, &[("last", "3")]).unwrap();
    assert!(seqs(&none).is_empty(), "{none}");
    let meta = read(&f, METADATA, &[("last", "3")]).unwrap();
    assert!(triples(&meta).is_empty(), "{meta}");
}

#[test]
fn last_outside_its_bounds_is_refused_naming_it() {
    let f = fixture();
    say_many(&f, 2);
    for (asked, said) in [
        ("0", "0 is outside 1..=1000"),
        ("1001", "1001 is outside 1..=1000"),
    ] {
        let (name, detail) = refused_argument(read(&f, ENTRIES, &[("last", asked)]));
        assert_eq!(name, "last");
        assert_eq!(detail, said);
    }
    let (name, detail) = refused_argument(read(&f, ENTRIES, &[("last", "-1")]));
    assert_eq!(
        (name.as_str(), detail.as_str()),
        ("last", "`-1` is not a non-negative integer")
    );
}

#[test]
fn last_with_after_or_limit_is_refused_naming_both() {
    let f = fixture();
    say_many(&f, 2);
    for (other, value) in [("after", "0"), ("after", "1"), ("limit", "5")] {
        for iri in [ENTRIES, METADATA, "urn:layer:talk:graph:bobby"] {
            let (name, detail) = refused_argument(read(&f, iri, &[("last", "1"), (other, value)]));
            assert_eq!(name, "last", "{iri}");
            assert!(
                detail.contains("last=") && detail.contains(&format!("{other}=")),
                "{iri}: {detail}"
            );
        }
    }
}

#[test]
fn last_counts_after_from_and_type() {
    let f = fixture();
    let other = participant("brian");
    let question =
        format!("@prefix ik: <{IK}> .\n<urn:layer:new> a ik:Question ; ik:body \"q\" .\n");
    // 1 author, 2 other, 3 author (question), 4 other (question), 5 author.
    say(&f.kernel, "talk", &author(), &message("a")).unwrap();
    say(&f.kernel, "talk", &other, &message("b")).unwrap();
    say(&f.kernel, "talk", &author(), &question).unwrap();
    say(&f.kernel, "talk", &other, &question).unwrap();
    say(&f.kernel, "talk", &author(), &message("c")).unwrap();
    let from = read(&f, ENTRIES, &[("from", &author()), ("last", "2")]).unwrap();
    assert_eq!(seqs(&from), [3, 5], "{from}");
    let from_other = read(&f, ENTRIES, &[("from", &other), ("last", "5")]).unwrap();
    assert_eq!(seqs(&from_other), [2, 4], "{from_other}");
    let class = format!("{IK}Question");
    let typed = read(&f, ENTRIES, &[("type", &class), ("last", "1")]).unwrap();
    assert_eq!(seqs(&typed), [4], "{typed}");
    let both = read(
        &f,
        ENTRIES,
        &[("type", &class), ("from", &author()), ("last", "1")],
    )
    .unwrap();
    assert_eq!(seqs(&both), [3], "{both}");
    // An author's graph pages the same way.
    let graph = read(&f, "urn:layer:talk:graph:bobby", &[("last", "2")]).unwrap();
    assert_eq!(seqs(&graph), [3, 5], "{graph}");
    // And the metadata, with no bodies.
    let meta = read(&f, METADATA, &[("last", "2")]).unwrap();
    assert_eq!(seqs(&meta), [4, 5], "{meta}");
    assert!(
        !meta.contains("ik:body") && !meta.contains("#body"),
        "{meta}"
    );
}

#[test]
fn last_is_declared_with_its_class_and_beside_after_and_limit_at_most_one() {
    let f = fixture();
    for iri in [ENTRIES, METADATA, "urn:layer:talk:graph:bobby"] {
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
        let last = action
            .inputs
            .iter()
            .find(|input| input.name == "last")
            .unwrap_or_else(|| panic!("{iri} declares no last="));
        assert!(!last.required);
        assert_eq!(
            last.class.as_deref(),
            Some("http://www.w3.org/2001/XMLSchema#positiveInteger")
        );
        assert!(last.summary.contains("1 to 1000"), "{}", last.summary);
        let groups: Vec<Vec<String>> = action.groups.iter().map(|g| g.members.clone()).collect();
        assert!(
            groups.contains(&vec!["after".into(), "last".into()]),
            "{groups:?}"
        );
        assert!(
            groups.contains(&vec!["last".into(), "limit".into()]),
            "{groups:?}"
        );
    }
}

#[test]
fn last_needs_the_same_read_capability() {
    let f = fixture();
    say_many(&f, 2);
    // urn:cap:layer:read:talk reads entries, as before; another layer's read does not.
    let only_read = cap(&author(), &["urn:cap:layer:read:talk"]);
    let answer = issue(
        &f.kernel,
        Verb::Source,
        ENTRIES,
        &[("last", "1")],
        &only_read,
    );
    assert_eq!(seqs(&text(&answer.unwrap())), [2]);
    for wrong in ["urn:cap:layer:feed:talk", "urn:cap:layer:read:notes"] {
        let denied = issue(
            &f.kernel,
            Verb::Source,
            ENTRIES,
            &[("last", "1")],
            &cap(&author(), &[wrong]),
        );
        assert!(
            matches!(denied, Err(Error::Denied(_))),
            "{wrong}: {denied:?}"
        );
    }
}

#[test]
fn there_is_no_budget_unless_layers_toml_sets_one() {
    let f = fixture();
    assert_eq!(f.host.entries_budget(), None);
    let layers = config::load_layers(f.config.path()).unwrap();
    for (table, bytes) in [
        ("[entries]\nmax_bytes = \"1MiB\"\n", Some(1024 * 1024)),
        ("[entries]\nmax_bytes = 65536\n", Some(65536)),
        ("[entries]\nmax_bytes = \"18KiB\"\n", Some(18432)),
        ("[entries]\n", None),
        ("[match]\nbudget_ms = 100\n", None),
    ] {
        f.config.write("layers.toml", table);
        assert_eq!(
            config::load_entries_budget(f.config.path(), &layers).unwrap(),
            bytes,
            "{table}"
        );
    }
    std::fs::remove_file(f.config.path().join("layers.toml")).unwrap();
    assert_eq!(
        config::load_entries_budget(f.config.path(), &layers).unwrap(),
        None
    );
    for (table, said) in [
        ("[entries]\nmax_bytes = 0\n", "must be a positive integer"),
        (
            "[entries]\nmax_bytes = \"17MiB\"\n",
            "is outside 1..=16777216 bytes",
        ),
        ("[entries]\nmax_bytes = \"lots\"\n", "is not a size"),
        ("[entries]\nmax_size = 10\n", "unknown field `max_size`"),
    ] {
        f.config.write("layers.toml", table);
        let e = config::load_entries_budget(f.config.path(), &layers).unwrap_err();
        assert!(e.to_string().contains(said), "{table}: {e}");
    }
}

#[test]
fn a_budget_below_the_largest_entry_max_and_the_overhead_is_refused_at_load_naming_both() {
    let f = fixture();
    let layers = config::load_layers(f.config.path()).unwrap();
    let largest = layers.values().map(|d| d.entry_max).max().unwrap();
    let needed = largest + config::ENTRY_STORED_OVERHEAD;
    for below in [largest - 1, largest, needed - 1] {
        f.config
            .write("layers.toml", &format!("[entries]\nmax_bytes = {below}\n"));
        let e = config::load_entries_budget(f.config.path(), &layers)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(&format!("is {below} bytes"))
                && e.contains(&format!("{largest} bytes"))
                && e.contains(&format!("at least {needed}")),
            "{e}"
        );
    }
    f.config.write(
        "layers.toml",
        &format!("[entries]\nmax_bytes = {largest}\n"),
    );
    // The host does not open on it.
    let opened = ikigai_layers::Host::open(f.config.path(), f.state.path(), &key(f.config.path()));
    assert!(
        opened.is_err(),
        "the host opened with a budget below entry_max"
    );
    // Exactly entry_max and the overhead is allowed.
    f.config
        .write("layers.toml", &format!("[entries]\nmax_bytes = {needed}\n"));
    assert_eq!(
        config::load_entries_budget(f.config.path(), &layers).unwrap(),
        Some(needed)
    );
}

/// `entry_max` counts the bytes a writer sends; the budget counts the entry as stored, with the
/// host's prefix header, its IRI and its stamps. At the smallest budget a host takes, an entry
/// sent at exactly `entry_max` is still answered, whole.
#[test]
fn an_entry_sent_at_exactly_entry_max_is_answered_at_the_smallest_budget() {
    let mut f = fixture();
    let entry_max = 1024;
    lower_entry_max(&f, "1KiB");
    let budget = entry_max + config::ENTRY_STORED_OVERHEAD;
    f.config
        .write("layers.toml", &format!("[entries]\nmax_bytes = {budget}\n"));
    f.reopen();
    assert_eq!(f.host.entries_budget(), Some(budget));
    let pad = entry_max - message("").len();
    let content = message(&"x".repeat(pad));
    assert_eq!(content.len(), entry_max);
    let iri = say(&f.kernel, "talk", &author(), &content).unwrap();
    // One byte more is the layer's to refuse, as before.
    let over = message(&"x".repeat(pad + 1));
    let (name, _) = refused_argument(say(&f.kernel, "talk", &author(), &over));
    assert_eq!(name, "content");
    let stored = size_of(&f, &iri);
    assert!(
        stored > entry_max,
        "the stored form is the larger: {stored}"
    );
    assert!(stored <= budget, "{stored} > {budget}");
    for args in [vec![], vec![("last", "1")]] {
        let answer = read(&f, ENTRIES, &args).unwrap();
        assert_eq!(seqs(&answer), [1], "{args:?}");
        assert_eq!(continue_after(&answer), None, "{args:?}");
        assert_eq!(answer, read(&f, &iri, &[]).unwrap(), "{args:?}: whole");
    }
}

/// The host writes an entry with full IRIs and escapes its literals' tabs, newlines, quotes
/// and control characters, so what a writer sent within `entry_max` can be larger stored. With a budget set, `say` refuses one no answer could hold,
/// with both sizes, rather than accept an entry no entries read can answer.
#[test]
fn with_a_budget_say_refuses_an_entry_whose_stored_form_would_pass_it() {
    let mut f = fixture();
    let largest = 4096;
    lower_entry_max(&f, "4KiB");
    let budget = largest + config::ENTRY_STORED_OVERHEAD;
    f.config
        .write("layers.toml", &format!("[entries]\nmax_bytes = {budget}\n"));
    f.reopen();
    // Each tab is one byte sent and two (`\t`) stored.
    let body = "\t".repeat(3990);
    let content = format!(
        "@prefix ik: <{IK}> .\n<urn:layer:new> a ik:Message ; ik:body \"\"\"{body}\"\"\" .\n"
    );
    assert!(content.len() <= largest);
    let (name, detail) = refused_argument(say(&f.kernel, "talk", &author(), &content));
    assert_eq!(name, "content");
    assert!(
        detail.contains(&format!("budget of {budget} bytes")) && detail.contains("stored"),
        "{detail}"
    );
    // Newlines, quotes and control characters, under the host's own prefix only: escaping
    // grows each past the overhead, and the refusal names escaping as the cause. Each body is
    // under the shape's 4000 characters, in a `'''` literal, where quotes need no escaping as
    // sent.
    for (what, body) in [
        ("newlines", "\n".repeat(3988)),
        ("quotes", "\"".repeat(3988)),
        ("control characters", "\u{1}".repeat(3988)),
    ] {
        let content = format!(
            "@prefix ik: <{IK}> .\n<urn:layer:new> a ik:Message ; ik:body '''x{body}x''' .\n"
        );
        assert!(content.len() <= largest, "{what}: {}", content.len());
        let (name, detail) = refused_argument(say(&f.kernel, "talk", &author(), &content));
        assert_eq!(name, "content", "{what}");
        assert!(
            detail.contains(&format!("budget of {budget} bytes")),
            "{what}: {detail}"
        );
        assert!(
            detail.ends_with(
                "send a smaller entry (the host stores newlines, quotes and control characters \
                 in literals escaped, which can grow them several times, and writes full IRIs \
                 in place of your prefixes)"
            ),
            "{what}: {detail}"
        );
    }
    // Nothing was stored, and an ordinary entry is still taken.
    assert!(seqs(&read(&f, ENTRIES, &[]).unwrap()).is_empty());
    say(&f.kernel, "talk", &author(), &message("fits")).unwrap();
    // With no budget, the same entry is taken, as before.
    std::fs::remove_file(f.config.path().join("layers.toml")).unwrap();
    f.reopen();
    say(&f.kernel, "talk", &author(), &content).unwrap();
}

#[test]
fn without_a_budget_no_answer_is_cut_at_any_size() {
    let f = fixture();
    let n = 25;
    for i in 1..=n {
        say(
            &f.kernel,
            "talk",
            &author(),
            &message(&format!("{i} {}", "x".repeat(3000))),
        )
        .unwrap();
    }
    // More than the 64 KiB a default budget would have been.
    let all = read(&f, ENTRIES, &[]).unwrap();
    assert!(all.len() > 64 * 1024, "{}", all.len());
    assert_eq!(seqs(&all), (1..=n as u64).collect::<Vec<_>>());
    assert_eq!(continue_after(&all), None);
    assert!(!all.contains("Truncated"));
    let newest = read(&f, ENTRIES, &[("last", "25")]).unwrap();
    assert_eq!(newest, all);
    let meta = read(&f, METADATA, &[]).unwrap();
    assert_eq!(continue_after(&meta), None);
}

#[test]
fn an_answer_within_the_budget_is_exactly_as_before() {
    let mut f = fixture();
    say_many(&f, 3);
    let before = read(&f, ENTRIES, &[]).unwrap();
    // Exactly the three entries' size: they fit, whole, and nothing is added.
    let total: usize = (1..=3)
        .map(|seq| size_of(&f, &format!("urn:layer:talk:entry:{}", id_of(&f, seq))))
        .sum();
    with_budget(&mut f, total);
    let at_budget = read(&f, ENTRIES, &[]).unwrap();
    assert_eq!(at_budget, before);
    assert_eq!(at_budget.len(), total);
    assert!(!at_budget.contains("Truncated"));
}

/// The id of the entry at `seq`, read from the metadata.
fn id_of(f: &Fixture, seq: u64) -> String {
    let meta = read(
        f,
        METADATA,
        &[("after", &(seq - 1).to_string()), ("limit", "1")],
    )
    .unwrap();
    let t = triples(&meta);
    let subject = t[0].subject.to_string();
    subject
        .trim_start_matches("<urn:layer:talk:entry:")
        .trim_end_matches('>')
        .to_string()
}

#[test]
fn the_budget_ends_an_answer_on_an_entry_boundary_and_says_where_to_continue() {
    let mut f = fixture();
    let said = say_many(&f, 5);
    let sizes: Vec<usize> = said.iter().map(|iri| size_of(&f, iri)).collect();
    // Room for two whole entries and most of a third: the third is left out, never cut.
    let budget = sizes[0] + sizes[1] + sizes[2] - 1;
    with_budget(&mut f, budget);

    let first = read(&f, ENTRIES, &[]).unwrap();
    assert_eq!(seqs(&first), [1, 2], "{first}");
    assert!(
        first.starts_with(&format!(
            "# Truncated: the next entry would pass this host's entries budget of {budget} \
             bytes. Continue with after=2.\n"
        )),
        "{first}"
    );
    assert_eq!(continue_after(&first), Some((format!("<{ENTRIES}>"), 2)));
    // Every entry it holds is whole: each one's own answer is in it, byte for byte.
    for iri in &said[..2] {
        assert!(first.contains(&read(&f, iri, &[]).unwrap()), "{iri}");
    }
    assert!(!first.contains(said[2].as_str()), "{first}");

    // Continuing where it said reads the rest, cut again where the budget says.
    let next = read(&f, ENTRIES, &[("after", "2")]).unwrap();
    assert_eq!(seqs(&next), [3, 4], "{next}");
    assert_eq!(continue_after(&next).map(|c| c.1), Some(4));
    let rest = read(&f, ENTRIES, &[("after", "4")]).unwrap();
    assert_eq!(seqs(&rest), [5]);
    assert_eq!(continue_after(&rest), None, "the last page is whole");

    // last= keeps feed order: of the newest four, the oldest that fit, then the cursor.
    let newest = read(&f, ENTRIES, &[("last", "4")]).unwrap();
    assert_eq!(seqs(&newest), [2, 3], "{newest}");
    assert_eq!(continue_after(&newest).map(|c| c.1), Some(3));

    // The JSON-LD face carries the same cursor, as a term of its own.
    let ld = read(&f, ENTRIES, &[("as", "application/ld+json")]).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&ld).unwrap();
    let graph = doc["@graph"].as_array().expect("a graph");
    let cursor = graph
        .iter()
        .find(|n| n["@id"] == ENTRIES)
        .unwrap_or_else(|| panic!("no cursor node: {ld}"));
    assert_eq!(cursor["continueAfter"], "2", "{ld}");
    assert_eq!(graph.len(), 3, "two entries and the cursor: {ld}");
}

#[test]
fn an_entry_larger_than_the_budget_is_refused_with_its_size() {
    let mut f = fixture();
    let small = say(&f.kernel, "talk", &author(), &message(&"s".repeat(1200))).unwrap();
    // Said while the layer's entry_max allowed it; `with_budget` then lowers entry_max below it,
    // as a host whose entry_max was lowered since.
    let large = say(&f.kernel, "talk", &author(), &message(&"x".repeat(3900))).unwrap();
    let after = say(&f.kernel, "talk", &author(), &message(&"a".repeat(1200))).unwrap();
    let large_size = size_of(&f, &large);
    let budget = size_of(&f, &small) + size_of(&f, &after) + 100;
    assert!(large_size > budget);
    with_budget(&mut f, budget);

    // Before it, the answer ends at the entry before it.
    let first = read(&f, ENTRIES, &[]).unwrap();
    assert_eq!(seqs(&first), [1]);
    assert_eq!(continue_after(&first).map(|c| c.1), Some(1));
    // At it, it is refused with its size, never cut, and says how to get past it.
    for args in [vec![("after", "1")], vec![("last", "2")]] {
        match read(&f, ENTRIES, &args) {
            Err(Error::OverBudget { detail }) => {
                assert_eq!(
                    detail,
                    format!(
                        "entry <{large}> (ik:seq 2) of layer `talk` is {large_size} bytes, more \
                         than this host's entries budget of {budget} bytes, so no entries \
                         answer can hold it whole: read it alone at <{large}>, then continue \
                         with after=2"
                    )
                );
            }
            other => panic!("{args:?}: expected OverBudget, got {other:?}"),
        }
    }
    // Read alone, it is whole; and after it, the read goes on.
    assert!(read(&f, &large, &[]).unwrap().contains(&"x".repeat(3900)));
    let rest = read(&f, ENTRIES, &[("after", "2")]).unwrap();
    assert_eq!(seqs(&rest), [3]);
    assert_eq!(
        read(&f, ENTRIES, &[("last", "1")])
            .map(|t| seqs(&t))
            .unwrap(),
        [3]
    );
}

#[test]
fn the_metadata_is_bounded_the_same_way() {
    let mut f = fixture();
    say_many(&f, 20);
    let budget = config::ENTRY_STORED_OVERHEAD + 1;
    with_budget(&mut f, budget);
    let meta = read(&f, METADATA, &[]).unwrap();
    let held = seqs(&meta);
    assert!(!held.is_empty() && held.len() < 20, "{meta}");
    let last_held = *held.last().unwrap();
    assert_eq!(
        continue_after(&meta),
        Some((format!("<{METADATA}>"), last_held))
    );
    assert!(meta.starts_with("# Truncated: "), "{meta}");
    // Every entry it holds is whole: its seq, author and creation time.
    assert_eq!(triples(&meta).len(), held.len() * 3 + 1, "{meta}");
    let ld = read(&f, METADATA, &[("as", "application/ld+json")]).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&ld).unwrap();
    let cursor = doc["@graph"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["@id"] == METADATA)
        .unwrap_or_else(|| panic!("{ld}"));
    assert_eq!(cursor[CONTINUE_AFTER][0]["@value"], last_held.to_string());
}
