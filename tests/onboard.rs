//! Onboarding a node by itself (ledger #2009): the lobby, the enrollment request's checks,
//! and applying signed entitlements to the door's enrollment.
//!
//! The layer pair is the repository's own example (`onboard/`), read here as it ships, so the
//! example cannot drift from what the tests hold. Every key is generated in the test from a
//! seed the test picks, and every certificate is a well-formed DER document built here.

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use common::*;
use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
use ed25519_dalek::pkcs8::spki::EncodePublicKey;
use ed25519_dalek::pkcs8::EncodePrivateKey;
use ed25519_dalek::SigningKey;
use futures::executor::block_on;
use ikigai_core::{
    ArgRef, Capability, Description, Endpoint, EndpointSpace, Error, Exact, Fallback, Invocation,
    Iri, Kernel, ReprType, Representation, Request, Space, Verb,
};
use ikigai_layers::onboard::{
    fingerprint_of_pem, lobby_capability, signing_bytes_of, Verdict, LOBBY_SAYS_PER_FINGERPRINT,
    LOBBY_SAYS_TOTAL, STATUS,
};
use ikigai_layers::{Config, Host};

const EXAMPLE: &[(&str, &str)] = &[
    (
        "layers/enroll.toml",
        include_str!("../onboard/layers/enroll.toml"),
    ),
    (
        "layers/enroll.shapes.ttl",
        include_str!("../onboard/layers/enroll.shapes.ttl"),
    ),
    (
        "layers/enroll.context.jsonld",
        include_str!("../onboard/layers/enroll.context.jsonld"),
    ),
    (
        "layers/grants.toml",
        include_str!("../onboard/layers/grants.toml"),
    ),
    (
        "layers/grants.shapes.ttl",
        include_str!("../onboard/layers/grants.shapes.ttl"),
    ),
    (
        "layers/grants.context.jsonld",
        include_str!("../onboard/layers/grants.context.jsonld"),
    ),
    (
        "collabs/onboard.toml",
        include_str!("../onboard/collabs/onboard.toml"),
    ),
];

/// The edge collaboration: a `tasks` tuplespace an entitlement can grant, mounted by Brian.
const EDGE_TOML: &str = r#"[[mount]]
layer = "tasks"
brian = ["read", "feed", "out", "take"]
"#;

const CONTROLLER_SEED: [u8; 32] = [0x11; 32];
const STRANGER_SEED: [u8; 32] = [0x22; 32];

fn public_pem(seed: [u8; 32]) -> String {
    SigningKey::from_bytes(&seed)
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .expect("an SPKI PEM")
}

fn private_pem(seed: [u8; 32]) -> String {
    SigningKey::from_bytes(&seed)
        .to_pkcs8_pem(LineEnding::LF)
        .expect("a PKCS8 PEM")
        .to_string()
}

/// A config directory: the common fixture, the example onboarding pair, a `tasks` layer, and
/// an `[onboard]` table trusting the controller's key.
fn onboard_config(trust_reload: &str) -> Scratch {
    let config = Scratch::new("onboard");
    write_config(&config);
    for (path, text) in EXAMPLE {
        config.write(path, text);
    }
    config.write(
        "layers/tasks.toml",
        "model = \"tuplespace\"\nshapes = \"tasks.shapes.ttl\"\ncontext = \"tasks.context.jsonld\"\n",
    );
    config.write("collabs/edge.toml", EDGE_TOML);
    config.write("controller.pub.pem", &public_pem(CONTROLLER_SEED));
    config.write(
        "layers.toml",
        &format!(
            "[onboard]\ngrants = \"grants\"\ncontroller = \"brian\"\ncontroller_key = \"controller.pub.pem\"\n\
             trust_dir = \"trust\"\ntrust_reload = \"{trust_reload}\"\n"
        ),
    );
    config
}

struct Edge {
    config: Scratch,
    state: Scratch,
    host: Arc<Host>,
    kernel: Kernel,
}

fn edge(trust_reload: &str) -> Edge {
    edge_over(onboard_config(trust_reload))
}

fn edge_over(config: Scratch) -> Edge {
    let state = Scratch::new("onboard-state");
    let host = Host::open(config.path(), state.path(), &key(config.path())).expect("the host");
    let kernel = kernel_over(&host);
    Edge {
        config,
        state,
        host,
        kernel,
    }
}

impl Edge {
    /// Open the host again over the same directories, the old one dropped first (it holds the
    /// state directory's lock).
    fn reopen(&mut self) {
        let between = Scratch::new("between");
        let empty = Host::open(
            between.path(),
            between.path().join("state"),
            &key(between.path()),
        )
        .expect("empty");
        self.kernel = kernel_over(&empty);
        self.host = empty;
        self.host = Host::open(
            self.config.path(),
            self.state.path(),
            &key(self.config.path()),
        )
        .expect("reopen");
        self.kernel = kernel_over(&self.host);
    }

    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.config.path().join(rel)).ok()
    }
}

/// A certificate PEM: one well-formed DER document (a SEQUENCE holding an OCTET STRING), so
/// the host's PEM and DER checks pass and its fingerprint is the SHA-256 of these bytes.
fn certificate(name: &str) -> String {
    let body = format!("a test certificate for {name}").into_bytes();
    let mut der = vec![0x30, (body.len() + 2) as u8, 0x04, body.len() as u8];
    der.extend(body);
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN CERTIFICATE-----\n{b64}\n-----END CERTIFICATE-----\n")
}

fn literal(value: &str) -> String {
    oxrdf::Literal::new_simple_literal(value).to_string()
}

const ONB: &str = "@prefix onb: <https://ikigai-rs.dev/ns/onboard#> .\n@prefix ik: <https://ikigai-rs.dev/ns#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

/// A request as the node writes it: the contract's subject, `<urn:iki:onboard:request:{fp}>`.
fn request_turtle(pem: &str, fingerprint: &str) -> String {
    request_about(
        &format!("urn:iki:onboard:request:{fingerprint}"),
        pem,
        fingerprint,
    )
}

fn request_about(subject: &str, pem: &str, fingerprint: &str) -> String {
    format!(
        "{ONB}<{subject}> a onb:EnrollmentRequest ;\n  onb:invite <urn:iki:onboard:invite:mini-1> ;\n  \
         onb:certificate {} ;\n  onb:fingerprint {} ;\n  onb:proof {} .\n",
        literal(pem),
        literal(fingerprint),
        literal(&"0".repeat(64)),
    )
}

/// Say a request on the lobby as the certificate `pem`, through the capability a door mints
/// for a certificate it did not enroll.
fn request(edge: &Edge, pem: &str) -> Result<String, Error> {
    let fp = fingerprint_of_pem(pem).unwrap();
    let cap = lobby_capability("enroll", "edge", &fp).unwrap();
    issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:enroll:say",
        &[("content", &request_turtle(pem, &fp))],
        &cap,
    )
    .map(|r| text(&r))
}

/// The controller's key, served to ikigai-sign's `urn:sign:sign` in a kernel of the test's own.
struct PrivateKey(Vec<u8>);

#[async_trait]
impl Endpoint for PrivateKey {
    async fn invoke(&self, _inv: &Invocation<'_>) -> ikigai_core::Result<Representation> {
        Ok(Representation::new(
            ReprType::new("application/x-pem-file"),
            self.0.clone(),
        ))
    }

    fn describe(&self) -> Description {
        Description::new("test-key").verb(Verb::Source)
    }
}

