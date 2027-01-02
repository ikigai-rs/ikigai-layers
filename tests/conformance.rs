//! The module recipe as one test: `ikigai-conformance` walks every resource this crate
//! binds and reports every violation at once.
//!
//! # What the suite cannot say, and this file says instead
//!
//! - **`say`, `out` and `urn:layers:me` are about their CALLER**: an entry and a tuple are
//!   attributed to the principal the door minted, and `me` answers who that is. Root holds
//!   every principal and names none, so under root each refuses every probe. Each is
//!   probed instead AS a participant, through the grant the generator writes for it
//!   (`Fixture::capability`, conformance 0.6.2, ledger #1321), and every check judges what
//!   it served: nothing about them is waived any more.
//! - **The definition, shapes and context are `pure`** for the life of the host: they are
//!   read once, when the host opens, and a host that changes them opens again.
//! - **An entry is `pure`**: it is named by an id minted once and never rewritten.
//! - **The entries, author-graph and latest reads are cacheable on the `say` thread**: the
//!   kernel cuts `urn:layer:{layer}:say` after every Sink through it, which is the only way
//!   an entry is written. `tests/channel.rs` pins the cut.
//! - **Feeds, the participants graphs, `urn:layers:me`, manifests and the configuration
//!   resources are live**: a feed waits on the next
//!   event, and the config reads are re-read per request because enrollment is live.
//! - **The manifest and mount writes are fired with `check=true`** (ledger #4309): against the
//!   revision now, with a body the host accepts, so every check runs and nothing is written.
//!   `tests/admin_write.rs` pins what they write, who may, and every refusal.
//! - **`take` is not fired at all** (opted out): it is destructive, removing a tuple and
//!   writing a receipt. `tests/tuplespace.rs` pins `take`'s `text/turtle` tuple under a principal, and both
//!   verbs' exact capabilities.
//! - **A receipt is `pure`** (minted once, never rewritten) and **`rd` is cacheable on the
//!   `tuples` thread**, which the kernel cuts after every out and take through it.
//! - **`space(&host)` is HOST-named** (`SPACE-NAME`, ledger #987): its doors are the layers
//!   the configuration defines.
//! - **BODIES is handed the kernel's own root** (`Suite::body_space`, conformance 0.12.0):
//!   core keeps a kernel's root private, so the kernel here is built from `root_over`'s
//!   `Arc` and the suite gets the same one. It leaves only the live reads unprobed, and
//!   `conforms` pins that list. BODY-INPUTS has nothing to probe: no argument here is
//!   declared `reads_body` (every `content` is read inline), so no content store is wired.
//! - **No `Suite::own` scope**: the kernel binds the layer space alone, as a door does, so
//!   every endpoint walked is this crate's and nothing would be inherited. The second test
//!   pins the walked list exactly, which is what an `own` scope plus an `inherited` pin
//!   would buy.

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;

use std::sync::Arc;

use common::*;
use ikigai_conformance::{Check, Fixture as Probe, Suite};
use ikigai_core::{Capability, Fallback, Verb};
use ikigai_layers::grants::{generate, load_fingerprints};
use ikigai_layers::Config;

const SPACE_LABEL: &str = "ikigai_layers::space(&host)";
const LAYERS: [&str; 3] = ["notes", "talk", "talk-bobby"];

/// The configuration resources' endpoints (ledger #4307), every one live.
const ADMIN: [&str; 18] = [
    "layers-participant-name",
    "layers-admin-layers",
    "layers-admin-layer",
    "layers-admin-shapes",
    "layers-admin-shape",
    "layers-admin-contexts",
    "layers-admin-context",
    "layers-admin-schemes",
    "layers-admin-scheme",
    "layers-admin-collabs",
    "layers-admin-mount",
    "layers-admin-collab",
    "layers-admin-participants",
    "layers-admin-enrollments",
    "layers-admin-enrollment",
    "layers-admin-grants",
    "layers-admin-clients",
    "layers-admin-revision",
];

/// Who `say`s into each channel layer when the suite probes it: a participant whose
/// generated grant holds `say` there (brian only reads `notes`).
fn sayer(layer: &str) -> String {
    participant(if layer == "notes" { "chris" } else { "brian" })
}