/// `body` (an entitlement about `<urn:layer:new>`) signed with the key of `seed`, as the
/// controller's tools would: ikigai-sign over the host's signing bytes.
fn signed(body: &str, seed: [u8; 32]) -> String {
    let bytes = signing_bytes_of(body, "urn:layer:new").unwrap();
    let keys = EndpointSpace::new().bind(
        Exact::new("urn:test:key"),
        PrivateKey(private_pem(seed).into_bytes()),
    );
    let spaces: Vec<Arc<dyn Space>> = vec![Arc::new(ikigai_sign::space()), Arc::new(keys)];
    let signer = Kernel::new(Arc::new(Fallback::new(spaces)));
    let request = Request::new(Verb::Source, Iri::parse("urn:sign:sign").unwrap())
        .with_arg("in", ArgRef::Inline(bytes))
        .with_arg("key", ArgRef::Inline(b"urn:test:key".to_vec()));
    let graph =
        block_on(signer.issue(request, &Capability::scoped(["urn:cap:sign"]))).expect("signed");
    let sig = String::from_utf8(graph.bytes).unwrap();
    let body = body.trim_end().trim_end_matches('.').trim_end();
    format!("{body} ;\n  onb:signature {} .\n", literal(&sig))
}

struct Grant<'a> {
    fingerprint: &'a str,
    name: &'a str,
    request: Option<&'a str>,
    grants: &'a [&'a str],
    supersedes: Option<&'a str>,
    expires: Option<&'a str>,
}

fn entitlement_body(g: &Grant<'_>) -> String {
    let mut lines = vec![
        format!("onb:fingerprint {}", literal(g.fingerprint)),
        format!("onb:principal <urn:collab:participant:{}>", g.name),
        "onb:kind <urn:iki:onboard:kind:task-member>".to_string(),
        "onb:gonkGrant \"default=worker\"".to_string(),
    ];
    if let Some(r) = g.request {
        lines.push(format!("onb:request <{r}>"));
    }
    for cap in g.grants {
        lines.push(format!("onb:layerGrant <{cap}>"));
    }
    if let Some(s) = g.supersedes {
        lines.push(format!("ik:supersedes <{s}>"));
    }
    if let Some(e) = g.expires {
        lines.push(format!("onb:expires \"{e}\"^^xsd:dateTime"));
    }
    format!(
        "{ONB}<urn:layer:new> a onb:Entitlement ;\n  {} .\n",
        lines.join(" ;\n  ")
    )
}

fn controller() -> Capability {
    cap(
        &participant("brian"),
        &[
            "urn:cap:layer:say:grants",
            "urn:cap:layer:read:grants",
            "urn:cap:layer:read:enroll",
        ],
    )
}

/// Say an entitlement on the grants layer as the controller.
fn entitle(edge: &Edge, content: &str) -> String {
    text(
        &issue(
            &edge.kernel,
            Verb::Sink,
            "urn:layer:grants:say",
            &[("content", content)],
            &controller(),
        )
        .expect("the grants layer admits the entitlement"),
    )
    .trim()
    .to_string()
}

fn status(edge: &Edge) -> serde_json::Value {
    serde_json::from_str(&source(
        &edge.kernel,
        STATUS,
        &[("as", "application/json")],
        &controller(),
    ))
    .unwrap()
}

/// The capability the door would mint for `fingerprint` from the files the host wrote: its
/// `clients.json` entry's grant and principal, and that grant's scopes in `grants.json`.
fn door_mint(edge: &Edge, fingerprint: &str) -> Option<Capability> {
    let clients: serde_json::Value = serde_json::from_str(&edge.read("clients.json")?).unwrap();
    let grants: BTreeMap<String, Vec<String>> =
        serde_json::from_str(&edge.read("grants.json")?).unwrap();
    let client = clients["clients"].get(fingerprint)?;
    let scopes = &grants[client["grant"].as_str().unwrap()];
    Some(cap(
        client["principal"].as_str().unwrap(),
        &scopes.iter().map(String::as_str).collect::<Vec<_>>(),
    ))
}

const TASKS: &[&str] = &[
    "urn:cap:layer:read:tasks",
    "urn:cap:layer:out:tasks",
    "urn:cap:layer:take:tasks",
];

/// The actions a capability may invoke, by the predicate `urn:kernel:actions` uses.
fn manifold(kernel: &Kernel, capability: &Capability) -> BTreeSet<String> {
    let mut offered = BTreeSet::new();
    for entry in kernel.entries().expect("an enumerable kernel") {
        let Some(description) = kernel.describe_pattern(&entry.pattern) else {
            continue;
        };
        for action in description.action_specs() {
            if description
                .unsatisfied_scopes(action.verb, capability)
                .is_empty()
            {
                offered.insert(format!("{}__{:?}", description.id, action.verb).to_lowercase());
            }
        }
    }
    offered
}

// ---- the request ------------------------------------------------------------------------

#[test]
fn a_request_is_admitted_from_the_certificate_it_names() {
    let edge = edge("live");
    let pem = certificate("mini");
    let iri = request(&edge, &pem).expect("admitted");
    assert!(iri.starts_with("urn:layer:enroll:entry:"), "{iri}");
}

#[test]
fn a_request_for_another_certificate_is_refused() {
    let edge = edge("live");
    let mine = certificate("mini");
    let theirs = certificate("someone else");
    let fp_theirs = fingerprint_of_pem(&theirs).unwrap();
    // Posted by `mine`, stating (and carrying) someone else's certificate.
    let cap = lobby_capability("enroll", "edge", &fingerprint_of_pem(&mine).unwrap()).unwrap();
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:enroll:say",
        &[("content", &request_turtle(&theirs, &fp_theirs))],
        &cap,
    )
    .unwrap_err();
    assert!(
        matches!(&refused, Error::Denied(m) if m.contains("not the certificate that said it")),
        "{refused}"
    );
}

#[test]
fn a_certificate_that_does_not_hash_to_its_fingerprint_is_refused() {
    let edge = edge("live");
    let mine = certificate("mini");
    let fp = fingerprint_of_pem(&mine).unwrap();
    let other = certificate("another");
    let cap = lobby_capability("enroll", "edge", &fp).unwrap();
    // The fingerprint is the poster's, the certificate is not.
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:enroll:say",
        &[("content", &request_turtle(&other, &fp))],
        &cap,
    )
    .unwrap_err();
    assert!(
        matches!(&refused, Error::InvalidArgument { detail, .. }
            if detail.contains("hashes to") && detail.contains(&fp)),
        "{refused}"
    );
    // And a body that is no certificate at all.
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:enroll:say",
        &[(
            "content",
            &request_turtle(
                "-----BEGIN CERTIFICATE-----\nnot base64\n-----END CERTIFICATE-----\n",
                &fp,
            ),
        )],
        &cap,
    )
    .unwrap_err();
    assert!(
        matches!(refused, Error::InvalidArgument { .. }),
        "{refused}"
    );
}

#[test]
fn an_enrolled_participant_cannot_request_for_a_certificate() {
    // Its name carries no fingerprint, so the host cannot tie the certificate to it.
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:enroll:say",
        &[("content", &request_turtle(&pem, &fp))],
        &cap(&participant("brian"), &["urn:cap:layer:say:enroll"]),
    )
    .unwrap_err();
    assert!(
        matches!(&refused, Error::Denied(m) if m.contains("carries none")),
        "{refused}"
    );
}

/// A call: its verb, its IRI and its arguments.
type Call<'a> = (Verb, &'a str, &'a [(&'a str, &'a str)]);

#[test]
fn a_lobby_takes_the_placeholder_subject_too_but_not_another_fingerprints_name() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let lobby = lobby_capability("enroll", "edge", &fp).unwrap();
    let say = |content: &str| {
        issue(
            &edge.kernel,
            Verb::Sink,
            "urn:layer:enroll:say",
            &[("content", content)],
            &lobby,
        )
    };
    // The host names the entry whichever subject the node wrote.
    let iri = text(&say(&request_about("urn:layer:new", &pem, &fp)).unwrap());
    assert!(iri.starts_with("urn:layer:enroll:entry:"), "{iri}");
    let stored = source(
        &edge.kernel,
        iri.trim(),
        &[],
        &cap(&participant("brian"), &["urn:cap:layer:read:enroll"]),
    );
    assert!(!stored.contains("urn:iki:onboard:request:"), "{stored}");

    // A request named for another fingerprint than the one it states is refused.
    let other = "cd".repeat(32);
    let refused = say(&request_about(
        &format!("urn:iki:onboard:request:{other}"),
        &pem,
        &fp,
    ))
    .unwrap_err();
    assert!(
        matches!(&refused, Error::InvalidArgument { detail, .. } if detail.contains("is named for")),
        "{refused}"
    );
    // And the request name is a lobby's alone: no other layer takes it.
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:talk:say",
        &[("content", &request_turtle(&pem, &fp))],
        &member(&participant("brian")),
    )
    .unwrap_err();
    assert!(
        matches!(refused, Error::InvalidArgument { .. }),
        "{refused}"
    );
}