/// The capability a door mints for `principal`: its principal plus the grant the generator
/// wrote for it over the fixture's own configuration, exactly what `tests/me.rs` and
/// `tests/door.rs` resolve as. The suite probes an action about its caller AS this
/// (`Fixture::capability`, conformance 0.6.2, ledger #1321) instead of under root.
fn minted(f: &common::Fixture, principal: &str) -> Capability {
    let loaded = Config::load(f.config.path()).expect("the fixture configuration");
    let fingerprints = load_fingerprints(f.config.path(), &loaded).expect("enrollment.toml");
    let e = generate(&loaded, &fingerprints).expect("an enrollment");
    let client = e
        .clients
        .values()
        .find(|c| c.principal == principal)
        .unwrap_or_else(|| panic!("{principal} is enrolled"));
    cap(
        principal,
        &e.grants[&client.grant]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )
}

fn suite(
    f: &common::Fixture,
    root: Arc<Fallback>,
    entry_ids: &[(String, String)],
    receipt: &str,
) -> Suite {
    let revision = ikigai_layers::config::revision(f.config.path()).expect("the revision");
    let mut suite = Suite::new()
        .vocabulary(ikigai_layers::rdf::VOCABULARY)
        .host_named_space(SPACE_LABEL, Arc::new(ikigai_layers::space(&f.host)))
        // BODIES (conformance 0.12.0) compares each endpoint's `invoke` with its
        // `invoke_body` in the space the kernel resolves in, so it is handed the kernel's own
        // root: without it every Source is reported unprobed.
        .body_space(root)
        // The kernel is a scratch fixture, so the write doors are held to REQUIRED too
        // (conformance 0.8.0, ledger #329): `say` and `out` without their required
        // `content` must be refused, typed. A drop wrongly accepted would write into the
        // fixture's own layers, nothing else.
        .required_on_mutating()
        .fixture(Probe::new("collab", Verb::Source).binding("name", "bobby"))
        .fixture(Probe::new("collab-participants", Verb::Source).binding("name", "bobby"))
        // A probe fills an argument it is not given with a sample, and a sample epoch is
        // another feed's (ledger #4114), refused as Conflict: so the host's own is given.
        .fixture(
            Probe::new("layers-feed", Verb::Source)
                .arg("after", "talk:0")
                .arg("epoch", f.host.epoch()),
        )
        // Answered about its caller, so probed AS one: brian, through the grant his door
        // mints (two collaborations), and every check judges what it served.
        .fixture(Probe::new("layers-me", Verb::Source).capability(minted(f, &participant("brian"))))
        // The configuration resources (ledger #4307) are keyed by what the fixture holds.
        .fixture(Probe::new("layers-participant-name", Verb::Source).binding("name", "bobby"))
        .fixture(Probe::new("layers-admin-layer", Verb::Source).binding("layer", "talk"))
        .fixture(Probe::new("layers-admin-shape", Verb::Source).binding("name", "msg"))
        .fixture(Probe::new("layers-admin-context", Verb::Source).binding("name", "msg"))
        .fixture(Probe::new("layers-admin-collab", Verb::Source).binding("collab", "bobby"))
        .fixture(
            Probe::new("layers-admin-mount", Verb::Source)
                .binding("collab", "bobby")
                .binding("layer", "talk"),
        )
        // The writes (ledger #4309) are probed with a body the host accepts, against the
        // revision now, and check=true: everything but the writing runs, and nothing is
        // written. tests/admin_write.rs pins what they write.
        .fixture(
            Probe::new("layers-admin-collab", Verb::Sink)
                .binding("collab", "bobby")
                .arg("content", BOBBY_TOML)
                .arg("if", revision.clone())
                .arg("check", "true"),
        )
        .fixture(
            Probe::new("layers-admin-mount", Verb::Sink)
                .binding("collab", "chris")
                .binding("layer", "notes")
                .arg(
                    "content",
                    "chris = [\"read\", \"feed\", \"say\"]\nbrian = [\"read\"]\n",
                )
                .arg("if", revision.clone())
                .arg("check", "true"),
        )
        .fixture(
            Probe::new("layers-admin-mount", Verb::Delete)
                .binding("collab", "chris")
                .binding("layer", "notes")
                .arg("content", format!("revision {revision}"))
                .arg("check", "true"),
        )
        .fixture(Probe::new("layers-admin-enrollment", Verb::Source).binding(
            "fingerprint",
            "aa00000000000000000000000000000000000000000000000000000000000003",
        ))
        .live("layers-feed")
        .live("layers-participants")
        .live("collab")
        .live("collab-participants")
        .live("layers-me");
    // The configuration resources read the files on every request, as the participants graph
    // does: what they answer is what is on disk now (ledger #4307).
    // The scheme atom is opted out below, so it is not declared live.
    for id in ADMIN.into_iter().filter(|id| *id != "layers-admin-scheme") {
        suite = suite.live(id);
    }
    // A shapes or scheme atom is the file AS WRITTEN, byte for byte, the storage form a later
    // write takes back (docs/design/runtime-layers.md section 2), and a file written the usual
    // way has blank property shapes. The skolemized graph a participant reads is
    // urn:layer:{layer}:shapes (and :scheme), held to SKOLEM-RDF above.
    suite = suite.opt_out_check(
        "layers-admin-shape",
        Check::SkolemRdf,
        "the atom answers the file as written, byte for byte; urn:layer:{layer}:shapes serves \
         the skolemized graph",
    );
    // The fixture defines no feed, so no definition names a scheme, and the atom has nothing
    // to answer; tests/admin.rs reads one byte for byte over a feed's configuration.
    suite = suite.opt_out(
        "layers-admin-scheme",
        Some(Verb::Source),
        "the fixture names no scheme document; tests/admin.rs \
         a_feed_scheme_is_served_byte_for_byte reads one",
    );
    // ⚠ A BRIDGE, to remove at the next ikigai-vocab release. The two fixture layers that
    // declare a kind publish `ik:layerKind` (ledger #3882), merged in ikigai-core
    // (ikigai-rs/ikigai-core#328, ledger #3881) but defined by no released ikigai-vocab yet
    // (0.3.5 does not), and VOCABULARY reads ikigai-vocab as the only oracle for `ik:`. So
    // VOCABULARY is waived on those two definitions alone; every other face, `notes`' and
    // `talk-bobby`'s definitions included, is still held to it. Delete these waivers when the
    // `ikigai-vocab` dev-dependency moves to the release that defines the kinds.
    for id in ["layer-talk-definition", "layer-tasks-bobby-definition"] {
        suite = suite.opt_out_check(
            id,
            Check::Vocabulary,
            "ik:layerKind is merged in ikigai-core#328 and not yet in a released ikigai-vocab",
        );
    }
    // `changed` answers nothing: its effect is the kernel's cut after it, which
    // tests/announced.rs pins (ledger #5495).
    for layer in LAYERS.iter().copied().chain([TASKS]) {
        let verbs: &[Verb] = if layer == TASKS {
            &[Verb::Sink, Verb::Delete]
        } else {
            &[Verb::Sink]
        };
        for verb in verbs {
            suite = suite.opt_out(
                format!("layer-{layer}-changed"),
                Some(*verb),
                "it answers an empty body and changes no state; its effect is the cut the kernel \
                 makes after it, which tests/announced.rs pins",
            );
        }
    }
    for layer in LAYERS {
        let id = |action: &str| format!("layer-{layer}-{action}");
        let entry = &entry_ids
            .iter()
            .find(|(l, _)| l == layer)
            .expect("an entry per layer")
            .1;
        suite = suite
            .fixture(
                Probe::new(id("say"), Verb::Sink)
                    .arg("content", message("probe"))
                    .capability(minted(f, &sayer(layer))),
            )
            .fixture(
                Probe::new(id("feed"), Verb::Source)
                    .arg("after", "0")
                    .arg("epoch", f.host.epoch()),
            )
            .fixture(Probe::new(id("entry"), Verb::Source).binding("id", entry))
            .fixture(Probe::new(id("graph"), Verb::Source).binding("slug", "bobby"))
            .fixture(Probe::new(id("latest"), Verb::Source).arg("about", "urn:example:topic"))
            .pure(id("definition"))
            .pure(id("shapes"))
            .pure(id("context"))
            .pure(id("entry"))
            .cacheable(id("entries"))
            .cacheable(id("entry-metadata"))
            .cacheable(id("graph"))
            .cacheable(id("latest"))
            .live(id("feed"));
    }
    let id = |action: &str| format!("layer-{TASKS}-{action}");
    suite
        .fixture(
            Probe::new(id("tuples"), Verb::Sink)
                .arg("content", offer("probe"))
                .capability(minted(f, &gonk())),
        )
        .fixture(
            Probe::new(id("feed"), Verb::Source)
                .arg("after", "0")
                .arg("epoch", f.host.epoch()),
        )
        .fixture(Probe::new(id("receipt"), Verb::Source).binding("id", receipt))
        .opt_out(
            id("tuples"),
            Some(Verb::Delete),
            "take is destructive (it removes a tuple and writes a receipt), and under root, \
             which names no principal, it refuses every probe anyway (a take is attributed); \
             tests/tuplespace.rs pins its text/turtle answer, its capability and its races",
        )
        .pure(id("definition"))
        .pure(id("shapes"))
        .pure(id("context"))
        .pure(id("receipt"))
        .cacheable(id("tuples"))
        .live(id("feed"))
}