// ---- the lobby ----------------------------------------------------------------------------

#[test]
fn an_unenrolled_certificate_can_say_on_the_lobby_and_nothing_else() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let lobby = edge.host.lobby_capability("edge", &fp).unwrap().unwrap();
    assert_eq!(lobby, lobby_capability("enroll", "edge", &fp).unwrap());

    // Its whole manifold of this host's resources is the lobby's say, and the lobby's
    // `changed` that a say cuts first (ledger #5495; the kernel's own open
    // `urn:kernel:actions` and `urn:kernel:validate` are every caller's).
    assert_eq!(
        manifold(&edge.kernel, &lobby)
            .into_iter()
            .filter(|a| !a.starts_with("kernel-"))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "layer-enroll-changed__sink".to_string(),
            "layer-enroll-say__sink".to_string()
        ])
    );
    request(&edge, &pem).expect("the lobby's say");

    // Every other verb on the lobby, and every other layer and host-wide read, is Denied.
    let denied: &[Call] = &[
        (Verb::Source, "urn:layer:enroll", &[]),
        (Verb::Source, "urn:layer:enroll:entries", &[]),
        (Verb::Source, "urn:layer:enroll:feed", &[]),
        (Verb::Source, "urn:layer:enroll:latest", &[]),
        (Verb::Source, "urn:layer:grants:entries", &[]),
        (Verb::Sink, "urn:layer:grants:say", &[("content", "x")]),
        (Verb::Sink, "urn:layer:talk:say", &[("content", "x")]),
        (Verb::Source, "urn:layer:tasks:tuples", &[]),
        (Verb::Sink, "urn:layer:tasks:tuples", &[("content", "x")]),
        (
            Verb::Delete,
            "urn:layer:tasks:tuples",
            &[("subject", "urn:x")],
        ),
        (Verb::Source, "urn:layers:feed", &[]),
        (Verb::Source, "urn:layers:participants", &[]),
        (Verb::Source, "urn:layers:me", &[]),
        (Verb::Source, "urn:collab:onboard", &[]),
        (Verb::Source, STATUS, &[]),
    ];
    for (verb, iri, args) in denied {
        let refused = issue(&edge.kernel, *verb, iri, args, &lobby).unwrap_err();
        assert!(
            matches!(refused, Error::Denied(_)),
            "{verb:?} {iri}: {refused}"
        );
    }

    // A host with no lobby gives a door nothing to mint.
    let f = fixture();
    assert_eq!(f.host.lobby_capability("edge", &fp).unwrap(), None);
}

#[test]
fn a_lobby_takes_five_says_an_hour_from_one_certificate() {
    let edge = edge("live");
    let pem = certificate("mini");
    for _ in 0..LOBBY_SAYS_PER_FINGERPRINT {
        request(&edge, &pem).expect("within the bound");
    }
    let refused = request(&edge, &pem).unwrap_err();
    assert!(
        matches!(&refused, Error::RetryAfter { detail: m, delay: Some(delay) } if !delay.is_zero() && m.contains("at most 5 says an hour from one certificate")),
        "{refused}"
    );
    // Another certificate is not held to this one's count.
    request(&edge, &certificate("another")).expect("another certificate");
}

#[test]
fn a_lobby_takes_thirty_says_an_hour_from_everyone() {
    let edge = edge("live");
    let mut said = 0;
    'outer: for n in 0.. {
        let pem = certificate(&format!("node {n}"));
        for _ in 0..LOBBY_SAYS_PER_FINGERPRINT {
            if said == LOBBY_SAYS_TOTAL {
                break 'outer;
            }
            request(&edge, &pem).expect("within both bounds");
            said += 1;
        }
    }
    let refused = request(&edge, &certificate("one more")).unwrap_err();
    assert!(
        matches!(&refused, Error::RetryAfter { detail: m, delay: Some(delay) } if !delay.is_zero() && m.contains("30 says this hour from everyone")),
        "{refused}"
    );
}

#[test]
fn a_lobby_refuses_an_entry_over_sixteen_kib() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let cap = lobby_capability("enroll", "edge", &fp).unwrap();
    let big = format!("{}# {}\n", request_turtle(&pem, &fp), "x".repeat(16 * 1024));
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:enroll:say",
        &[("content", &big)],
        &cap,
    )
    .unwrap_err();
    assert!(
        matches!(&refused, Error::InvalidArgument { detail, .. } if detail.contains("bound of 16384")),
        "{refused}"
    );
}

// ---- entitlements -------------------------------------------------------------------------

#[test]
fn an_entitlement_signed_by_the_controller_is_applied_and_the_node_reads_tasks() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();

    // Before: the door would refuse the certificate.
    assert!(door_mint(&edge, &fp).is_none());

    let e1 = entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "mini",
                request: Some(&req),
                grants: TASKS,
                supersedes: None,
                expires: Some("2099-01-01T00:00:00Z"),
            }),
            CONTROLLER_SEED,
        ),
    );

    let s = status(&edge);
    assert_eq!(s["seen"], 1, "{s}");
    assert_eq!(s["applied"], 1, "{s}");
    assert_eq!(s["records"][0]["verdict"], "applied", "{s}");
    assert_eq!(s["effective"][0]["fingerprint"], fp, "{s}");
    assert_eq!(s["restart_pending"], false, "{s}");

    // The files the door reads: the participant, the grant, the client, the certificate.
    assert!(edge
        .read("participants.ttl")
        .unwrap()
        .contains("<urn:collab:participant:mini> a <https://ikigai-rs.dev/ns#Machine>"));
    assert!(edge.read("entitlements.toml").unwrap().contains(&e1));
    assert_eq!(edge.read(&format!("trust/{fp}.crt")).unwrap(), pem);
    let minted = door_mint(&edge, &fp).expect("enrolled");
    assert_eq!(minted.principal(), Some(participant("mini").as_str()));

    // The generator, run by hand over the same directory, derives exactly the same files.
    let config = Config::load(edge.config.path()).unwrap();
    let fingerprints =
        ikigai_layers::grants::load_fingerprints(edge.config.path(), &config).unwrap();
    let enrollment = ikigai_layers::grants::generate(&config, &fingerprints).unwrap();
    assert_eq!(edge.read("grants.json").unwrap(), enrollment.grants_json());
    assert_eq!(
        edge.read("clients.json").unwrap(),
        enrollment.clients_json()
    );

    // The node, minted as the door would mint it, reads (and writes) tasks, and nothing of
    // talk. The host re-reads participants per call, so no restart is needed in-process.
    source(&edge.kernel, "urn:layer:tasks:tuples", &[], &minted);
    issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:tasks:tuples",
        &[(
            "content",
            &offer("from-mini").replace("tasks-bobby", "tasks"),
        )],
        &minted,
    )
    .expect("the node drops a tuple");
    let refused = issue(
        &edge.kernel,
        Verb::Source,
        "urn:layer:talk:entries",
        &[],
        &minted,
    )
    .unwrap_err();
    assert!(matches!(refused, Error::Denied(_)), "{refused}");
}

#[test]
fn an_entitlement_signed_by_anyone_else_is_not_applied() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    let body = entitlement_body(&Grant {
        fingerprint: &fp,
        name: "mini",
        request: Some(&req),
        grants: TASKS,
        supersedes: None,
        expires: None,
    });
    entitle(&edge, &signed(&body, STRANGER_SEED));
    // And one signed by the controller, then altered after signing.
    let altered = signed(&body, CONTROLLER_SEED)
        .replace("<urn:cap:layer:read:tasks>", "<urn:cap:layer:read:talk>");
    entitle(&edge, &altered);

    let s = status(&edge);
    assert_eq!(s["seen"], 2, "{s}");
    assert_eq!(s["applied"], 0, "{s}");
    assert_eq!(s["refused"], 2, "{s}");
    for record in s["records"].as_array().unwrap() {
        assert_eq!(record["verdict"], "refused", "{s}");
        assert!(
            record["reason"]
                .as_str()
                .unwrap()
                .contains("does not verify"),
            "{s}"
        );
    }
    assert!(door_mint(&edge, &fp).is_none());
    assert!(edge.read(&format!("trust/{fp}.crt")).is_none());
    assert!(edge
        .read("entitlements.toml")
        .is_none_or(|t| !t.contains("[[entitled]]")));
}

#[test]
fn applying_is_idempotent_and_a_replay_changes_nothing() {
    let mut edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    let content = signed(
        &entitlement_body(&Grant {
            fingerprint: &fp,
            name: "mini",
            request: Some(&req),
            grants: TASKS,
            supersedes: None,
            expires: None,
        }),
        CONTROLLER_SEED,
    );
    entitle(&edge, &content);
    let files = |edge: &Edge| {
        [
            "participants.ttl",
            "entitlements.toml",
            "grants.json",
            "clients.json",
        ]
        .map(|f| edge.read(f))
    };
    let before = files(&edge);

    // Said again, the same signed bytes are a replay: refused, and nothing moves.
    entitle(&edge, &content);
    assert_eq!(files(&edge), before);
    let s = status(&edge);
    assert_eq!(s["records"][1]["verdict"], "refused", "{s}");
    assert!(
        s["records"][1]["reason"]
            .as_str()
            .unwrap()
            .contains("already entitled"),
        "{s}"
    );

    // A restart applies the same layer to the same files.
    edge.reopen();
    assert_eq!(files(&edge), before);
    let again = status(&edge);
    assert_eq!(again["effective"], s["effective"]);
    assert_eq!(again["records"], s["records"]);
    // The participant was appended once.
    assert_eq!(
        edge.read("participants.ttl")
            .unwrap()
            .matches("<urn:collab:participant:mini>")
            .count(),
        1
    );
}

#[test]
fn a_revocation_removes_the_grants_and_the_certificate() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    let grant = Grant {
        fingerprint: &fp,
        name: "mini",
        request: Some(&req),
        grants: TASKS,
        supersedes: None,
        expires: None,
    };
    let e1 = entitle(&edge, &signed(&entitlement_body(&grant), CONTROLLER_SEED));
    assert!(door_mint(&edge, &fp).is_some());

    // A revocation that supersedes nothing is refused...
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                grants: &[],
                request: None,
                ..grant
            }),
            CONTROLLER_SEED,
        ),
    );
    assert!(door_mint(&edge, &fp).is_some());

    // ...and one that supersedes the current entitlement removes everything it granted.
    let e3 = entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                grants: &[],
                request: None,
                supersedes: Some(&e1),
                ..grant
            }),
            CONTROLLER_SEED,
        ),
    );
    assert!(door_mint(&edge, &fp).is_none());
    assert!(edge.read(&format!("trust/{fp}.crt")).is_none());
    let grants: BTreeMap<String, Vec<String>> =
        serde_json::from_str(&edge.read("grants.json").unwrap()).unwrap();
    assert!(!grants.contains_key("mini"), "{grants:?}");
    let s = status(&edge);
    assert_eq!(s["effective"], serde_json::json!([]), "{s}");
    assert_eq!(s["records"][0]["verdict"], "superseded", "{s}");
    assert_eq!(s["records"][0]["by"], e3, "{s}");
    assert_eq!(s["records"][1]["verdict"], "refused", "{s}");
    assert_eq!(s["records"][2]["verdict"], "revoked", "{s}");

    // Re-entitled, superseding the revocation: back in force.
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                supersedes: Some(&e3),
                ..grant
            }),
            CONTROLLER_SEED,
        ),
    );
    assert!(door_mint(&edge, &fp).is_some());
    assert_eq!(edge.read(&format!("trust/{fp}.crt")).unwrap(), pem);
}

#[test]
fn an_expired_entitlement_grants_nothing() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "mini",
                request: Some(&req),
                grants: TASKS,
                supersedes: None,
                expires: Some("2020-01-01T00:00:00Z"),
            }),
            CONTROLLER_SEED,
        ),
    );
    assert_eq!(status(&edge)["records"][0]["verdict"], "expired");
    assert!(door_mint(&edge, &fp).is_none());
}

#[test]
fn an_entitlement_naming_another_certificates_request_is_refused() {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let theirs = request(&edge, &certificate("someone else")).unwrap();
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "mini",
                request: Some(&theirs),
                grants: TASKS,
                supersedes: None,
                expires: None,
            }),
            CONTROLLER_SEED,
        ),
    );
    let s = status(&edge);
    assert!(
        s["records"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("another certificate"),
        "{s}"
    );
    assert!(door_mint(&edge, &fp).is_none());
}

/// A granting entitlement for `pem`, its lobby request said here, under the participant `name`,
/// said on the grants layer as the controller. Answers its fingerprint and entry.
fn entitle_as(edge: &Edge, pem: &str, name: &str, supersedes: Option<&str>) -> (String, String) {
    let fp = fingerprint_of_pem(pem).unwrap();
    let req = request(edge, pem).unwrap();
    let entry = entitle(
        edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name,
                request: Some(&req),
                grants: TASKS,
                supersedes,
                expires: None,
            }),
            CONTROLLER_SEED,
        ),
    );
    (fp, entry)
}

/// The refusal of the entry at `index`, panicking if it was not refused.
fn refusal(edge: &Edge, index: usize) -> String {
    let s = status(edge);
    assert_eq!(s["records"][index]["verdict"], "refused", "{s}");
    s["records"][index]["reason"].as_str().unwrap().to_string()
}

#[test]
fn an_entitlement_naming_a_hand_enrolled_participant_is_refused() {
    // `bobby` holds a certificate through enrollment.toml, and a grant through the manifests.
    let edge = edge("live");
    let held = "ab".repeat(32);
    edge.config
        .write("enrollment.toml", &format!("bobby = \"{held}\"\n"));
    let (fp, _) = entitle_as(&edge, &certificate("mini"), "bobby", None);

    let reason = refusal(&edge, 0);
    assert!(
        reason.contains(&participant("bobby")) && reason.contains(&held),
        "{reason}"
    );
    assert!(reason.contains("enrollment.toml"), "{reason}");
    // The new certificate got nothing of bobby's.
    assert!(door_mint(&edge, &fp).is_none());
    assert!(edge.read(&format!("trust/{fp}.crt")).is_none());
    assert!(edge
        .read("entitlements.toml")
        .is_none_or(|t| !t.contains("[[entitled]]")));
}

#[test]
fn an_entitlement_naming_a_participant_entitled_under_another_certificate_is_refused() {
    let edge = edge("live");
    let (first, e1) = entitle_as(&edge, &certificate("mini"), "mini", None);
    let (second, _) = entitle_as(&edge, &certificate("impostor"), "mini", None);

    let reason = refusal(&edge, 1);
    assert!(
        reason.contains(&participant("mini")) && reason.contains(&first) && reason.contains(&e1),
        "{reason}"
    );
    assert!(door_mint(&edge, &second).is_none());
    assert!(edge.read(&format!("trust/{second}.crt")).is_none());
    // The first certificate keeps what it had.
    assert!(door_mint(&edge, &first).is_some());
    assert_eq!(status(&edge)["effective"].as_array().unwrap().len(), 1);
}

#[test]
fn a_certificate_keeps_its_own_participant_through_a_supersession() {
    let edge = edge("live");
    let pem = certificate("mini");
    let (fp, e1) = entitle_as(&edge, &pem, "mini", None);
    entitle_as(&edge, &pem, "mini", Some(&e1));
    let s = status(&edge);
    assert_eq!(s["records"][1]["verdict"], "applied", "{s}");
    assert!(door_mint(&edge, &fp).is_some());
}