fn seeded() -> (common::Fixture, Vec<(String, String)>, String) {
    let f = fixture();
    let mut ids = Vec::new();
    for layer in LAYERS {
        let about = format!(
            "@prefix ik: <{IK}> .\n@prefix dcterms: <http://purl.org/dc/terms/> .\n<urn:layer:new> a ik:Message ; ik:body \"seed\" ; dcterms:subject <urn:example:topic> .\n"
        );
        let iri = say(&f.kernel, layer, &participant("bobby"), &about).unwrap();
        ids.push((
            layer.to_string(),
            iri.rsplit(':').next().unwrap().to_string(),
        ));
    }
    out(&f.kernel, &gonk(), &offer("seed")).unwrap();
    out(&f.kernel, &gonk(), &offer("taken")).unwrap();
    take(&f.kernel, &bobby_gonk(), &offer_iri("taken")).unwrap();
    let receipts = source(
        &f.kernel,
        TUPLES,
        &[("state", "taken"), ("tuple", &offer_iri("taken"))],
        &tasker(&bobby_gonk()),
    );
    let receipt = receipts
        .split(|c: char| c == '<' || c == '>' || c.is_whitespace())
        .find_map(|w| w.strip_prefix("urn:layer:tasks-bobby:receipt:"))
        .expect("a receipt IRI")
        .to_string();
    (f, ids, receipt)
}