#[test]
fn a_supersession_cannot_move_a_certificate_onto_a_held_participant() {
    let edge = edge("live");
    let (first, _) = entitle_as(&edge, &certificate("one"), "one", None);
    let two = certificate("two");
    let (second, e2) = entitle_as(&edge, &two, "two", None);
    entitle_as(&edge, &two, "one", Some(&e2));

    let reason = refusal(&edge, 2);
    assert!(
        reason.contains(&participant("one")) && reason.contains(&first),
        "{reason}"
    );
    // The refused entitlement changed nothing: `two` is still what it was.
    assert_eq!(
        door_mint(&edge, &second).unwrap().principal(),
        Some(participant("two").as_str())
    );
}

#[test]
fn a_certificate_moving_to_a_new_participant_frees_the_old_one() {
    let edge = edge("live");
    let pem = certificate("one");
    let (_, e1) = entitle_as(&edge, &pem, "old-name", None);
    entitle_as(&edge, &pem, "new-name", Some(&e1));
    let (other, _) = entitle_as(&edge, &certificate("two"), "old-name", None);
    let s = status(&edge);
    assert_eq!(s["records"][2]["verdict"], "applied", "{s}");
    assert!(door_mint(&edge, &other).is_some());
}

#[test]
fn another_certificate_cannot_take_a_participant_by_superseding_its_entitlement() {
    // A certificate's entitlement is superseded for that certificate only: replacing a node's
    // certificate is a revocation, then a new entitlement.
    let edge = edge("live");
    let (first, e1) = entitle_as(&edge, &certificate("one"), "mini", None);
    let (second, _) = entitle_as(&edge, &certificate("two"), "mini", Some(&e1));
    assert!(refusal(&edge, 1).contains("not the current entitlement"));
    assert!(door_mint(&edge, &second).is_none());
    assert!(door_mint(&edge, &first).is_some());
}

#[test]
fn a_revocation_frees_the_participant_for_another_certificate() {
    let edge = edge("live");
    let (first, e1) = entitle_as(&edge, &certificate("one"), "mini", None);
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &first,
                name: "mini",
                request: None,
                grants: &[],
                supersedes: Some(&e1),
                expires: None,
            }),
            CONTROLLER_SEED,
        ),
    );
    let (second, _) = entitle_as(&edge, &certificate("two"), "mini", None);
    let s = status(&edge);
    assert_eq!(s["records"][2]["verdict"], "applied", "{s}");
    assert!(door_mint(&edge, &second).is_some());
}

#[test]
fn an_expired_entitlement_holds_its_participant_until_it_is_revoked() {
    // Were expiry to free the name, a refused entitlement would come into force by itself the
    // moment the one before it expired.
    let edge = edge("live");
    let pem = certificate("one");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    let e1 = entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "mini",
                request: Some(&req),
                grants: TASKS,
                supersedes: None,
                expires: Some("2020-01-01T00:00:00Z"),
            }),
            CONTROLLER_SEED,
        ),
    );
    let (second, _) = entitle_as(&edge, &certificate("two"), "mini", None);
    let reason = refusal(&edge, 1);
    assert!(reason.contains(&fp) && reason.contains(&e1), "{reason}");
    assert!(door_mint(&edge, &second).is_none());
}

/// Add a participant to `participants.ttl` that no manifest names.
fn add_ungranted_participant(edge: &Edge, name: &str) {
    let text = edge.read("participants.ttl").unwrap();
    edge.config.write(
        "participants.ttl",
        &format!("{text}<{}> a foaf:Person .\n", participant(name)),
    );
}

#[test]
fn a_hand_enrolled_certificate_may_be_entitled_under_its_own_participant() {
    // enrollment.toml names this very certificate, and no manifest grants the participant.
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    add_ungranted_participant(&edge, "spare");
    edge.config
        .write("enrollment.toml", &format!("spare = \"{fp}\"\n"));
    entitle_as(&edge, &pem, "spare", None);
    let s = status(&edge);
    assert_eq!(s["records"][0]["verdict"], "applied", "{s}");
    assert!(door_mint(&edge, &fp).is_some());
}

/// That `reason` refuses `name` for what `manifest` grants it, and says what to do.
fn assert_manifest_refusal(reason: &str, name: &str, manifest: &str) {
    assert!(
        reason.contains(&format!("onb:principal {}", participant(name)))
            && reason.contains(&format!("`{manifest}`"))
            && reason.contains("invite this node under another name"),
        "{reason}"
    );
}

#[test]
fn an_entitlement_naming_a_participant_a_manifest_grants_and_no_certificate_holds_is_refused() {
    // `hub` is granted by the manifest `bobby`, and no certificate holds it: it is `unenrolled`.
    let edge = edge("live");
    let (fp, _) = entitle_as(&edge, &certificate("mini"), "hub", None);

    assert_manifest_refusal(&refusal(&edge, 0), "hub", "bobby");
    // The new certificate got nothing of the manifest's grant.
    assert!(door_mint(&edge, &fp).is_none());
    assert!(edge.read(&format!("trust/{fp}.crt")).is_none());
    assert!(edge
        .read("entitlements.toml")
        .is_none_or(|t| !t.contains("[[entitled]]")));
}

#[test]
fn a_refusal_names_every_manifest_granting_the_participant() {
    let edge = edge("live");
    edge.config.write(
        "collabs/chris.toml",
        &CHRIS_TOML.replacen("[[mount]]\n", "[[mount]]\nhub = [\"read\"]\n", 1),
    );
    entitle_as(&edge, &certificate("mini"), "hub", None);
    let reason = refusal(&edge, 0);
    assert_manifest_refusal(&reason, "hub", "bobby");
    assert_manifest_refusal(&reason, "hub", "chris");
}

#[test]
fn a_hand_enrolled_certificate_cannot_be_entitled_under_a_participant_a_manifest_grants() {
    // The certificate is the participant's own, but an entitled node's grant comes from its
    // entitlement alone, and this participant's comes from a manifest.
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    edge.config
        .write("enrollment.toml", &format!("bobby = \"{fp}\"\n"));
    entitle_as(&edge, &pem, "bobby", None);
    assert_manifest_refusal(&refusal(&edge, 0), "bobby", "bobby");
}

/// Take `name`'s certificate out of `enrollment.toml`: the fixture enrolls the controller by hand.
fn uncertify(edge: &Edge, name: &str) {
    let without: String = edge
        .read("enrollment.toml")
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with(&format!("{name} ")))
        .map(|line| format!("{line}\n"))
        .collect();
    edge.config.write("enrollment.toml", &without);
}

#[test]
fn an_entitlement_naming_the_uncertified_controller_is_refused() {
    let edge = edge("live");
    uncertify(&edge, "brian");
    let (fp, _) = entitle_as(&edge, &certificate("mini"), "brian", None);

    let reason = refusal(&edge, 0);
    assert!(
        reason.contains(&format!("onb:principal {}", participant("brian")))
            && reason.contains("onboard.controller"),
        "{reason}"
    );
    assert!(door_mint(&edge, &fp).is_none());
    assert!(edge.read(&format!("trust/{fp}.crt")).is_none());
}

#[test]
fn the_controller_is_refused_even_when_no_manifest_grants_it() {
    let edge = edge("live");
    uncertify(&edge, "brian");
    for manifest in ["bobby", "chris", "edge", "onboard"] {
        let rel = format!("collabs/{manifest}.toml");
        let without: String = edge
            .read(&rel)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with("brian"))
            .map(|line| format!("{line}\n"))
            .collect();
        edge.config.write(&rel, &without);
    }
    let (fp, _) = entitle_as(&edge, &certificate("mini"), "brian", None);
    assert!(refusal(&edge, 0).contains("onboard.controller"));
    assert!(door_mint(&edge, &fp).is_none());
}

#[test]
fn the_controller_with_its_own_certificate_is_refused_as_the_controller() {
    // The certificate is the controller's own, so `already held` would not apply.
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    edge.config
        .write("enrollment.toml", &format!("brian = \"{fp}\"\n"));
    entitle_as(&edge, &pem, "brian", None);
    assert!(refusal(&edge, 0).contains("onboard.controller"));
}

#[test]
fn a_manifest_grant_added_after_an_entitlement_takes_it_out_of_force() {
    let edge = edge("live");
    let (fp, _) = entitle_as(&edge, &certificate("mini"), "mini", None);
    assert!(door_mint(&edge, &fp).is_some());

    let text = edge.read("collabs/edge.toml").unwrap();
    edge.config
        .write("collabs/edge.toml", &format!("{text}mini = [\"read\"]\n"));
    // Any new entry recomputes what is in force.
    entitle_as(&edge, &certificate("other"), "other", None);

    assert_manifest_refusal(&refusal(&edge, 0), "mini", "edge");
    assert!(edge.read(&format!("trust/{fp}.crt")).is_none());
}

#[test]
fn a_door_that_reads_its_trust_list_at_start_is_told_to_restart() {
    let edge = edge("start");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    assert_eq!(status(&edge)["restart_pending"], false);
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "mini",
                request: Some(&req),
                grants: TASKS,
                supersedes: None,
                expires: None,
            }),
            CONTROLLER_SEED,
        ),
    );
    assert_eq!(status(&edge)["restart_pending"], true);
    assert!(source(&edge.kernel, STATUS, &[], &controller()).contains("restart the door"));
    // The status is the controller's: the node, entitled to tasks only, cannot read it.
    let node = door_mint(&edge, &fp).unwrap();
    assert!(matches!(
        issue(&edge.kernel, Verb::Source, STATUS, &[], &node).unwrap_err(),
        Error::Denied(_)
    ));
}

#[test]
fn the_record_says_what_each_verdict_is() {
    // The serialized verdicts are a contract the controller's tools read.
    let applied = serde_json::to_value(Verdict::Applied).unwrap();
    assert_eq!(applied, serde_json::json!({"verdict": "applied"}));
    let refused = serde_json::to_value(Verdict::Refused {
        reason: "why".into(),
    })
    .unwrap();
    assert_eq!(
        refused,
        serde_json::json!({"verdict": "refused", "reason": "why"})
    );
}

#[test]
fn the_node_reads_its_entitlement_with_its_new_certificate() {
    // The node polls `urn:layer:grants:entries type=<onb:Entitlement>` as the certificate it
    // just enrolled, so an applied entitlement carries `read` on the grants layer.
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    let e1 = entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "mini",
                request: Some(&req),
                grants: TASKS,
                supersedes: None,
                expires: None,
            }),
            CONTROLLER_SEED,
        ),
    );
    let node = door_mint(&edge, &fp).unwrap();
    let graph = source(
        &edge.kernel,
        "urn:layer:grants:entries",
        &[
            ("type", "https://ikigai-rs.dev/ns/onboard#Entitlement"),
            ("as", "application/ld+json"),
        ],
        &node,
    );
    assert!(graph.contains(&e1) && graph.contains(&fp), "{graph}");
    // It reads; it never says.
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:grants:say",
        &[("content", "x")],
        &node,
    )
    .unwrap_err();
    assert!(matches!(refused, Error::Denied(_)), "{refused}");
}

#[test]
fn only_the_controller_says_on_the_grants_layer() {
    // At runtime: a principal holding the token, who is not the controller, is refused.
    let edge = edge("live");
    let refused = issue(
        &edge.kernel,
        Verb::Sink,
        "urn:layer:grants:say",
        &[("content", "x")],
        &cap(&participant("chris"), &["urn:cap:layer:say:grants"]),
    )
    .unwrap_err();
    assert!(
        matches!(&refused, Error::Denied(m) if m.contains("only the onboarding controller")),
        "{refused}"
    );

    // At open: a manifest granting `say` on it to anyone else stops the host.
    let config = onboard_config("live");
    config.write(
        "collabs/onboard.toml",
        "[[mount]]\nlayer = \"grants\"\nbrian = [\"read\", \"say\"]\nchris = [\"say\"]\n",
    );
    let state = Scratch::new("onboard-state");
    let e = Host::open(config.path(), state.path(), &key(config.path()))
        .err()
        .expect("refused")
        .to_string();
    assert!(e.contains("only onboard.controller"), "{e}");

    // And an entitlement granting more than read on it is refused.
    let edge = edge_with_entitlement(&["urn:cap:layer:say:grants"]);
    let s = status(&edge);
    assert!(
        s["records"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("only the controller says"),
        "{s}"
    );
}

fn edge_with_entitlement(grants: &[&str]) -> Edge {
    let edge = edge("live");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "mini",
                request: Some(&req),
                grants,
                supersedes: None,
                expires: None,
            }),
            CONTROLLER_SEED,
        ),
    );
    edge
}

// ---- configuration ------------------------------------------------------------------------

#[test]
fn a_lobby_is_a_channel_with_at_most_sixteen_kib_an_entry() {
    let config = onboard_config("live");
    config.write(
        "layers/enroll.toml",
        "model = \"channel\"\nshapes = \"enroll.shapes.ttl\"\ncontext = \"enroll.context.jsonld\"\nlobby = true\nentry_max = \"1MiB\"\n",
    );
    let e = Config::load(config.path()).unwrap_err().to_string();
    assert!(e.contains("lobby") && e.contains("16384"), "{e}");

    config.write(
        "layers/enroll.toml",
        "model = \"tuplespace\"\nshapes = \"enroll.shapes.ttl\"\ncontext = \"enroll.context.jsonld\"\nlobby = true\n",
    );
    let e = Config::load(config.path()).unwrap_err().to_string();
    assert!(e.contains("`lobby` is a channel option"), "{e}");
}

#[test]
fn onboarding_names_its_layer_key_and_trust_directory() {
    for (table, why) in [
        (
            "[onboard]\ncontroller = \"brian\"\ncontroller_key = \"controller.pub.pem\"\ntrust_dir = \"t\"\n",
            "`onboard.grants` is required",
        ),
        (
            "[onboard]\ngrants = \"grants\"\ncontroller_key = \"controller.pub.pem\"\ntrust_dir = \"t\"\n",
            "`onboard.controller` is required",
        ),
        (
            "[onboard]\ngrants = \"grants\"\ncontroller = \"brian\"\ntrust_dir = \"t\"\n",
            "`onboard.controller_key` is required",
        ),
        (
            "[onboard]\ngrants = \"grants\"\ncontroller = \"brian\"\ncontroller_key = \"controller.pub.pem\"\n",
            "`onboard.trust_dir` is required",
        ),
        (
            "[onboard]\ngrants = \"enroll\"\ncontroller = \"brian\"\ncontroller_key = \"controller.pub.pem\"\ntrust_dir = \"t\"\n",
            "is not a channel (or is a lobby)",
        ),
        (
            "[onboard]\ngrants = \"grants\"\ncontroller = \"brian\"\ncontroller_key = \"../k.pem\"\ntrust_dir = \"t\"\n",
            "not a path",
        ),
        (
            "[onboard]\ngrants = \"grants\"\ncontroller = \"brian\"\ncontroller_key = \"participants.ttl\"\ntrust_dir = \"t\"\n",
            "not one PEM public key",
        ),
    ] {
        let config = onboard_config("live");
        config.write("layers.toml", table);
        let state = Scratch::new("onboard-state");
        let e = Host::open(config.path(), state.path(), &key(config.path()))
            .err()
            .unwrap_or_else(|| panic!("{table} opened"))
            .to_string();
        assert!(e.contains(why), "{table}: {e}");
    }
}

// ---- whether a name is in use (ledger #3316) ----------------------------------------------

const NAME: &str = "urn:layers:participant:name:";