#[test]
fn conforms() {
    let (f, ids, receipt) = seeded();
    let root = root_over(&f.host);
    let kernel = kernel_from(root.clone());
    let report = suite(&f, root, &ids, &receipt).run_blocking(&kernel);
    println!("{report}");
    assert!(report.is_clean(), "{report}");
    // ★ BODIES probes every deterministic Source (the kernel's root reached the suite), so
    // what it leaves unprobed is exactly the live reads, by the suite's own reason. A
    // `body_space` that fell off would show every Source here again.
    let mut unprobed: Vec<String> = report
        .unprobed
        .iter()
        .map(|u| {
            assert_eq!(u.check, Check::Bodies, "{report}");
            u.endpoint.clone()
        })
        .collect();
    unprobed.sort_unstable();
    let mut live: Vec<String> = [
        "collab",
        "collab-participants",
        "layers-feed",
        "layers-me",
        "layers-participants",
    ]
    .map(String::from)
    .into_iter()
    .chain(
        ADMIN
            .into_iter()
            .filter(|id| *id != "layers-admin-scheme")
            .map(String::from),
    )
    .chain(
        LAYERS
            .into_iter()
            .chain([TASKS])
            .map(|layer| format!("layer-{layer}-feed")),
    )
    .collect();
    live.sort_unstable();
    assert_eq!(unprobed, live, "{report}");
    assert!(
        report
            .to_string()
            .contains(&format!("space: {SPACE_LABEL} host-named\n")),
        "{report}"
    );
}

/// ★ A clean report over a walk that reached nothing would look exactly like a clean
/// report over a walk that reached everything. This pins the list.
#[test]
fn the_walk_reaches_every_resource_this_crate_binds() {
    let (f, ids, receipt) = seeded();
    let root = root_over(&f.host);
    let kernel = kernel_from(root.clone());
    let report = suite(&f, root, &ids, &receipt).run_blocking(&kernel);
    let mut walked: Vec<&str> = report.walked.iter().map(String::as_str).collect();
    walked.sort_unstable();
    walked.dedup();
    let mut expected = vec![
        "collab".to_string(),
        "collab-participants".to_string(),
        "layers-feed".to_string(),
        "layers-me".to_string(),
        "layers-participants".to_string(),
    ];
    expected.extend(ADMIN.map(String::from));
    for layer in LAYERS {
        for action in [
            "context",
            "definition",
            "entries",
            "entry-metadata",
            "entry",
            "feed",
            "graph",
            "latest",
            "say",
            "shapes",
            "changed",
        ] {
            expected.push(format!("layer-{layer}-{action}"));
        }
    }
    for action in [
        "context",
        "definition",
        "feed",
        "receipt",
        "shapes",
        "tuples",
        "changed",
    ] {
        expected.push(format!("layer-{TASKS}-{action}"));
    }
    expected.sort_unstable();
    assert_eq!(walked, expected);
}