/// The edge, and a collaboration `solo` the controller is not in: its own layer, granted to
/// `dana` alone. `erin` is in participants.ttl and granted nothing.
fn edge_with_solo() -> Edge {
    let config = onboard_config("live");
    config.write(
        "participants.ttl",
        &format!(
            "{}<urn:collab:participant:dana> a <http://xmlns.com/foaf/0.1/Person> .\n\
             <urn:collab:participant:erin> a <http://xmlns.com/foaf/0.1/Person> .\n",
            participants_ttl()
        ),
    );
    config.write(
        "layers/solo.toml",
        "model = \"channel\"\nshapes = \"msg.shapes.ttl\"\ncontext = \"msg.context.jsonld\"\n",
    );
    config.write(
        "collabs/solo.toml",
        "[[mount]]\nlayer = \"solo\"\ndana = [\"read\", \"feed\", \"say\"]\n",
    );
    edge_over(config)
}

/// The grant the generator derives for `slug`, minted as the door would mint it.
fn generated(edge: &Edge, slug: &str) -> Capability {
    let config = Config::load(edge.config.path()).unwrap();
    let fingerprints =
        ikigai_layers::grants::load_fingerprints(edge.config.path(), &config).unwrap();
    let enrollment = ikigai_layers::grants::generate(&config, &fingerprints).unwrap();
    let scopes = &enrollment.grants[slug];
    cap(
        &participant(slug),
        &scopes.iter().map(String::as_str).collect::<Vec<_>>(),
    )
}

/// Ask whether `name` is in use, with `Exists`.
fn in_use(edge: &Edge, name: &str, capability: &Capability) -> Result<String, Error> {
    issue(
        &edge.kernel,
        Verb::Exists,
        &format!("{NAME}{name}"),
        &[],
        capability,
    )
    .map(|r| text(&r))
}

#[test]
fn the_controller_can_ask_whether_a_name_it_cannot_see_is_in_use() {
    let edge = edge_with_solo();
    let controller = generated(&edge, "brian");

    // What the controller sees today: the roster is refused, `urn:layers:me` lists only its
    // own collaborations, and `solo`'s participants are refused. So `dana` is invisible to it.
    let roster = issue(
        &edge.kernel,
        Verb::Source,
        "urn:layers:participants",
        &[],
        &controller,
    )
    .unwrap_err();
    assert!(matches!(roster, Error::Denied(_)), "{roster}");
    let me: serde_json::Value = serde_json::from_str(&source(
        &edge.kernel,
        "urn:layers:me",
        &[("as", "application/json")],
        &controller,
    ))
    .unwrap();
    let collabs: Vec<&str> = me["collaborations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(!collabs.contains(&"urn:collab:solo"), "{me}");
    let mut seen = String::new();
    for collab in &collabs {
        seen.push_str(&source(
            &edge.kernel,
            &format!("{collab}:participants"),
            &[],
            &controller,
        ));
    }
    assert!(!seen.contains("participant:dana"), "{seen}");
    let solo = issue(
        &edge.kernel,
        Verb::Source,
        "urn:collab:solo:participants",
        &[],
        &controller,
    )
    .unwrap_err();
    assert!(matches!(solo, Error::Denied(_)), "{solo}");

    // The host asks the question it would refuse an entitlement on at apply time.
    assert_eq!(in_use(&edge, "dana", &controller).unwrap(), "true\n");
    assert_eq!(in_use(&edge, "dana-2", &controller).unwrap(), "false\n");
    let json: serde_json::Value = serde_json::from_str(&text(
        &issue(
            &edge.kernel,
            Verb::Exists,
            &format!("{NAME}dana"),
            &[("as", "application/json")],
            &controller,
        )
        .unwrap(),
    ))
    .unwrap();
    assert_eq!(json, serde_json::json!({"name": "dana", "inUse": true}));

    // And it does refuse one: `dana` is granted by a manifest.
    let pem = certificate("dana");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "dana",
                request: Some(&req),
                grants: TASKS,
                supersedes: None,
                expires: None,
            }),
            CONTROLLER_SEED,
        ),
    );
    let s = status(&edge);
    assert_eq!(s["records"][0]["verdict"], "refused", "{s}");
    assert!(
        s["records"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("is granted by manifest `solo`"),
        "{s}"
    );
}

#[test]
fn a_name_is_in_use_exactly_when_the_host_would_refuse_it_to_a_new_certificate() {
    let edge = edge_with_solo();
    let controller = generated(&edge, "brian");

    // The controller itself, and a participant enrolled by hand and granted by manifests.
    assert_eq!(in_use(&edge, "brian", &controller).unwrap(), "true\n");
    assert_eq!(in_use(&edge, "bobby", &controller).unwrap(), "true\n");
    // Listed in participants.ttl and granted nothing: an entitlement may name it.
    assert_eq!(in_use(&edge, "erin", &controller).unwrap(), "false\n");

    // Held by an entitlement, then freed by its revocation.
    assert_eq!(in_use(&edge, "mini", &controller).unwrap(), "false\n");
    let pem = certificate("mini");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    let grant = Grant {
        fingerprint: &fp,
        name: "mini",
        request: Some(&req),
        grants: TASKS,
        supersedes: None,
        expires: None,
    };
    let e1 = entitle(&edge, &signed(&entitlement_body(&grant), CONTROLLER_SEED));
    assert_eq!(in_use(&edge, "mini", &controller).unwrap(), "true\n");
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                grants: &[],
                request: None,
                supersedes: Some(&e1),
                ..grant
            }),
            CONTROLLER_SEED,
        ),
    );
    // participants.ttl still lists `mini`, and the name is free again.
    assert!(edge
        .read("participants.ttl")
        .unwrap()
        .contains("participant:mini"));
    assert_eq!(in_use(&edge, "mini", &controller).unwrap(), "false\n");

    // An expired entitlement still holds its name, as the host's apply holds it.
    let pem = certificate("old");
    let fp = fingerprint_of_pem(&pem).unwrap();
    let req = request(&edge, &pem).unwrap();
    entitle(
        &edge,
        &signed(
            &entitlement_body(&Grant {
                fingerprint: &fp,
                name: "old",
                request: Some(&req),
                grants: TASKS,
                supersedes: None,
                expires: Some("2000-01-01T00:00:00Z"),
            }),
            CONTROLLER_SEED,
        ),
    );
    assert_eq!(status(&edge)["records"][2]["verdict"], "expired");
    assert_eq!(in_use(&edge, "old", &controller).unwrap(), "true\n");
}

#[test]
fn only_the_controller_asks_and_only_with_exists() {
    let edge = edge_with_solo();
    let controller = generated(&edge, "brian");

    // Another participant's generated grant: the question is refused, so no name is learned.
    for slug in ["bobby", "dana"] {
        let refused = in_use(&edge, "dana", &generated(&edge, slug)).unwrap_err();
        assert!(matches!(refused, Error::Denied(_)), "{slug}: {refused}");
    }

    // The controller's token in another principal's hands asks nothing either.
    let borrowed = cap(&participant("bobby"), &["urn:cap:layer:say:grants"]);
    let refused = in_use(&edge, "dana", &borrowed).unwrap_err();
    assert!(matches!(refused, Error::Denied(_)), "{refused}");
    assert!(
        refused.to_string().contains("onboard.controller"),
        "{refused}"
    );
    // Root, the operator, names nobody and is answered.
    assert_eq!(
        in_use(&edge, "dana", &Capability::root()).unwrap(),
        "true\n"
    );

    // The controller asks Exists only: a Source is the administrator's (the participant atom,
    // ledger #4307, under urn:cap:layers:admin:read), so the controller is refused it.
    let refused = issue(
        &edge.kernel,
        Verb::Source,
        &format!("{NAME}dana"),
        &[],
        &controller,
    )
    .unwrap_err();
    assert!(matches!(refused, Error::Denied(_)), "{refused}");
    // Another verb is refused naming what the resource answers.
    let refused = issue(
        &edge.kernel,
        Verb::Delete,
        &format!("{NAME}dana"),
        &[],
        &Capability::root(),
    )
    .unwrap_err();
    assert!(!matches!(refused, Error::Denied(_)), "{refused}");
    assert!(refused.to_string().contains("Exists"), "{refused}");

    // A name no entitlement could carry is refused, not answered `false`.
    for bad in ["Dana", "dana:x", "-dana", "urn:collab:participant:dana"] {
        let refused = in_use(&edge, bad, &controller).unwrap_err();
        assert!(
            matches!(refused, Error::InvalidArgument { .. }),
            "{bad}: {refused}"
        );
    }

    // Offered to the controller alone.
    let offered = manifold(&edge.kernel, &controller);
    assert!(
        offered.contains("layers-participant-name__exists"),
        "{offered:?}"
    );
    assert!(!manifold(&edge.kernel, &generated(&edge, "bobby"))
        .iter()
        .any(|a| a.starts_with("layers-participant-name")));
}

#[test]
fn a_host_with_no_onboard_table_binds_no_name_question() {
    let config = Scratch::new("no-onboard");
    write_config(&config);
    let state = Scratch::new("no-onboard-state");
    let host = Host::open(config.path(), state.path(), &key(config.path())).expect("the host");
    let kernel = kernel_over(&host);
    let asked = issue(
        &kernel,
        Verb::Exists,
        &format!("{NAME}dana"),
        &[],
        &Capability::root(),
    )
    .unwrap_err();
    assert!(matches!(asked, Error::Unresolved(_)), "{asked}");
}

#[test]
fn the_name_question_is_keyed_and_leaves_the_roster_alone() {
    let edge = edge_with_solo();
    // The roster keeps its own resource: root still reads it, and it lists `dana`.
    let roster = source(
        &edge.kernel,
        "urn:layers:participants",
        &[],
        &Capability::root(),
    );
    assert!(roster.contains("urn:collab:participant:dana"), "{roster}");
    // The keyed name answers; the unkeyed spelling and a key under the roster bind nothing.
    assert_eq!(
        in_use(&edge, "dana", &Capability::root()).unwrap(),
        "true\n"
    );
    for unbound in [
        "urn:layers:participant-name:dana",
        "urn:layers:participants:name:dana",
        "urn:layers:participant:dana",
    ] {
        let asked = issue(
            &edge.kernel,
            Verb::Exists,
            unbound,
            &[],
            &Capability::root(),
        )
        .unwrap_err();
        assert!(matches!(asked, Error::Unresolved(_)), "{unbound}: {asked}");
    }
}

#[test]
fn live_layer_batches_keep_manifest_reads_and_onboarding_working() {
    for new_layer in [true, false] {
        let edge = edge("live");
        let (first, _) = entitle_as(&edge, &certificate("first-batch"), "first-batch", None);
        let first_cap = door_mint(&edge, &first).expect("first node enrolled");
        let clients: serde_json::Value =
            serde_json::from_str(&edge.read("clients.json").unwrap()).unwrap();
        let first_client = clients["clients"][&first].clone();
        let grant_name = first_client["grant"].as_str().unwrap().to_string();
        let grants: serde_json::Value =
            serde_json::from_str(&edge.read("grants.json").unwrap()).unwrap();
        let first_grant = grants[&grant_name].clone();
        let rev = ikigai_layers::config::revision(edge.config.path()).unwrap();
        if new_layer {
            let definition = "model = 'channel'\nshapes = 'room.ttl'\ncontext = 'room.jsonld'\n";
            let bobby = format!("{BOBBY_TOML}\n[[mount]]\nlayer = 'room'\nbobby = ['read']\n");
            block_on(edge.host.apply_change(
                &rev,
                &[
                    ("layers/room.toml", definition),
                    ("layers/room.ttl", SHAPES),
                    ("layers/room.jsonld", CONTEXT),
                    ("collabs/bobby.toml", &bobby),
                ],
            ))
            .unwrap();
        } else {
            let talk = edge
                .read("layers/talk.toml")
                .unwrap()
                .replace("[\"bobby\", \"chris\"]", "[\"bobby\", \"chris\", \"edge\"]");
            let manifest = format!("{EDGE_TOML}\n[[mount]]\nlayer = 'talk'\nbrian = ['read']\n");
            block_on(edge.host.apply_change(
                &rev,
                &[
                    ("layers/talk.toml", &talk),
                    ("collabs/edge.toml", &manifest),
                ],
            ))
            .unwrap();
        }
        let reader = cap(
            &participant("brian"),
            &[
                "urn:cap:collab:read:bobby",
                "urn:cap:collab:read:chris",
                "urn:cap:collab:read:edge",
                "urn:cap:collab:read:onboard",
            ],
        );
        source(&edge.kernel, "urn:layers:me", &[], &reader);
        for name in ["bobby", "chris", "edge", "onboard"] {
            let body = source(
                &edge.kernel,
                &format!("urn:collab:{name}"),
                &[("as", "application/json")],
                &reader,
            );
            if new_layer && name == "bobby" {
                assert!(
                    body.contains("stored but not yet served")
                        && body.contains("room")
                        && body.contains("talk"),
                    "{body}"
                );
                let turtle = source(&edge.kernel, "urn:collab:bobby", &[], &reader);
                assert!(
                    turtle.contains("stored but not yet served")
                        && turtle.contains("room")
                        && turtle.contains("urn:layer:talk"),
                    "{turtle}"
                );
            }
        }
        let (second, _) = entitle_as(&edge, &certificate("second-batch"), "second-batch", None);
        assert!(door_mint(&edge, &second).is_some());
        let first_after = door_mint(&edge, &first).expect("first node still enrolled");
        assert_eq!(first_cap.principal(), first_after.principal());
        let clients: serde_json::Value =
            serde_json::from_str(&edge.read("clients.json").unwrap()).unwrap();
        let grants: serde_json::Value =
            serde_json::from_str(&edge.read("grants.json").unwrap()).unwrap();
        assert_eq!(clients["clients"][&first], first_client);
        assert_eq!(grants[&grant_name], first_grant);
        assert!(first_after.allows("urn:cap:layer:read:tasks"));
        source(&edge.kernel, "urn:layer:tasks:tuples", &[], &first_after);
    }
}

#[test]
fn a_running_lobby_cannot_change_its_lobby_role() {
    let edge = edge("live");
    let dir = edge.config.path();
    let original = edge.read("layers/enroll.toml").unwrap();
    let rev = ikigai_layers::config::revision(dir).unwrap();
    let changed = original.replace("lobby   = true", "lobby   = false");
    let e = block_on(
        edge.host
            .apply_change(&rev, &[("layers/enroll.toml", &changed)]),
    )
    .unwrap_err();
    assert!(
        e.0.contains("cannot change its model, feed, lobby or join"),
        "{e}"
    );
    assert_eq!(edge.read("layers/enroll.toml").unwrap(), original);
}

#[test]
fn onboarding_refuses_to_write_past_a_conflicting_published_change() {
    use sha2::{Digest, Sha256};
    let edge = edge("live");
    let dir = edge.config.path();
    let old = edge.read("enrollment.toml").unwrap();
    let desired = format!("{old}\n# journal\n");
    let newer = format!("{old}\n# newer\n");
    let manifest = serde_json::json!({"revision": ikigai_layers::config::revision(dir).unwrap(), "files": [{"name": "enrollment.toml", "old": <[u8; 32]>::from(Sha256::digest(&old)), "new": <[u8; 32]>::from(Sha256::digest(&desired))}]});
    edge.config.write(".change/files/enrollment.toml", &desired);
    edge.config.write(".change/manifest", &manifest.to_string());
    edge.config.write("enrollment.toml", &newer);
    let participants = edge.read("participants.ttl");
    let grants = edge.read("grants.json");
    let clients = edge.read("clients.json");
    let (fp, _) = entitle_as(
        &edge,
        &certificate("blocked-change"),
        "blocked-change",
        None,
    );
    assert_eq!(edge.read("participants.ttl"), participants);
    assert_eq!(edge.read("grants.json"), grants);
    assert_eq!(edge.read("clients.json"), clients);
    assert_eq!(edge.read("enrollment.toml").unwrap(), newer);
    assert!(door_mint(&edge, &fp).is_none());
    assert!(dir.join(".change/manifest").exists());
    let said = status(&edge)["error"].to_string();
    assert!(
        said.contains("configuration files differ from the pending change: enrollment.toml"),
        "{said}"
    );
}
