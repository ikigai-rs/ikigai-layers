# ikigai-layers

**Shared spaces between people, their agents and their machines, where who said what is
stamped by the host, what may be said is a closed shape, and who may see what is a
capability you can read off a file.**

Bringing a collaborator into your work usually means one of two bad trades: give them a
seat in your tools (and with it everything else in there), or carry messages by hand
between two worlds. A **layer** is the third option: one independent, named space
(`urn:layer:talk`) that the people, the LLM agents acting for them and their automation all
read and write through the same doors, under grants that say exactly which layers each one
holds and nothing more.

Layers are inspired by Daniel Suarez's novel *Daemon*
([daniel-suarez.com](https://www.daniel-suarez.com/)).

- **A layer is configuration, not code.** One TOML file picks an access model, names the
  closed SHACL shapes every write must conform to and the JSON-LD context that is the
  layer's egress allowlist. A new channel for a new collaboration is a file.
- **Attribution is not optional and not forgeable.** The door that authenticated the
  caller mints its principal; the host stamps it (`prov:wasAttributedTo`), the kernel
  clock's time (`dcterms:created`) and the entry's position in the feed (`ik:seq`) into
  every entry, and refuses any of the three if a writer sends them.
- **Append-only by construction.** There is no edit and no delete. A correction is a new
  entry that `ik:supersedes` the old one, only ever its own author's.
- **Taking work is claiming it.** In a task layer, a take is atomic: of two participants
  taking one offer, exactly one wins, the other is told who did, and a receipt naming the
  winner is written before either hears back. Reports on an offer are addressed to its
  offerer, and only its taker can send them.
- **Isolation is the default, and enforced.** A layer belongs to one collaboration unless
  its own definition records the decision to share it. A manifest that mounts someone
  else's layer stops the host from starting and the grant generator from writing.
- **Nobody polls.** Every layer has a gapless, cursor-resumable feed with a long poll, and
  one read can wait on all the layers a participant holds.
- **An agent's tool list is its grant.** Each layer action is its own endpoint declaring
  its layer's exact capability, so the MCP tools a participant's Claude sees are exactly the
  layers that participant holds.

## The resources

| resource | verb | what it is | capability |
| --- | --- | --- | --- |
| `urn:layer:{layer}` | Source | the definition, an `ik:Layer` | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:shapes` | Source | the closed admission shapes | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:graph` | Source | a feed's entries in ikigai-feed's RDF form, with its scheme ([Feeds](#feeds)) | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:scheme` | Source | a feed's SKOS concept scheme ([Feeds](#feeds)) | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:context` | Source | the egress context (JSON-LD, no `@vocab`) | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:say` | Sink | append one entry; answers its IRI | `urn:cap:layer:say:{layer}` |
| `urn:layer:{layer}:entries` | Source | entries `after=` a sequence or the `last=` few, `from=` a participant, `type=` a class ([Reading the newest entries](#reading-the-newest-entries-and-the-byte-budget)) | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:entry-metadata` | Source | entry IRIs, sequence numbers, authors, creation times and reply links, `after=` a sequence or the `last=` few | `urn:cap:layer:read-metadata:{layer}` |
| `urn:layer:{layer}:entry:{id}` | Source | one entry (never changes) | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:graph:{slug}` | Source | one author's entries, `after=` a sequence or the `last=` few | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:latest` | Source | the newest entry `about=` an IRI that nothing supersedes | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:tuples` | Sink | `out`: drop one tuple; answers its subject | `urn:cap:layer:out:{layer}` |
| `urn:layer:{layer}:tuples` | Source | `rd`: the pending tuples (or one, or, where the layer sets `match = true`, those a `match=` ASK holds for); `state=taken`: the receipts | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:tuples` | Delete | `take`: remove one tuple by its subject, atomically | `urn:cap:layer:take:{layer}` |
| `urn:layer:{layer}:receipt:{id}` | Source | one take: who, when, and the tuple as taken (never changes) | `urn:cap:layer:read:{layer}` |
| `urn:layer:{layer}:feed` | Source | events `after=` a sequence, `wait=` up to 60 s | `urn:cap:layer:feed:{layer}` |
| `urn:layer:{layer}:changed` | Sink, and Delete on a tuplespace | changes nothing and answers nothing: a write cuts it before its feed event is visible, so a read issued once the feed announces a write returns it | `urn:cap:layer:say:{layer}` (Sink on a channel), `urn:cap:layer:out:{layer}` (Sink on a tuplespace), `urn:cap:layer:take:{layer}` (Delete) |
| `urn:layers:feed` | Source | one wait over several feeds, `after=talk:12,notes:3` | `urn:cap:layer:feed:{each}` |
| `urn:layers:participants` | Source | who each principal is, across the host (the operator's) | `urn:cap:layers:read:participants` |
| `urn:layers:join:count` | Source | a host with a join only: three aggregate numbers about its joined readers ([Counting joined readers](#counting-joined-readers)) | `urn:cap:layers:read:join-count`, held only by the participants `join.count_readers` names |
| `urn:layers:participant:name:{name}` | Exists | a host with `[onboard]` only: `true` or `false`, whether this host would refuse an entitlement naming `{name}` for a new certificate ([Onboarding](#asking-whether-a-node-name-is-in-use)) | `urn:cap:layer:say:{grants}`, the controller's |
| `urn:layers:participant:name:{name}` | Source | one participant's statements in `participants.ttl`, Turtle or JSON ([Reading the configuration](#reading-the-configuration)) | `urn:cap:layers:admin:read` |
| `urn:layers:layer`, `urn:layers:shape`, `urn:layers:context`, `urn:layers:scheme`, `urn:layers:collab`, `urn:layers:participant`, `urn:layers:enrollment` and their keyed atoms; `urn:layers:grant`, `urn:layers:client`, `urn:layers:revision` | Source | the configuration's files, as written, and what the generator derives from them ([Reading the configuration](#reading-the-configuration)) | `urn:cap:layers:admin:read`, held only by the participants `[admin]` names |
| `urn:layers:me` | Source | who the door says the caller is: its principal and, when it is a participant, its kind and the collaborations granting it anything (`as=application/json` for a client) | `urn:cap:collab:read:*`, which every generated grant holds |
| `urn:collab:{name}` | Source | a collaboration's manifest | `urn:cap:collab:read:{name}` |
| `urn:collab:{name}:participants` | Source | who takes part in that collaboration: each participant its manifest grants anything, as the participants graph describes it | `urn:cap:collab:read:{name}` |

A channel layer binds `say`, `entries`, `entry-metadata`, `entry`, `graph` and `latest`; a tuplespace layer
binds `tuples` and `receipt`; every layer binds its definition, shapes, context and feed.
Every answer a participant reads also comes as JSON: see [JSON faces](#json-faces).

Endpoint ids are `layer-{layer}-{action}` (`layer-talk-say`), so MCP tools are
`layer-talk-say__sink`, `layer-tasks-bobby-tuples__delete` and so on. Layer names are
lowercase `[a-z0-9-]`, at most 24 characters, which keeps the longest tool name inside
MCP's 64, and never a Windows device name (`nul`, `con`, `com1`, …), since a layer's name
is also a directory; participant short names follow the same rule.

This version builds two access models: **channel** (append-only entries, one graph per
author) and **tuplespace** (offers taken atomically, reports addressed to their offerer,
with receipts). The **graph** model (each author replaces their own graph) is not built; a
definition naming it is refused, never served as something it is not.

### Entry metadata for views

Grant `read-metadata` on a channel layer in a collaboration manifest to let a participant
list or count its entries. Read `urn:layer:{layer}:entry-metadata` in pages with `after=`
(the last `ik:seq` seen, initially 0) and `limit=` (default 100, maximum 1000). Each entry IRI
is a subject with `ik:seq`, `prov:wasAttributedTo`, `dcterms:created` and any `ik:inReplyTo`
IRI links. The graph uses only these predicates. An empty page ends a scan.

A view can keep this metadata for navigation and counts. When a viewer opens an entry,
read its IRI directly from the layer door under the viewer's `read` grant. Keep entry text
out of the view's cache and saved data. The door checks `read-metadata` and `read` independently.

### Reading the newest entries, and the byte budget

Since the release after 0.13.0 (0.14.x; ledger #4749), `entries`, `entry-metadata` and `graph:{slug}` take `last=N`
(1 to 1000): the newest N entries, still oldest first, with no need to know the current
sequence number. With `from=`, `type=` or `concept=` it counts the newest N that match.
`last=` stands alone: given with `after=` or `limit=` it is refused as `invalid-argument`
naming both. `after=` and `limit=` mean what they meant before.

```text
source urn:layer:example:entries last=5
source urn:layer:example:entries last=1 from=urn:collab:participant:example
```

These three lists can also have a **byte budget**. It is **off by default**: with no
`[entries] max_bytes` in `layers.toml`, an answer is bounded by its count only (`limit=` or
`last=`), exactly as before. It is off because readers built before it page forward until a
page is shorter than `limit=` and then stop, so a page cut short by bytes would look to them
like the end of the layer and they would silently miss the rest. Readers should learn to
follow `layers:continueAfter` first; a later release turns a default on. A host sets one with:

```toml
# layers.toml (optional)
[entries]
max_bytes = "64KiB"   # or 65536; B, KiB or MiB, at most 16MiB
```

`entry_max` counts the bytes a writer sends, but the host stores an entry re-serialized and
stamped: its prefix header, its IRI, `ik:seq`, `prov:wasAttributedTo` and `dcterms:created`.
So `max_bytes` must be at least the largest `entry_max` of any layer on the host plus 2048
bytes (`config::ENTRY_STORED_OVERHEAD`); a smaller one is refused when the host opens, naming
the values. That overhead covers the prefix header, the IRI and the stamps for content whose
literals need no escaping: at that size such an entry sent at `entry_max` fits once stored. It
does not cover escaping. The host stores a literal's newlines, quotes and control characters
escaped (`\n`, `\"`, `\u0001`), which can grow an entry several times over (a body of control
characters about six times), and it writes full IRIs in place of a writer's own prefixes. So
with a budget set, `say` refuses an entry whose stored form would pass it, as
`invalid-argument` on `content`, naming both sizes and those causes, and so does `out`. Every
entry the host accepts fits in one answer. (An entry stored before the budget was set, or under an
older, larger `entry_max`, can still be over it; see below.)

The budget counts each entry's own Turtle document (for `entry-metadata`, each entry's
triples as N-Triples), whatever face is asked for. An answer holds whole entries only. When
the next entry would pass the budget, the answer ends before it and says where to continue,
first, in every face:

- **Turtle**: a comment line for a person, then one triple for a program:

  ```text
  # Truncated: the next entry would pass this host's entries budget of 65536 bytes. Continue with after=37.
  <urn:layer:example:entries> <https://ikigai-rs.dev/ns/layers#continueAfter> "37"^^<http://www.w3.org/2001/XMLSchema#integer> .
  ```

- **JSON-LD**: the same triple, as a node
  `{"@id": "urn:layer:example:entries", "continueAfter": "37"}` in the `@graph`
  (`continueAfter` is one of the host's stamp terms).
- **Atom**: the same sentence as an XML comment before the `<feed>` element.

Read on with `after=37` (and the same filters). With `last=`, the answer keeps the oldest of
the newest N that fit, so the cursor still continues forward. An answer without
`layers:continueAfter` was not cut by the budget. An entry larger than the whole budget is
never cut and never skipped: a page that starts at it is refused as `over-budget`, naming the
entry, its size and the budget. Read that entry alone at its IRI, then continue with
`after=` its sequence number.

The newest sequence number, without any bodies, is `entry-metadata last=1` (under
`read-metadata`); `entries last=1` answers the newest entry itself. No separate head
resource is needed.

**An older host** (any release without this change: 0.13.0 and before) declares no `last=` and ignores it: it answers from the
start of the layer, as if `after=0`, and does not refuse it. A client that does not know the
host's version can check that the endpoint's description (`Meta`) declares `last=` before
relying on it. An older host has no byte budget, so its answers never carry
`layers:continueAfter`.

## Configuration

One directory, the layer host's config home:

```text
<config dir>/
  layers/talk.toml           a layer's definition
  layers/msg.shapes.ttl      the closed shapes it names
  layers/msg.context.jsonld  its egress context
  participants.ttl           who each principal is
  collabs/bobby.toml         a collaboration's manifest
  enrollment.toml            certificate fingerprints (read by the generator and onboarding)
  layers.toml                optional: the host's own options (the `match` budget, below;
                             the `entries` budget, under Reading the newest entries)
```

A layer:

```toml
# layers/talk.toml   ->  urn:layer:talk
model   = "channel"
kind    = "talk"                 # optional: what the layer is for (see below)
shapes  = "msg.shapes.ttl"       # closed SHACL shapes: what may be written
context = "msg.context.jsonld"   # the egress allowlist
entry_max = "16KiB"              # optional; the default
shared  = ["bobby", "chris"]     # optional: the collaborations that may mount it
# resend_window = "2d"           # optional: remember a say's idempotency-key= for 2 days (1d)
```

A task layer:

```toml
# layers/tasks-bobby.toml   ->  urn:layer:tasks-bobby
model     = "tuplespace"
kind      = "task"
shapes    = "tasks.shapes.ttl"
context   = "tasks.context.jsonld"
addressed = true                 # a tuple with ik:addressedTo is taken only by an addressee
match     = false                # optional; the default: `rd match=` is refused
# retain  = "30d"                # optional: expire taken receipts after 30 days
# lease_max = "1h"               # optional: allow `take lease=` up to an hour
# lease_required = true          # optional: require `take lease=` (needs lease_max)
```

**`kind` says what a layer is for**, so that a reader can group layers, for example into a
UI's tabs (ledger #3882). It is optional: a layer without one has no kind. Its value is the
`skos:notation` of one concept of ikigai-core's scheme `ik:LayerKinds`, and the layer's
definition (`Source urn:layer:{layer}`) publishes the concept as an IRI,
`<urn:layer:talk> ik:layerKind ik:TalkKind`, and its key as `"kind"` in the JSON face. A
kind is declared, never inferred from the model, the shapes or the flags. Any other value
stops the host at start, with a sentence naming the layer file, the value and the keys it
accepts.

| `kind` | Concept | What it is for |
|---|---|---|
| `talk` | `ik:TalkKind` | conversation |
| `task` | `ik:TaskKind` | addressed work |
| `feed` | `ik:FeedKind` | announcements |
| `inquiry` | `ik:InquiryKind` | contact inquiries |
| `join` | `ik:JoinKind` | join requests |

`addressed`, `match`, `retain`, `lease_max` and `lease_required` are tuplespace options.
`about` and `resend_window` are channel options. The host refuses an option on the other
model, like a misspelled key.

**Reference checks validate what a write names** (ledger #4274). Without them, a channel
validates only the submitted graph, so a reply's `ik:inReplyTo` can name a missing entry or an
entry of the wrong class, and a settle's `result=` only has to be an IRI. A definition turns
the checks on:

```toml
# layers/question.toml: every ik:inReplyTo must name an existing m:Question of `question`
[[reference]]
path  = "https://ikigai-rs.dev/ns#inReplyTo"
layer = "question"
class = "urn:layers:mentoring:Question"

# layers/answer-approval.toml: an approval names an m:Answer that someone else wrote
[[reference]]
path        = "urn:layers:mentoring:answer"
layer       = "question"
class       = "urn:layers:mentoring:Answer"
independent = true

# layers/review-offer.toml (a tuplespace with lease_max): settle=done needs result=, and the
# result must be an m:Answer of `question` that the receipt's taker wrote
[result]
layer = "question"
class = "urn:layers:mentoring:Answer"   # optional
```

A `say` is refused with `content` named if an object of `path` is not an entry of `layer`,
or is not typed `class`. With `independent = true`, a `say` that names the writer's own entry
is denied. A `settle=done` is refused with `result` named if its result is missing, is not an
entry of `layer`, has the wrong class, or was written by someone other than the taker. A late
settle is refused as before. Each check reads the target with the WRITER's own grants, never
the host's. A writer without `read` on `layer` is denied because of that missing grant, with
the same answer whether or not the target exists. A check's layer must be a channel this host
defines, and its class one that layer's shapes target. Otherwise the host does not start.
`reference` is a channel option. `result` is an option only for a tuplespace with `lease_max`.

**`match` is off by default.** A `match=` template is the caller's own SPARQL ASK,
evaluated against every pending tuple (a lapsed, unrecorded one included): the store's limits bound a query's size and
nesting, and a cross join of triple patterns is a few hundred bytes and shallow, yet costs
about 8x more for each pattern added: seconds on one tuple at eight patterns, minutes at
ten, and again for every pending tuple (ledger #1327). So on a layer that does not say
`match = true`, `rd match=` is refused (`InvalidArgument` on `match`, naming the option)
and the tuples door does not declare `match` at all; `rd` without a template, `out` and
`take` are unchanged. Turn it on only for a layer whose every reader you would hand a
thread to.

**A template runs within one time budget per host** (ikigai-intray 0.1.55's, from
ikigai-store; ledger #1362). Its caller is answered with `OverBudget` at the budget (a
`Timeout` before ikigai-store 0.7, the release on core 0.5); a
template that cannot be stopped at once (oxigraph checks its cancellation only where it
touches the data) goes on running and is counted as OVERDUE, and while `max_overdue` are,
every new `rd match=` on ANY layer of the host is refused at once as `Unavailable`. The
host builds the budget once and every tuplespace layer shares it, so the cap is the
host's, not each layer's:

```toml
# layers.toml (optional; every key defaults)
[match]
budget_ms   = 2000   # default 5000
max_overdue = 1      # default: a quarter of the machine's cores, at least 1
```

A template is evaluated under the host's own authority, so a `urn:cap:store:budget:<ms>`
grant a participant holds does not raise it: `budget_ms` is what every caller gets. On a
small machine the default cap can be 1, and then one abandoned template refuses every later
one until it ends: size `max_overdue` (and `budget_ms`) deliberately before you turn
`match` on. `Host::match_budget()` says how many are overdue now.

Every node shape must be `sh:closed true` and the shapes must target at least one class;
an entry must be typed with a targeted class and only those (SHACL answers "conforms" for
what nothing targets, so the host refuses that first). The context may not use `@vocab`,
`@base`, `@import` or a remote context: it is an allowlist.

A layer's description (`Source urn:layer:{layer}`) exposes its `entry_max` as
[`layers:entryMax`](src/vocabulary.ttl), an `xsd:integer` number of bytes, and as the JSON number
`entry_max`. The `layers:` namespace is `https://ikigai-rs.dev/ns/layers#`, defined by
this crate in `src/vocabulary.ttl`. This bounds the submitted Turtle or JSON-LD content before parsing, including whitespace
and encoding overhead. It is separate from SHACL `sh:maxLength`, which bounds a literal's
character count.

`urn:layer:{layer}:shapes` serves the parsed shapes re-serialized as Turtle, with blank
nodes (including property shapes and RDF list cells) named
`<urn:layer:{layer}:shapes:nN>`. These are the same shapes admission validates against.
The answer preserves the graph's meaning, rather than the file's formatting: prefixes and
statement order may change, and a subject's statements may appear in separate blocks.
Clients must parse the complete RDF graph instead of matching lines or assuming one block
per subject. Treat the generated node names as local to that served shapes graph.

Admission checks the layer's shapes; it does not check that a `File` entry's digest matches
its content. Readers must decode the content as its format requires, compute the declared
digest over the file bytes and compare it with the entry's digest before relying on it.

The participants:

```turtle
@prefix foaf: <http://xmlns.com/foaf/0.1/> .
@prefix prov: <http://www.w3.org/ns/prov#> .
@prefix ik:   <https://ikigai-rs.dev/ns#> .
<urn:collab:participant:bobby>        a foaf:Person .
<urn:collab:participant:bobby-claude> a prov:SoftwareAgent ; prov:actedOnBehalfOf <urn:collab:participant:bobby> .
<urn:collab:participant:brian>        a foaf:Person .
```

A participant is `urn:collab:participant:{name}`, or a machine named the way its door
names it, `urn:iki:host:{host}:client:<fingerprint>`.

A collaboration:

```toml
# collabs/bobby.toml   ->  urn:collab:bobby
[[mount]]
layer = "talk"
bobby        = ["read", "feed", "say"]
bobby-claude = ["read", "feed", "say"]
brian        = ["read", "feed", "say"]
```

A channel may also be a **feed**, read by many and written only by its publishers
([Feeds](#feeds)):

```toml
# layers/releases.toml   ->  urn:layer:releases
model      = "channel"
shapes     = "msg.shapes.ttl"
context    = "msg.context.jsonld"
feed       = true                   # read-only for everyone but its publishers
publishers = ["brian"]              # required, at least one: manifest names or full IRIs
public_authors = { brian = "Brian" } # optional: opted-in public names
scheme     = "releases.scheme.ttl"  # required: one skos:ConceptScheme, with its concepts
public     = true                   # optional, default false: advertised for joining
shared     = ["audience"]           # the isolation rule is unchanged
```

The operator records a name in `public_authors` only after that author opts in; without it,
the feed's label is the author.

`feed` is a channel's option only, and `publishers`, `public_authors`, `scheme` and `public` are refused
without it. A publisher must be a name `participants.ttl` holds, and a manifest that grants
`say` on a feed to anyone else is refused, naming both, by the host's open and by
`ikigai-layers grants` alike. The scheme file sits beside the definition; every concept needs
a `skos:prefLabel` and a `skos:notation`, and every `skos:broader` must name a concept of the
same scheme.

## Enrollment is generated

```text
ikigai-layers grants <config dir> [--out <dir>] [--check]
```

writes the door's `grants.json` (one grant per participant: the union of its verbs over
every manifest naming it, plus `urn:cap:collab:read:{name}` for each) and `clients.json`
(each certificate fingerprint from `enrollment.toml`, or from a machine's own name, mapped
to its grant with `principal` = the participant's IRI; no `default`, so a certificate
nobody enrolled is refused). ikigai-cli's door re-reads both on every connection, so an
edit takes effect without a restart. A configuration that breaks the isolation rule writes
nothing.

**Principals are opaque** (ledger #4556). A participant key in a manifest's `[[mount]]` grants,
a fingerprint in `enrollment.toml`, `entitlements.toml` or `deny.txt`, and every key of
`grants.json` and `clients.json` is this host's view of a principal. Treat it as opaque: another
peer may see a different string for the same party. Never make one of these a shared allowlist
that services in another sector read (ikigai-core's `docs/design/pairwise-identifiers.md`).

The Rust enrollment generator and the Python client both use the command name
`ikigai-layers`. If both are installed, use an explicit path to the intended executable
(or separate environments); the `grants`, `onboard setup` and `descriptor` commands here
belong to the Rust binary.

### Reading the configuration

Every file the host reads is also a resource under `urn:layers:` (ledger #4307, the first
step of [layers changed at runtime](docs/design/runtime-layers.md)). Each is read from the
files on every request, so it answers what is on disk now, and only a manifest and its mounts
are written (see "Changing a mount while the host runs" below):

| resource | what it answers |
| --- | --- |
| `urn:layers:layer` | one `layer` line per definition: `layer <resource> model=<model> kind=<kind or none> mounted-by=<collabs or none>` |
| `urn:layers:layer:name:{layer}` | `layers/{layer}.toml`, byte for byte (`application/toml`), or its keys as JSON |
| `urn:layers:shape`, `…:context`, `…:scheme` | one line per document a definition names: `shape <resource> file=<file> layers=<layers>` |
| `urn:layers:shape:name:{name}` (and `context`, `scheme`) | the document, byte for byte; `{name}` is its file name less `.shapes.ttl`, `.context.jsonld` or `.scheme.ttl` (the whole file name when it has none) |
| `urn:layers:collab` | one `collab <resource> mounts=<layers>` line per manifest, each followed by one `mount <resource>` line per mount |
| `urn:layers:collab:name:{collab}` | `collabs/{collab}.toml`, byte for byte, or its keys as JSON |
| `urn:layers:collab:name:{collab}:mount:layer:{layer}` | that one `[[mount]]` table, as TOML or JSON |
| `urn:layers:participant` | the participants graph, the same Turtle as `urn:layers:participants`; as text one `participant <iri>` line each |
| `urn:layers:participant:name:{name}` | Source: that participant's statements (the `Exists` above stays the controller's) |
| `urn:layers:enrollment` | one `enrollment <fingerprint> participant=<iri>` line per certificate `enrollment.toml` enrolls |
| `urn:layers:enrollment:fingerprint:{fingerprint}` | that one line, or `{"fingerprint", "resource", "participant"}` |
| `urn:layers:grant`, `urn:layers:client` | what `grants.json` and `clients.json` would hold, derived now; never written by reading |
| `urn:layers:revision` | `revision <64 hex>`: a SHA-256 over the files the configuration reads |

Every set and atom also answers `as=application/json`. The revision digests, in this order,
`layers.toml`, every `layers/*.toml`, the documents they name, `participants.ttl`, every
`collabs/*.toml`, `enrollment.toml` and `entitlements.toml`, each by path, presence, length
and bytes: it changes when any of them changes, appears or goes, and not otherwise.

Every one declares `urn:cap:layers:admin:read`, which reads the configuration and no layer's
entries. **No manifest grants it**: a manifest naming an administrative capability, as a verb
(`"urn:cap:layers:admin:read"`, `"admin:read"`) or as an `admin` key, is refused and nothing is
written. The operator names who administers in `layers.toml`:

```toml
# layers.toml
[admin]
read = ["brian"]   # participants, as a manifest names them
```

and `ikigai-layers grants` adds the capability to exactly those grants, one line each:

```text
admin brian: gains urn:cap:layers:admin:read, administering this host's configuration ([admin])
```

`grants` refuses, naming the entry and writing nothing, a key other than `read` and `collab`,
a name that is no participant in `participants.ttl`, a joined identity, and a `collab` entry
naming a collaboration that does not exist.

### Changing a mount while the host runs

A collaboration's manifest and its mounts are also written while the host runs (ledger
#4309). Each write needs `urn:cap:layers:admin:collab:name:{collab}` for that one
collaboration. The operator gives it in `layers.toml`, and no manifest can grant it:

```toml
# layers.toml
[admin]
read = ["alice"]
collab = { "alice-team" = ["alice"] }   # urn:cap:layers:admin:collab:name:alice-team
```

**What a holder can give.** The capability by itself is no part in any layer: it reads no
entry and says nothing. But a holder writes the collaboration's mounts, so a holder can give
any participant on the host's roster (`participants.ttl`), the holder included, any verb on
any layer the collaboration may mount, except `say` on a feed, which only its `publishers`
can hold. Those layers are:

- the layers the collaboration mounts now;
- the layers whose `shared` list names the collaboration;
- any layer with no `shared` list that no collaboration mounts at that moment, together with
  everything already stored in it.

Give the capability only to someone you would let make those grants.

| resource | verb | what it writes |
| --- | --- | --- |
| `urn:layers:collab:name:{collab}` | Sink | the whole manifest, as TOML or JSON with the same keys |
| `urn:layers:collab:name:{collab}:mount:layer:{layer}` | Sink | that layer's `[[mount]]` table, replaced or added; the body is the table as the read answers it |
| `urn:layers:collab:name:{collab}:mount:layer:{layer}` | Delete | removes that mount; a mount that is not there is NotFound |

Every write names the revision it read as `if=` (read `urn:layers:revision` first). It goes
through the same staged check as `Host::apply_change`, so a refusal is the host's own
sentence:

- a stale revision is a Conflict: read the revision again;
- another writer holding the configuration is Unavailable: trying again is safe;
- a body the check refuses is an invalid argument: for example a layer a second collaboration
  would mount without `shared`, a verb that does not exist, or a name that is no participant;
- a missing capability is denied;
- a failure of the host itself, such as a read-only `collabs/` directory or a manifest that is
  a symbolic link, is an endpoint error. It is not the body's fault.

A refusal can name layers, participants and the configuration directory's path, so a holder
learns which of them exist. `check=true` runs every step but the writing, so it does not show
whether the files can be written. A mount write keeps the rest of the file as it was: comments,
order, line ends, a byte order mark and the other mounts. Two things it does not keep: a file
that mixes line ends is written with LF, and comments inside an inline `mount = [ … ]` are lost
when it becomes `[[mount]]` tables. A collaboration is not created here: nobody can hold the capability for one that does
not exist yet, so the operator writes its first manifest.

```console
$ ikigai -c 'source urn:layers:revision'
revision 9f46…
$ printf 'alice = ["read", "feed", "say"]\nbob = ["read"]\n' \
    | ikigai -c 'sink urn:layers:collab:name:alice-team:mount:layer:notes if=9f46…'
changed urn:layers:collab:name:alice-team:mount:layer:notes
grant bob added=none removed=urn:cap:layer:feed:notes,urn:cap:layer:say:notes
revision 41c0…
$ ikigai -c 'delete urn:layers:collab:name:alice-team:mount:layer:notes if=41c0…'
changed urn:layers:collab:name:alice-team:mount:layer:notes
grant alice added=none removed=urn:cap:layer:feed:notes,urn:cap:layer:read:notes,urn:cap:layer:say:notes
grant bob added=none removed=urn:cap:layer:read:notes
revision 7d2e…
$ cat alice-team.toml | ikigai -c 'sink urn:layers:collab:name:alice-team if=7d2e… check=true'
changed urn:layers:collab:name:alice-team
revision 7d2e…
check passed; nothing written
```

The answer is one line per resource (`changed` or `unchanged`), one `grant` line per grant
that changed with the capabilities added and removed, the `revision` line, and a `restart`
line only when the door must be restarted; `as=application/json` gives the same facts.
`grants.json` and `clients.json` are written at each change. A write that changes nothing
writes nothing, not even `grants.json`, so it leaves a damaged `grants.json` as it is:
`ikigai-layers grants` repairs it.

What an operator must also know:

- **Editing `[admin] collab` is a hand edit**, like any edit of the files. The running host
  then refuses every write until it is reopened.
- **A mount that takes a right away does not reach a connection that is already open** until
  that connection ends: the door checks the grant it minted when the connection opened.
  Close the participant's connections to make a removal take effect at once (ledger #4312).
- **Someone removed from `[admin] collab` keeps the right** on a connection that stays open,
  in the same way (ledger #4312).
- **Nothing records who made a write yet** (ledger #4311).

### Storing a checked change from the host library

A trusted caller can use `host.apply_change(&revision, &writes).await` with a slice of
`(relative file name, complete text)` pairs. Read the revision with `config::revision`.
The host checks the staged batch as it would at open and derives both enrollment files.
The result gives the new revision and `restart_needed` for a layer or document change.
`host.change(&revision, &writes, check_only)` is the same path, reporting the files and grants
that changed; with `check_only` it stops before writing. A batch that changes no file writes
nothing. Its error carries a `ChangeKind` set where the refusal is raised: `Stale`, `Busy`,
`Refused` (the check refused the batch) or `Host` (the host's own files, links, permissions or
journal). Only the manifest and mount resources above write through it so far. If a hand edit intervenes, reload the host or undo
the named edits before retrying.

Reserve `.change/` in the configuration directory for the host. At open, the host discards
a stage without a published manifest and finishes a published change before loading any
layers. After an I/O error during installation, reopen the host and read the revision again.
Use regular files and directories for configuration and the journal. The host refuses
symbolic links there.

## Onboarding a node by itself

Two layers, both configuration (the example pair is [`onboard/`](onboard/), with its
`[onboard]` table and a manifest), let a node with a brand-new certificate ask to join and be
let in on a signed decision, with no file copied by hand (ledger #2009):

- **A lobby** is a channel marked `lobby = true`. A door may admit a certificate nobody
  enrolled to `say` on it and nothing else: `Host::lobby_capability(host, fingerprint)` is the
  capability to mint for it, under the principal `urn:iki:host:{host}:client:{fingerprint}`.
  Every lobby is held to 16 KiB an entry, 5 says an hour from one certificate and 30 from
  everyone together. Either hourly limit returns `Error::RetryAfter` naming the bound.
  A QUIC client receives typed `RetryAfter` with the delay in milliseconds on wire version 9;
  versions 7 and 8 receive an endpoint error whose text begins `retry after N ms`. Wait at
  least that long before retrying. The shared limit rounds its reopening instant up to a whole
  minute of the kernel clock, revealing the minute it lifts but nothing finer. The ikigai-web
  HTTP routes answer 429 with a `Retry-After` header in whole seconds; the layers HTTPS front
  in ikigai-cli answers 429 with seconds in the JSON body as `retry_after`. The lobby admits an
  `onb:EnrollmentRequest` about `<urn:iki:onboard:request:{fingerprint}>` (or
  `<urn:layer:new>`), and the host checks it beyond them: the posted certificate's leaf DER
  must hash to `onb:fingerprint`, which must be the poster's own and the one in the subject.
- **A grants layer** is a channel only `onboard.controller` says on (the host refuses a
  manifest that grants anyone else `say` there, and any other author). Its entries are
  `onb:Entitlement`s signed with [ikigai-sign](https://crates.io/crates/ikigai-sign) under the
  controller's key over `onboard::signing_bytes`. The host verifies each new one against
  `onboard.controller_key` and applies what verifies: the participant into `participants.ttl`,
  its grants into `entitlements.toml` (which the grants generator reads beside the manifests),
  `grants.json` and `clients.json` regenerated, and the certificate, taken from the lobby
  request the entitlement names, into `onboard.trust_dir` as `{fingerprint}.crt`. An applied
  entitlement also grants `read` on the grants layer, so the node reads its own. A newer one
  for the same fingerprint must `ik:supersedes` the current one (so a replay changes nothing),
  and one with no `onb:layerGrant` revokes. A participant is one certificate's: an entitlement
  naming a participant another certificate already holds, through `enrollment.toml` or an
  earlier entitlement (expired ones included, until revoked), is refused with
  ``onb:principal <participant> is already held by certificate <fingerprint>, enrolled by hand
  in enrollment.toml: invite this node under another name, or take that certificate out of
  enrollment.toml first`` or ``…, entitled by <entry>: invite this node under another name, or
  revoke that entitlement first``. An entitled node's grant comes from its entitlement alone,
  so an entitlement naming a participant any manifest grants, whether or not a certificate
  holds it yet, is refused with ``onb:principal <participant> is granted by manifest `<name>`,
  and an entitled node's grant comes from its entitlement alone: invite this node under another
  name, or take that participant out of that manifest first``. That is checked each time the
  host applies, so a manifest line added for an entitled participant takes its entitlement out
  of force. One naming `onboard.controller` is always refused: ``onb:principal <participant> is
  onboard.controller, which an entitlement never names: invite this node under another name``.
  Moving a certificate to a new participant supersedes its own
  entitlement; giving a participant a new certificate is a revocation, then a new entitlement.
- **`urn:layer:onboard:status`** (readable under `urn:cap:layer:say:{grants}`, the
  controller's) says what was seen, applied, superseded, expired and refused, and why, and
  whether the door must be restarted (`onboard.trust_reload = "start"`; cli's door reads its
  trust list at every handshake, so by default nothing is restarted).

#### Asking whether a node name is in use

The controller checks a node's name when it invites it, before the host's apply refuses it.
It cannot read the whole roster (`urn:layers:participants` is the operator's) and reads only
its own collaborations' participants, so a name that only another collaboration grants would
be caught at apply time alone. **`urn:layers:participant:name:{name}`** answers that one
question for the controller (ledger #3316): an `Exists` on it answers `true` or `false`
(`as=application/json`: `{"name", "inUse"}`), one name at a time, naming no collaboration and
listing nothing.

A name is in use exactly when the host would refuse an entitlement naming
`urn:collab:participant:{name}` for a certificate that holds nothing yet: it is
`onboard.controller`, a manifest grants it anything, `enrollment.toml` enrolls a certificate
for it, or a current entitlement holds it (in force or expired). A revocation frees it, and so
does nothing else: a name `participants.ttl` lists and nothing grants is free, since the host
never removes an entitled participant from that file. The question is bound only on a host with
`[onboard]`, readable under `urn:cap:layer:say:{grants}`, which the host holds to the controller
alone, so no generated grant changes and no other participant is offered it; a request naming
any other principal is refused even with that token. Any verb but
`Exists` is refused, and so is a `{name}` that is not a participant short name (lowercase
`[a-z0-9-]`, at most 48 characters).

```text
Exists urn:layers:participant:name:brian-gonk      -> true
Exists urn:layers:participant:name:brian-gonk-2    -> false
```

With ikigai-cli at or after the release carrying
[f1d2124](https://github.com/ikigai-rs/ikigai-cli/commit/f1d2124b6eff40512aed346fd2a8ffa3ef917771),
a QUIC door with a lobby admits a stranger's unlisted, in-window client certificate with
`say` on the lobbies only. A door without a lobby still refuses it.

### Setting a host up for it, in one command

```text
ikigai-gonk onboard init --yes | ikigai-layers onboard setup <config dir> \
    --door-dir <the door's quic cert dir> --door-name <the door's --name> --controller-key -
```

`onboard setup` is the layer host's half of gonk's `onboard init` (ledger #2125), and nothing
in it is edited by hand:

- the lobby and grants layers and the `onboard` manifest are written from the copies in
  [`onboard/`](onboard/), embedded in the binary; the manifest names the controller. A file
  already there that differs is kept, and the output says where it differs;
- the `[onboard]` table is appended to `layers.toml`, with a backup beside it
  (`layers.toml.{unix seconds}.bak`), and the controller's public key is written beside it as
  `controller.pub.pem`. The key is a PEM file, or `-` for stdin, and the whole output of
  `ikigai-gonk onboard init` may be piped in: its PEM and its `controller = "…"` line are read
  from it (`--controller <participant>` names the controller otherwise). A table already there
  is never rewritten; it is compared, and every difference is reported;
- `trust_dir` is the door's own `clients/`, derived from `--door-dir`, which must be a door's
  QUIC certificate directory (it holds `server.crt` and `server.key`), or setup refuses. There
  is no default: a wrong trust directory leaves an approved node in the lobby with no error;
- `--door-name` is refused when the lobby would refuse every stranger at such a door (the rule
  of `onboard::lobby_principal`: lowercase `[a-z0-9-]`, at most 48 characters);
- `grants.json` and `clients.json` are regenerated by what `ikigai-layers grants` runs.

Every write is made first in a staged copy of the configuration and loaded with the host's own
checks, so a refusal writes nothing. The output says whether the door must restart: new layers
and a new `[onboard]` table are read when the host opens, while manifests, the enrollment pair
and (with `trust_reload = "live"`) the trust directory are read live. A rerun with everything in
place writes nothing and says so.

`--check` (with `--door-dir` and `--door-name`) is read-only, and exits non-zero on each way a
node would be left in the lobby: no lobby layer, no `[onboard]` table or one that does not load
(a missing or unreadable controller key among them), a `trust_dir` that is not the door's
`clients/`, a directory that is not a door's, a bad door name, a `grants.json`/`clients.json`
pair the manifests do not derive, and a manifest granting `say` on the grants layer to anyone
but the controller. Setup runs the same check after it writes.

## Public layers and joining

A feed that says `public = true` may be read by a certificate nobody enrolled, and a **join
lobby** lets one ask to, with no person deciding (ledger #3290):

```toml
# layers/join.toml   ->  urn:layer:join   (the example is onboard/layers/join.toml)
model   = "channel"
shapes  = "join.shapes.ttl"             # admit one class, onb:JoinRequest
context = "join.context.jsonld"
lobby   = true
join    = "public"

# layers.toml
[join]
host_key        = "/run/credentials/layers/join.pem"  # required: `openssl genpkey -algorithm ed25519`
join_idle_days  = 90     # a joined identity lapses after this long without a read
per_certificate = 5      # requests an hour from one certificate
per_address     = 20     # requests an hour from one source address, where the door says it
ipv6_prefix     = 64     # how many leading bits of an IPv6 address count as one address
per_hour        = 120    # requests an hour from everyone together
max_joined      = 10000  # live joined identities
count_readers   = ["brian"] # optional: participants who may read the join count
```

Only a feed may be public (a plain channel saying `public` is refused), and a host has one join
lobby. A stranger's request, said with the capability `Host::lobby_capability` mints for it:

```turtle
@prefix onb: <https://ikigai-rs.dev/ns/onboard#> .
<urn:iki:onboard:join:{fingerprint}> a onb:JoinRequest ;   # or <urn:layer:new>
    onb:certificate "-----BEGIN CERTIFICATE-----…" ;
    onb:fingerprint "{lowercase hex SHA-256 of the leaf DER}" ;
    onb:layer <urn:layer:releases> .
```

The host checks that the poster holds the certificate (the fingerprint in its principal equals
the request's, and the posted PEM hashes to it) and that every `onb:layer` is public. **Anything
else refuses the whole request**, naming the layer, in the same words whether that layer is
private or absent, so a refusal never says which private layers exist. Otherwise it signs an
`onb:Entitlement` with `join.host_key` and answers the request synchronously, since the joiner
cannot read the lobby; `as=application/json` carries these members:

```json
{ "granted": ["urn:cap:layer:feed:releases", "urn:cap:layer:read:releases"],
  "entitlement": "urn:iki:host:edge:entitlement:01…", "principal": "urn:iki:host:edge:client:ab…",
  "expires": "2027-02-06T00:00:00Z", "layers": ["urn:layer:releases"],
  "@id": "urn:layer:join:entry:01…" }
```

The grant is live on the joiner's next connection, under the principal
`urn:iki:host:{door}:client:{fingerprint}` and never a participant's name. A door that mints
through `Host::lobby_capability` needs no change: for a joined certificate it now answers `read`
and `feed` on the joined layers and nothing else. `Host::door_capability` does the same and
also takes the connection's address, which the per-address limit counts.

**The guards.** The three rates are persisted, sealed at rest in `<state>/.join-limits.age`; they
count every request, and a request refused for a private layer counts too. A restart keeps the
per-certificate and global counts and begins the per-address count again (below).
`per_address` counts an IPv4 address, or an IPv6 address's first `ipv6_prefix` bits: a /64 by
default, the block one host commonly holds, so stepping through its addresses earns no new
count, and everyone behind one /64 shares one. Set 1 to 128, where 128 counts each full address.
A port is never counted, and an IPv4-mapped IPv6 address counts as its IPv4 address. A source
that is not an IP address is counted as the door gave it.

When any hourly limit is full, the lobby returns `Error::RetryAfter` with the wait until
all three limits allow the request again. The address count can clear sooner when the key
rotates. A QUIC client receives typed `RetryAfter` with the delay in milliseconds on wire
version 9; versions 7 and 8 receive an endpoint error whose text begins `retry after N ms`.
Wait at least that long before retrying. To protect other participants' request times, the host
rounds each shared limit's reopening instant up to a whole minute of the kernel clock: a caller
can learn the minute it lifts, but nothing finer. The ikigai-web HTTP routes answer **429 Too
Many Requests** with a `Retry-After` header in whole seconds, rounded up to at least one second.
The layers HTTPS front in ikigai-cli answers 429 with seconds in the JSON body as `retry_after`.
Clients that retry only on 503 need to handle 429 too. A rate-limited request consumes no slot.

`max_joined` caps the live set. A fingerprint in `deny.txt` (in the config home, one
sha256 per line, `#` starts a comment) is refused at join, gets no capability at a connection,
and is refused on a connection it already holds; a list that does not read stops joins and
says which line. An identity lapses after `join_idle_days` without a read: its certificate
leaves the trust set, a read on a connection already open is refused, and it may join again.
`onb:expires` says when it lapses if it is never read; a read on a later day moves that later
on the host's record. Both checks run on every request a certificate's own name makes: the
host marks every answer to such a name uncacheable, so a cache hit never skips the deny
list, and every read counts toward the idle limit (the record is written at most once a day).
Taking `public = true` off a layer (or removing the layer) revokes, at the host's next open,
every identity that joined for it: its record and certificate go, and it may join again for
what is still public.

**What is kept.** No source address, in any file, log line or error. The host counts an
address by `HMAC-SHA256(key, address)`, where `address` is what the limit counts (the IPv4
address or the IPv6 prefix, with no port) and `key` is 32 random bytes held only in memory,
never written, and replaced at the first connection or request an hour or more after it was
drawn. For each request of the last hour, `.join-limits.age` holds its time, its certificate's
fingerprint and that hash; an entry stops counting after an hour and leaves the file at the
next counted request.

A hash matches only others made under its own key, so once the key is replaced nothing links
it to an address. The host forgets the replaced key's hashes then: a request's from memory at
once and from the file at the next counted request or open. A connection still waiting to ask
is carried to the new key as the keyed hash of its old one, so connections from one address
still count together, and it is forgotten at the replacement after that. One address can spend
`per_address` once on each side of a replacement, and once more on connections carried over
it. A restart starts a fresh key, which costs at most one hour of per-address counting.

A request is counted by the address its connection came from, so a request on a connection the
host no longer remembers is refused, and the stranger reconnects and asks again. The host
remembers 4096 connections waiting to ask, forgetting the oldest when full, and 256 of them
from one address, never forgetting an address's earlier ones for a later one: many
connections from one address cannot push out its own or anyone else's.

For each joined identity, its record holds when it joined and only the day of its last read:
`last_read` is the UTC midnight that began that day, written at most once a day, at that day's
first read. A record from an earlier version is rounded down and rewritten at open. The file's
own modification time, which the file system sets, still shows when that write happened.

Expiry counts from that midnight, so an identity read on a later day than its join lapses
`join_idle_days` after the start of that day, up to one day sooner than counting from the read
itself: with `join_idle_days = 1`, a last read at 23:59 UTC lapses at the midnight one minute
later. An identity not read after its join day lapses exactly when `onb:expires` says.

**Where it lives.** `<config>/joined/`, which only the host writes: `identities/{fp}.json`
(the record), `identities/{fp}.ttl` (the signed entitlement), `clients/{fp}.crt` (the trust set)
and a `grants.json` and `clients.json` in the form the door reads. It sits beside
`participants.ttl`, `grants.json` and `clients.json` and never inside them, so an apply from git
leaves it alone; when your apply deletes unknown files, exclude `joined/`.

A joined identity holds read and feed on public layers and nothing else, so a `say` anywhere
is refused and `urn:layers:me` (which needs a collaboration token it does not hold) is refused
too: it lists no collaboration for it.

### Counting joined readers

`urn:layers:join:count` answers the operator three numbers, and nothing else, as labeled lines
of `text/plain` or, with `as=application/json`, as JSON (ledger #3309):

```text
joined 12
read-in-7-days fewer than 5
read-in-30-days 8
```

`joined` is the live identities, the same set `max_joined` caps: a certificate on the deny list
is counted until its record lapses. `read-in-7-days` and `read-in-30-days` are those whose
record says a read in the last 7 or 30 UTC days, today among them. A record keeps one day for a
read and a join, so a join counts as a read on its day. **A count under 5, zero included, is
reported as `fewer than 5`**, so a count of one never singles anyone out. The answer carries no
fingerprint, no per-identity row and no address, and reading it writes nothing.

The numbers are **upper bounds on people**, since one person may hold several certificates.
**Collaborators' enrolled identities are not counted**, since their reads are not recorded.

It declares `urn:cap:layers:read:join-count`. A joined identity never holds it, and a
generated grant holds it only when the operator names that participant (ledger #3670):

```toml
# layers.toml
[join]
host_key      = "/run/credentials/layers/join.pem"
count_readers = ["brian", "hub"]   # participants, as a manifest names them
```

Then `ikigai-layers grants` adds `urn:cap:layers:read:join-count` to exactly those participants'
grants (a participant no manifest grants anything gets a grant holding it alone), and
`--check` shows which, one line each:

```text
count-reader brian: gains urn:cap:layers:read:join-count, the join count's three aggregate numbers (join.count_readers)
```

Every other reader and collaborator is refused it, so the feeds carry no reader counts. Naming
someone changes who may ask, never what is answered: still the three aggregate numbers above,
never a row per identity. `grants` refuses, naming the entry and writing nothing, a name that is
no participant in `participants.ttl`, a joined identity (a certificate with a record in
`joined/identities/`), and `count_readers` on a host where no layer says `join = "public"`.
Without the key nobody holds it. Add it by hand to `grants.json` and the next `grants`
overwrites it, so name the participant here instead. A host with no `[join]` table does not
bind the count.

### The door descriptor

```text
ikigai-layers descriptor <config dir> --door quic://host:port --door-dir <dir> --out <dir>
```

writes `layers.json` and `server.crt` into `--out`, for the deployment to publish at
`https://<host>/.well-known/ikigai/layers.json`. `url` is relative to the descriptor; `label`
is present for a layer whose definition has one:

```json
{ "door": "quic://host:port",
  "server_cert": { "url": "server.crt", "sha256": "<64 hex>" },
  "join": "urn:layer:join:say",
  "public_layers": [ { "name": "releases", "type": "ik:Feed", "read_only": true, "label": "Releases" } ] }
```

## Writing an entry

```text
$ cat note.ttl
@prefix ik: <https://ikigai-rs.dev/ns#> .
<urn:layer:new> a ik:Message ; ik:body "The tuplespace arc is next." .

$ cat note.ttl | ikigai -c 'sink urn:layer:talk:say'
urn:layer:talk:entry:01m4hhr0z80000000000001
```

Turtle or JSON-LD, about `<urn:layer:new>` (or one blank node); JSON-LD or Turtle nested more
than 64 levels deep, and JSON-LD whose context has terms that lead to one another more than 64
deep, are refused before they are parsed. So is a write that comes to more than 512 times the
layer's `entry_max` once parsed, every name counted in full (at least 8 MiB and at most 32 MiB):
shorten the IRIs its prefixes or terms stand for, or send smaller entries. JSON-LD is counted from
its text and counted high, which matters in two cases. A `@context` of its own that a term or a
type has counts again for each value it applies to, about 2 to 3 KiB for each of its terms, so one
of 12 terms reaches 8 MiB at about 200 values: define those terms in the entry's own `@context`
instead. And on a layer with a large `entry_max`, 512 KiB, JSON-LD of many short values is refused
from about 115 KB, depending on its context (short tags from about 130 KB when a term has a
language map, readings such as `12.34` from about 190 KB, numbers of one digit from about 65 KB).
Or send either as Turtle, which is counted as it is read, or as several entries.

A write is also refused when it would be STORED as more than 8 times the layer's `entry_max`
(never less than 64 KiB), with or without an entries budget: the host escapes literals and
writes in full every name it has no prefix for. A body of control characters grows about 6
times, and ordinary entries about 1 to 4 times. The refusal names both sizes. These maximums hold
for new writes, by `say` and `out` alike; stored entries are not held to them.

A host admits **one write at a time**, on whichever of its layers, from before its content is
parsed until it is stored, so the memory writes need is what one needs. Writes are served in the
order they arrive. Reads, takes and settles do not wait for them.

What is stored:

```turtle
<urn:layer:talk:entry:01m4hhr0z80000000000001> a ik:Message ;
    ik:body "The tuplespace arc is next." ;
    prov:wasAttributedTo <urn:collab:participant:brian> ;
    dcterms:created "2026-10-10T00:00:01.000Z"^^xsd:dateTime ;
    ik:seq 1 .
```

And a follower that was waiting on `source urn:layer:talk:feed after=0 wait=50` wakes with

```text
1 2026-10-10T00:00:01.000Z say urn:layer:talk:entry:01m4hhr0z80000000000001 urn:collab:participant:brian
```

**A say sent again under a token is one entry** (ledger #4060). A writer that does not know
whether its `say` landed (a timeout, a dropped connection) sends it again with the same
`idempotency-key=`, a token of its own (ASCII letters, digits and `-._~:`, at most 256):

```text
$ cat note.ttl | ikigai -c 'sink urn:layer:talk:say idempotency-key=note-7f3a'
urn:layer:talk:entry:01m4hhr0z80000000000001
```

The repeat stores nothing and logs nothing, and answers the first answer byte for byte, with
no marker saying it is a repeat. The token is the author's own on this layer's `say`: another
participant, or another layer, may use the same one. The same token with a different say
(other content, or another `as=`) is refused: ``invalid argument `idempotency-key`:
`note-7f3a` was used for a different request``. Only a stored entry is remembered: a say that
was refused stored nothing, so its token stays free. A repeat that arrives while the first is
being written waits for it under the layer's write lock and answers what it answered. The
contract declares this (`resend_safe_with_key("idempotency-key")`), so a retrying overlay such
as `ikigai-throttle`'s `Retry` resends a `say` that carries the token, and no other.

A token is remembered for the layer's `resend_window` (at least, and by default, `"1d"`;
written as a `lease_max` is), published as `ik:resendWindow`; after it, the token is a new
say. The record is stored in the entry's own sealed file, so the entry and its record are one
write: there is never one without the other, and a restart keeps both. No read answers it. A
join lobby takes no token: it answers a request with what it granted.

A feed event's `kind` names the operation (`say`, `out`, `taken` or `sweep`), not the
entry's `rdf:type`. Both the plain and JSON faces omit entry types. A client showing a
new entry's types must read that entry's IRI, costing one entry read per uncached event.
A `sweep` event describes a retention batch and names the layer, rather than an entry.

**A feed has an epoch**: the door's name for its feed's incarnation (ledger #4114). A
sequence number says where a follower is in a feed, not in which one: a door restored from a
backup numbers again the events written after the backup, and a host over a fresh state
directory numbers its own from 1, so a cursor at or below the head would be answered events
the follower never saw at numbers it already had. Both feeds' JSON faces carry `"epoch"` beside
`last` (or `cursor`), and a follower names it back:

```text
source urn:layer:talk:feed after=12 epoch=5f0c9e3a1b2d4c6e8f0a1b2c3d4e5f60 wait=50
```

A cursor from another epoch is refused as `conflict`, as one past the head is: ``the cursor on
layer `talk` is from feed epoch …, and this host's feed is epoch …: this host's feed is not the
one the cursor came from (restored, or another host); resynchronize from 0 with epoch=…``. A
read that names no `epoch=` is checked against the head alone, as before. The epoch is one for
the whole host, minted the first time a host opens its state directory, kept at
`<state>/feed.epoch` and across restarts. `{epoch}:{seq}` is stable to carry outside: a
CloudEvent's `ikepoch` and `ikseq`, or a server-sent event's `id`. A restore names a new one
([Hosting it](#hosting-it)).

## Offering and taking work

A tuple is one subject that its dropper names, under the layer's own IRI and never used
there before:

```text
$ cat offer.ttl
@prefix ik: <https://ikigai-rs.dev/ns#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
<urn:layer:tasks-bobby:offer:01m4hhr0z8> a ik:Offer ;
    dcterms:title "Layer vocabulary" ; ik:brief "Add the layer terms." ;
    ik:repository <https://github.com/ikigai-rs/ikigai-core> .

$ cat offer.ttl | ikigai -c 'sink urn:layer:tasks-bobby:tuples'
urn:layer:tasks-bobby:offer:01m4hhr0z8
```

The host stamps who dropped it, when and its feed position into the tuple, as for an
entry. Sending the same tuple again (a retry after a lost reply) is one record, answered
the same way; anything else under a used name is a Conflict.

Taking it is the claim:

```text
$ ikigai -c 'delete urn:layer:tasks-bobby:tuples urn:layer:tasks-bobby:offer:01m4hhr0z8'
```

answers the tuple, and a second taker is refused with a Conflict that names the first.
Before the reply, the host commits a receipt: the take as a `prov:Activity` that
`prov:used` the offer, `prov:wasAssociatedWith` the taker, ended at a time, numbered in the
feed, with the tuple as taken. A taker that lost its reply reads
`source urn:layer:tasks-bobby:tuples state=taken tuple=<offer>`.

A tuplespace may set `retain = "30d"` (a positive whole number of days). Without it,
receipts stay indefinitely. A sweep deletes receipts whose take time is strictly older than
`now - retain`, including the tuple each receipt holds. Pending tuples stay. Receipts remain
unchanged inside the window; after expiration, retries and reports cannot use that receipt.
The tuple's subject stays reserved, so an expired tuple cannot be submitted again.

A read never writes: from the instant a receipt expires, every read (the taken listing, the
tuple by its subject, the receipt by its IRI) computes it as expired and does not show it, and
nothing is stored or deleted. The expiry is recorded, with its `sweep` event, by the host's
sweep (when it opens, and as the deployment schedules it) or by the next write on the layer,
whichever runs first, under the layer's write lock. The event's time is the instant the batch's
last receipt expired (its take time plus the window, plus one millisecond), not the moment the
host noticed, and its `before` is that instant less the window. A write records every due
expiry and every due lease lapse first, each at its own instant and in that order, so the
feed's times never go backward.
For expiration while idle, the deployment schedules the sweep as it does for leases:
`Host::next_expiry()` answers when the next receipt expires, and the deployment sleeps until
then and calls `Host::sweep_retention(now)` with its clock (on a layer with both, it and
`Host::sweep_leases(now)` record the same things, lapses and expiries in time order). The feed
keeps its existing events and adds one `sweep` event per nonempty batch,
with the layer IRI, `by = urn:layers:retention` and aggregate fields only. Plain lines append
`count=N before=<UTC cutoff>`; JSON events add `"sweep": {"count": N, "before": "..."}`.
No receipt IDs, tuple subjects or contents are included in that aggregate. The aggregate is
synced before deletion, committing the batch; if deletion fails or the host stops, a retry or
restart finishes that batch without adding another event. Deletion does not remove copies
held by clients or backups.

### Leases: a take whose taker may die

A take is final by default: a taker that dies after taking strands the tuple. A tuplespace
used as a work queue sets `lease_max` (a positive whole number of seconds, minutes, hours or
days: `90s`, `15m`, `2h`, `1d`), and a taker then asks for a lease, at most that long:

```text
$ ikigai -c 'delete urn:layer:tasks-bobby:tuples urn:layer:tasks-bobby:offer:01m4hhr0z8 lease=10m'
```

Set `lease_required = true` alongside `lease_max` to make a lease mandatory. A take without
`lease=` is refused and leaves the tuple pending. By default `lease_required` is false, so a
take without a lease is still final, even when `lease_max` is set.

The take is the same, and its receipt also records `layers:attempt` (1 for a tuple's first
take) and `layers:leaseUntil`. Before the lease lapses its taker, and only its taker, settles
the receipt with a Sink on it:

```text
$ ikigai -c 'sink urn:layer:tasks-bobby:receipt:<id> settle=done result=urn:blake3:<hash>'
$ ikigai -c 'sink urn:layer:tasks-bobby:receipt:<id> settle=renew lease=10m'
```

`settle=done` makes the take final, with an optional `result=` IRI (at most the layer's
`entry_max` bytes, as every write is); the same `done` again is
answered as the one settle, and another result is a Conflict. `settle=renew lease=` extends
the lease from now, within `lease_max`. Reading the receipt then says `layers:leaseState`
(`held`, `done` or `lapsed`), the current `layers:leaseUntil` and any `layers:leaseResult`;
`rd state=taken` appends `attempt=N lease=<state> until=<time>` (and `result=<iri>`) to a
leased receipt's line, and `attempt` and `lease` to its JSON.

A lease that lapses unsettled returns the tuple to the space: the same tuple, under the same
subject and `ik:seq`, pending again for anyone to take, and the feed logs a `returned` event
with its subject, `by = urn:layers:lease`. The next take's receipt counts the attempt. After
the lapse, `done`, `renew` and a report on the offer from the late taker are each refused as
a Conflict, so a tuple keeps one result. The lapsed receipt stays (retention keeps it while
its tuple is pending again). A read never writes: from the lease's `until` on, every read
(the tuples, a receipt, the feed, the definition) computes the lease as lapsed, so the tuple
reads as pending and the receipt as `lapsed`, and nothing is stored. Until the lapse is
recorded, `rd state=taken` appends `recorded=no` to the receipt's line and its JSON `lease`
says `"recorded": false` (`true` once recorded). The lapse is recorded, with its `returned`
event, by `Host::sweep_leases(now)` or by the next write on the layer (`out`, `take`, a
settle), whichever runs first. If the tuple cannot be dropped back once its lapse is recorded
(the space refused the write), it still reads as pending, from its receipt, until a later sweep
or write drops it back. A write records every due lapse first, under the layer's write
lock and in `until` order, so a take of a tuple whose lease has passed succeeds, and every
`returned` comes before the write's own event. The event's time and the lapse's are the lease's
`until`, not the moment the host noticed.
A host opening records what lapsed while it was down, as it catches up on retention.

**A deployment schedules the sweep** (gonk's host, the edge, `ikigai serve`): the library owns
no timer, since wasm32 has none. `Host::next_lapse()` answers when the next lapse is due, the
earliest `until` of a held lease across every layer, or none. The deployment sleeps until then
with its own timer, calls `Host::sweep_leases(now)` with its clock, and asks again. A take or a
renew can make an earlier `until`; both bump `Host::notify()`, so the loop also wakes on that
signal and asks again (`Host::next_lapse` documents such a loop). A late or missed wake only
delays when the feed shows `returned`: what a reader or a taker sees is computed from `until`.
So a lapse is a scheduled expiry, not a write, and a read on a leased layer is cacheable until
it (ledger #4078): `rd`, `rd state=taken`, `rd tuple=` and a receipt read are kept until the
earliest `until` of a held lease the answer depends on, the layer's earliest for the pending
tuples (any held lease could bring its tuple back) and the receipt's own for a receipt. They
also hang from the tuples thread, which every `out` and take cuts, and from the IRI of each
receipt whose lease they depend on, which a settle cuts (the kernel cuts only a write's own
target): for the pending tuples that is every held lease, because a renew can make an
`until` earlier than the one the answer was kept until. An answer that shows a lapse not yet
recorded, or a tuple not yet back, is not kept, because its record comes with no cut. A layer with `retain` is not cached.
`rd match=` sees such a tuple too: its bytes are in its receipt, not in the space, so the
template is evaluated against the receipt's copy by intray's own matcher, in the same
evaluation as the stored tuples, within the same time budget and nesting bound, and a match
is listed pending in `rd`'s order (ledger #4081).
A lapse is stored before its tuple goes back, so a host that stops between the two drops the
tuple back when it next opens.

An entry is at most `entry_max` bytes (16 KiB by default), so a large input or result travels
as a content-addressed resource the tuple, or the `result=`, names.

Reports (`ik:Progress`, `ik:Release`, `ik:Handback` with `ik:evidence`) name the offer
with `ik:offer` and are addressed to its offerer with `ik:addressedTo`. The host admits a
report only from the participant whose take of that offer it holds a receipt for, in an
addressed layer only when it is addressed to that offer's offerer alone, and there only an
addressee can take it. The feed records `out`, `taken` and `returned`
events, with the tuple's subject and who did it.

## Feeds

A **feed layer** is a channel for announcements: `feed = true`, `publishers`, and a SKOS
`scheme` (see [Configuration](#configuration)). Its entries are written only by its
publishers and read by everyone holding its `read` grant.

- **Publishers only.** `say` from a principal not in `publishers` is refused (`Denied`, naming
  the layer as a feed), even under a grant holding `urn:cap:layer:say:{layer}`.
- **Membership is invisible.** A feed's definition is typed `ik:Feed` as well as `ik:Layer`
  and lists no `dcterms:isPartOf`; `urn:collab:{name}` and `urn:collab:{name}:participants`
  name only a feed's publishers, so no answer counts or names its readers.
- **One shared copy.** A door's kernel keys its cache by the caller's whole capability, so
  a feed's reads run in a kernel of the host's own, under the host's authority narrowed to
  `urn:cap:layer:read:{layer}` with no principal: one request has one cached answer for
  every reader, and the door checks each reader's own read token and answers from that copy
  without keeping one per reader. The reads hang from the say thread, and a publish cuts it
  and then computes the default `entries` page and the `graph`, so the first reader finds
  them cached. `Host::feed_computations(layer)` counts what was actually computed.
- **The scheme.** `urn:layer:{layer}:scheme` serves the `skos:ConceptScheme` as Turtle or
  JSON. An entry's `dcterms:subject` values must be concepts of that scheme, refused otherwise,
  naming the concept.
- **The graph.** `urn:layer:{layer}:graph` is the entries in
  [ikigai-feed](https://github.com/ikigai-rs/ikigai-linkeddata/tree/main/crates/ikigai-feed)'s
  RDF form (`rss:item`, `rss:title`, `content:encoded`, `dcterms:issued`, `dc:creator`,
  `dcterms:subject`, `dcterms:isPartOf <urn:layer:{layer}>`), unioned with the scheme, from one
  SPARQL CONSTRUCT kept as a file (`src/feeds/graph.rq`). An entry's title is its
  `dcterms:title` and its content its `ik:body`; `dcterms:issued` and `dc:creator` are the
  stamps the host wrote. Its JSON-LD face compacts without pruning scheme annotations.
- **Filtered entries.** `entries concept=<c>[,<c>...]` answers the entries whose
  `dcterms:subject/(skos:broader|^skos:narrower)*` reaches any given concept, from one
  SPARQL SELECT over the graph (`src/feeds/entries.rq`, property paths, no reasoner), keyed by the concepts and never
  by the caller. Both hierarchy directions are followed transitively; cycles terminate.
  Labels and `skos:exactMatch`/`skos:closeMatch` do not widen the filter. An unknown concept
  is `invalid-argument` naming it. Entries are ordered by their host-stamped sequence,
  oldest first. `after=<seq>` is exclusive; resume after the last entry received. All
  filters apply before `limit` (default 100, at most 1000), so a new publish between pages
  neither repeats nor skips an earlier entry. `last=N` answers the newest N that match
  instead, and the byte budget applies to every face, Atom included
  ([Reading the newest entries](#reading-the-newest-entries-and-the-byte-budget)). There is
  no `since` argument.
- **Atom.** `entries as=application/atom+xml`, with or without `concept=`, is an Atom 1.0
  document from the same SELECT through a stylesheet kept as a file (`src/feeds/atom.xsl`).
  If shapes allow several titles or bodies, Atom uses the SPARQL minimum of each, with
  one row per entry before paging. A missing body becomes empty text content.

- **RSS.** `graph as=application/rss+xml` answers RSS 2.0 with the newest 100 entries
  by host-stamped sequence, newest first. It omits the SKOS scheme, sequence numbers and
  page links (the host has no public base URL); the GUID identifies each entry. Bodies are
  escaped as plain text for RSS readers that render HTML.

A reader asks about a feed entry in its own Talk channel, not on the feed. Opening a
feed to a clean installation, and approving a join, are a door's concern: gonk's and the
Python client's, not this host's; `public = true` is only what the definition's JSON face
advertises.

## JSON faces

Every answer a participant reads also comes as JSON, so a participant with only an HTTP client
and a JSON parser can take part: no RDF parser is needed on its side. Each face is declared in
the resource's description (its `as` argument and outputs), so a door over QUIC, an HTTP
front, MCP and the action manifold all offer the same ones.

| answer | `as=` | body |
| --- | --- | --- |
| `entries`, `entry:{id}`, `graph:{slug}`, `latest` | `application/ld+json` | the entries, a graph (below) |
| `entry-metadata` | `application/ld+json` | an expanded `@graph` array in sequence order, with full predicate IRIs and typed values |
| `tuples` Source with `tuple=` or listing, `state=taken` too | `application/ld+json` | the tuples or receipts, a graph |
| `tuples` Delete (take) | `application/ld+json` | the tuple as taken, a graph |
| `receipt:{id}` | `application/ld+json` | the receipt, a graph |
| `tuples` Source listing | `application/json` | `{"layer", "tuples": [{"seq", "created", "subject", "dropper"}]}`, the text face's lines as objects; with `state=taken`, `{"layer", "receipts": [{"seq", "time", "subject", "taker", "receipt"}]}` |
| `say`, `tuples` Sink (out) | `application/json` | `{"@id": "<the IRI the write named>"}` |
| `urn:layer:{layer}` | `application/json` | `{"layer", "label", "model", "kind": key or null, "entry_max": bytes, "types": [...], "feed": bool, "public": bool}`, with `types` as compact terms (`"Layer"`, `"Feed"`); a feed's names no collaboration |
| `urn:layer:{layer}:scheme` (a feed) | `application/json` | `{"scheme": "<IRI>", "label", "concepts": [{"@id", "prefLabel", "notation", "broader": ["<IRI>"]}]}`, concepts by notation |
| `urn:layer:{layer}:graph` (a feed) | `application/ld+json` | the graph under the host's feed context (`src/feeds/graph.context.jsonld`), not the layer's egress context |
| `feed` | `application/json` | `{"layer", "epoch", "last", "events": [...]}`, the events as above |
| `urn:layers:feed` | `application/json` | `{"cursor", "epoch", "events": [...]}`, each event with its `layer` |
| `urn:layers:me`, `urn:collab:{name}` | `application/json` | as before |
| `urn:layers:join:count` | `application/json` | `{"joined", "readIn7Days", "readIn30Days"}`, each a number or, under 5, `"fewer than 5"` |

A face a resource does not offer is refused (`invalid-argument` on `as`), never answered in
another. One tuple (`tuple=`) is a graph, so it is refused as `application/json`, a list's
face. In the lists, `seq` is a JSON number, as in the feed.

A feed layer's `:graph` face preserves its scheme annotations, including properties outside
its context, under compact IRIs or full IRIs. The following egress rules apply to stored
entry and tuple faces.

**A graph** is the layer's egress context, PRUNED and compacted: the stored graph is
expanded, everything the context does not define is removed (a property, a type, a datatype;
a prefix is not a term), and the rest is compacted with that context. The host does this with
[ikigai-jsonld](https://crates.io/crates/ikigai-jsonld)'s prune, in a kernel of its own that
no door binds, so no participant can call the pruner. Its shape is fixed:

- one object with exactly two members: `@context` (the context it was compacted with) and
  `@graph`, an ARRAY of node objects in the answer's order (feed order for a list), so one
  node and many look the same, and none is an empty array;
- in each node, `@id` is the node's whole IRI, and `@type` a term of the context (a string
  for one type, an array for several); every other key is a term of the context, never a
  full IRI, and a property the context does not define is absent;
- a property with one value is that value, with several an array (a term defined with
  `"@container": "@set"` is always an array);
- an IRI value is a string when its term says `"@type": "@id"`, otherwise `{"@id": …}`;
- a typed literal whose term declares its datatype is its LEXICAL STRING: `"seq": "3"`,
  `"created": "2026-10-10T00:00:01.000Z"`, `"bytes": "aGVsbG8="` (base64 text). A datatype no
  term declares is removed with its value.

**The host's stamps always cross**, whatever the layer's context names: the host merges its
own terms into every layer's context for these faces.

| term | meaning | value |
| --- | --- | --- |
| `attributedTo` | `prov:wasAttributedTo`: who said or dropped it | the participant's IRI |
| `created` | `dcterms:created`: when, by the kernel clock | an `xsd:dateTime`, as a string |
| `seq` | `ik:seq`: its place in the layer's feed | an `xsd:integer`, as a string |
| `Activity` | `prov:Activity`: a receipt's type | |
| `used` | `prov:used`: the tuple a take removed | its IRI |
| `associatedWith` | `prov:wasAssociatedWith`: the taker | the participant's IRI |
| `endedAt` | `prov:endedAtTime`: when the take happened | an `xsd:dateTime`, as a string |

A receipt is a graph of two nodes: the `Activity` and the tuple as taken. A layer context may
define these terms only as the host does (the shipped contexts do, word for word); one that
defines one differently, maps one of these IRIs under another name (compaction would prefer
it), has a prefix that would shorten the IRIs the host names, or has a scoped `@context` (the
prune reads one set of terms) stops the host at open, naming the term.

```rust
use std::sync::Arc;
use futures::executor::block_on;
use ikigai_core::{ArgRef, Capability, Iri, Kernel, Request, SystemClock, Verb};
use serde_json::Value;

# let dir = std::env::temp_dir().join(format!("ikigai-layers-readme-json-{}", std::process::id()));
# let (config, state) = (dir.join("config"), dir.join("state"));
# let _ = std::fs::remove_dir_all(&dir);
# std::fs::create_dir_all(config.join("layers")).unwrap();
# std::fs::create_dir_all(config.join("collabs")).unwrap();
# let write = |path: &str, text: &str| std::fs::write(config.join(path), text).unwrap();
# let prefixes = [
#     "@prefix sh: <http://www.w3.org/ns/shacl#> .",
#     "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .",
#     "@prefix ik: <https://ikigai-rs.dev/ns#> .",
#     "@prefix prov: <http://www.w3.org/ns/prov#> .",
#     "@prefix dcterms: <http://purl.org/dc/terms/> .",
#     "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .",
# ].join("\n");
# let stamps = "[ sh:path prov:wasAttributedTo ; sh:nodeKind sh:IRI ] , \
#     [ sh:path dcterms:created ; sh:datatype xsd:dateTime ] , [ sh:path ik:seq ; sh:datatype xsd:integer ]";
# write("layers/msg.shapes.ttl", &format!("{prefixes}\n<urn:example:shape:message> a sh:NodeShape ; \
#     sh:targetClass ik:Message ; sh:closed true ; sh:ignoredProperties ( rdf:type ) ; sh:property \
#     [ sh:path ik:body ; sh:minCount 1 ; sh:datatype xsd:string ] , \
#     [ sh:path dcterms:subject ; sh:nodeKind sh:IRI ] , {stamps} ."));
# write("layers/tasks.shapes.ttl", &format!("{prefixes}\n<urn:example:shape:offer> a sh:NodeShape ; \
#     sh:targetClass ik:Offer ; sh:closed true ; sh:ignoredProperties ( rdf:type ) ; sh:property \
#     [ sh:path dcterms:title ; sh:minCount 1 ; sh:datatype xsd:string ] , {stamps} ."));
# write("layers/msg.context.jsonld",
#     r#"{ "@context": { "ik": "https://ikigai-rs.dev/ns#", "Message": "ik:Message", "body": "ik:body" } }"#);
# write("layers/tasks.context.jsonld", r#"{ "@context": { "ik": "https://ikigai-rs.dev/ns#",
#     "dcterms": "http://purl.org/dc/terms/", "Offer": "ik:Offer", "title": "dcterms:title" } }"#);
# write("layers/talk.toml", "model = \"channel\"\nshapes = \"msg.shapes.ttl\"\ncontext = \"msg.context.jsonld\"\n");
# write("layers/tasks.toml", "model = \"tuplespace\"\nshapes = \"tasks.shapes.ttl\"\ncontext = \"tasks.context.jsonld\"\n");
# write("participants.ttl", "<urn:collab:participant:brian> a <http://xmlns.com/foaf/0.1/Person> .\n");
# write("collabs/team.toml", "[[mount]]\nlayer = \"talk\"\nbrian = [\"read\", \"say\"]\n\n\
#     [[mount]]\nlayer = \"tasks\"\nbrian = [\"read\", \"out\", \"take\"]\n");
# write("state.key", age::secrecy::ExposeSecret::expose_secret(
#     &age::pq::Identity::generate().to_string()));
# #[cfg(unix)] {
#     use std::os::unix::fs::PermissionsExt;
#     std::fs::set_permissions(config.join("state.key"), std::fs::Permissions::from_mode(0o600)).unwrap();
#     std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o700)).unwrap();
# }
// The host's key: an age identity file (`age-keygen -o state.key`), whose path a deployment
// hands over. Every state file is sealed to it.
let key = ikigai_layers::StateKey::load(config.join("state.key")).expect("an age identity");
let host = ikigai_layers::Host::open(&config, &state, &key).expect("a configuration that checks");
let kernel = Kernel::new(Arc::new(ikigai_layers::space(&host))).with_clock(Arc::new(SystemClock));
// What a door mints for a participant holding these grants.
let brian = Capability::scoped([
    "urn:cap:layer:say:talk", "urn:cap:layer:read:talk",
    "urn:cap:layer:out:tasks", "urn:cap:layer:read:tasks", "urn:cap:layer:take:tasks",
].map(String::from))
.with_principal("urn:collab:participant:brian")
.unwrap();
let call = |verb: Verb, iri: &str, args: &[(&str, &str)]| -> Value {
    let mut request = Request::new(verb, Iri::parse(iri).unwrap());
    for (name, value) in args {
        request = request.with_arg(*name, ArgRef::Inline(value.as_bytes().to_vec()));
    }
    let answer = block_on(kernel.issue(request, &brian)).unwrap();
    serde_json::from_slice(&answer.bytes).unwrap()
};

// say, answered as JSON: the IRI the host named.
let note = "@prefix ik: <https://ikigai-rs.dev/ns#> .\n\
            <urn:layer:new> a ik:Message ; ik:body \"Next: JSON.\" ;\n\
            <http://purl.org/dc/terms/subject> <urn:example:topic> .";
let said = call(Verb::Sink, "urn:layer:talk:say", &[("content", note), ("as", "application/json")]);
let iri = said["@id"].as_str().unwrap().to_string();
assert!(iri.starts_with("urn:layer:talk:entry:"));

// The entries, as JSON-LD: always a top-level @graph array.
let doc = call(Verb::Source, "urn:layer:talk:entries", &[("as", "application/ld+json")]);
let entries = doc["@graph"].as_array().unwrap();
assert_eq!(entries.len(), 1);
let entry = &entries[0];
assert_eq!(entry["@id"], iri.as_str());
assert_eq!(entry["@type"], "Message");
assert_eq!(entry["body"], "Next: JSON.");
assert_eq!(entry["attributedTo"], "urn:collab:participant:brian");
assert_eq!(entry["seq"], "1"); // a lexical string, not a number
assert!(entry["created"].as_str().unwrap().ends_with('Z'));
// The context does not define dcterms:subject, so it did not cross.
assert!(entry.get("subject").is_none());
assert!(!doc.to_string().contains("urn:example:topic"));

// out, answered as JSON; rd's list as JSON; take as JSON-LD.
let offer = "@prefix ik: <https://ikigai-rs.dev/ns#> .\n\
             <urn:layer:tasks:offer:1> a ik:Offer ; <http://purl.org/dc/terms/title> \"JSON faces\" .";
let dropped = call(Verb::Sink, "urn:layer:tasks:tuples", &[("content", offer), ("as", "application/json")]);
assert_eq!(dropped["@id"], "urn:layer:tasks:offer:1");
let pending = call(Verb::Source, "urn:layer:tasks:tuples", &[("as", "application/json")]);
assert_eq!(pending["layer"], "tasks");
assert_eq!(pending["tuples"][0]["seq"], 1); // a list's seq is a number, as in the feed
assert_eq!(pending["tuples"][0]["subject"], "urn:layer:tasks:offer:1");
assert_eq!(pending["tuples"][0]["dropper"], "urn:collab:participant:brian");
assert!(pending["tuples"][0]["created"].is_string());
let taken = call(Verb::Delete, "urn:layer:tasks:tuples",
                 &[("tuple", "urn:layer:tasks:offer:1"), ("as", "application/ld+json")]);
assert_eq!(taken["@graph"][0]["title"], "JSON faces");

// A taker whose reply was lost reads the take back from its receipt: two nodes.
let receipt = call(Verb::Source, "urn:layer:tasks:tuples", &[
    ("state", "taken"), ("tuple", "urn:layer:tasks:offer:1"), ("as", "application/ld+json"),
]);
let nodes = receipt["@graph"].as_array().unwrap();
let activity = nodes.iter().find(|n| n["@type"] == "Activity").unwrap();
assert_eq!(activity["used"], "urn:layer:tasks:offer:1");
assert_eq!(activity["associatedWith"], "urn:collab:participant:brian");
assert_eq!(activity["seq"], "2");
assert!(activity["endedAt"].is_string());
assert!(nodes.iter().any(|n| n["@type"] == "Offer" && n["seq"] == "1"));
# drop(kernel);
# drop(host);
# std::fs::remove_dir_all(&dir).unwrap();
```

## A gateway between kernels

One kernel asks another to resolve a resource and gets the answer back, through layers, with
neither resolving into the other and neither adopting the other's wire, cache or security
model (ledger #1370). It is configuration: the example in [`gateway/`](gateway/) is two
kernels, `plasma` and `remote`, each asking the other.

- **An ask layer per asker** (`gateway-plasma`): a tuplespace, `addressed = true`. The layer
  is the read boundary (whoever holds `read` on a layer reads all of it), so an asker's
  requests and answers are seen by that asker and the resolvers serving it, and by no other
  asker. A resolver sees every request on the layers it serves: it is the server.
- **An event channel per resource owner** (`gateway-events-plasma`): only the owner holds
  `say`, so nobody can invalidate another kernel's resources; every kernel that may ask the
  owner reads it.
- **Closed shapes** ([`gateway.shapes.ttl`](gateway/layers/gateway.shapes.ttl),
  [`gateway-events.shapes.ttl`](gateway/layers/gateway-events.shapes.ttl)) and **egress
  contexts** with no `@vocab`. The terms are layer-local under `urn:layers:gateway:` (`gw:`)
  beside core's `ik:verb`, `ik:mediaType`, `ik:offer`, `ik:addressedTo` and `ik:seq`.

| tuple | name | carries |
| --- | --- | --- |
| `gw:Request` | `urn:layer:{layer}:request:{correlation}` | `gw:correlation`, `gw:resource` (an IRI), `ik:verb` (one of `Source`, `Sink`, `Exists`, `Delete`, `Meta`), any number of `gw:argument` (`name=value`, text; its term is `@set`, so in JSON it is always an array, and absent when there are none), at most one `ik:addressedTo` (the one resolver that may take it) |
| `gw:Reply` | `urn:layer:{layer}:reply:{correlation}` | `ik:offer` (the request), `ik:addressedTo` (the asker), `gw:correlation`, `ik:mediaType` (with parameters), `gw:bytes` (`xsd:base64Binary`) |
| `gw:Failure` | `urn:layer:{layer}:reply:{correlation}` | `ik:offer`, `ik:addressedTo`, `gw:correlation`, `gw:errorKind` (one of `unresolved`, `missing-argument`, `invalid-argument`, `endpoint`, `denied`, `not-found`, `conflict`, `timeout`, `unavailable`, `depth-exceeded`: ikigai-core's `Error::kind()`), and `gw:message`, `gw:argumentName`, `gw:target`, `gw:depth` as the kind has them |
| `gw:Invalidation` | an entry, said about `<urn:layer:new>` | `gw:resource` (what changed, the sayer's own), `gw:reason` |

**The asker is the host's stamp** (`prov:wasAttributedTo`), never a field. **The host
enforces the protocol**: the atomic take gives a request to exactly one resolver; an answer
is admitted only from the participant whose take of the request the layer holds a receipt
for, addressed to the asker alone, and only the asker can take it.

**A request runs under the resolver's authority, never the asker's.** No capability crosses
a layer. The resolver issues the request into its own kernel under the capability its
operator gave it, answers only the verbs its operator allows (by default `Source`, `Exists`
and `Meta`, none of which changes anything; a mutating verb is answered `denied`) and, when
its operator sets them, only names under given prefixes. The layer grant says who may ask;
the resolver says what asking can do.

The reference participant for an ikigai kernel is
[`ikigai_layers::gateway`](src/gateway.rs): an `Asker` drops a request and waits for its
answer with a deadline (withdrawing a request no resolver took in time), and a `Resolver`
with `serve`, `serve_pending` and `follow` takes requests, resolves them and answers. A
representation larger than the layer's `entry_max` (base64 costs a third) is answered as an
`endpoint` failure saying so.

**A participant does not build the host** (ledger #1403). The host is the crate's default
feature, `host`; a tool that only talks to some layer door takes the crate without it and gets
the `gateway`, `name`, `rdf`, `id` and `time` modules, with no store, no space, no validator,
no JSON-LD processor, and so no oxigraph and no RocksDB:

```toml
[dependencies]
ikigai-layers = { version = "0.7.0", default-features = false }
```

A participant over the QUIC door went from 241 packages to 101 with it. The `Door` it hands
an `Asker` or a `Resolver` is one method, `call(Request) -> Result<Representation>`, over any
ikigai wire client.

### The wire contract a participant carries

Every step is an ordinary request at the layer host, so this is also what an HTTP front for
non-ikigai participants (not built yet) must carry: a verb, an IRI and named
arguments in; a media type and bytes out; and for an error, its KIND and message and, for
`missing-argument` and `invalid-argument`, the argument's name, because a participant
branches on them (a `conflict` on a take is a lost race, a `not-found` is an answer not there
yet). The front authenticates the participant and mints its principal, exactly as the ikigai
door does; the participant never names itself.

An asker, on its own layer:

| step | request | answer |
| --- | --- | --- |
| ask | `Sink urn:layer:{layer}:tuples content=<gw:Request>` | `text/plain`: the request's subject (`as=application/json`: `{"@id": …}`). `invalid-argument` (`content`) when the shapes refuse it; `conflict` when the correlation id was used before (the same request again is a replay, answered the same) |
| wait | `Source urn:layer:{layer}:feed after=<cursor> wait=<seconds, at most 60> as=application/json` | `{"layer", "last", "events": [{"seq", "time", "kind", "iri", "by"}]}`: wakes on any event; the next cursor is `last` |
| take the answer | `Delete urn:layer:{layer}:tuples tuple=<urn:layer:{layer}:reply:{correlation}>` | `text/turtle`: the `gw:Reply` or `gw:Failure`, stamped (`as=application/ld+json`: the same under the layer's context, see [JSON faces](#json-faces)). `not-found` while there is none; `conflict` once taken (a take whose reply was lost: read it back with `Source …:tuples state=taken tuple=<reply>`, the receipt holding it) |
| withdraw at the deadline | `Delete urn:layer:{layer}:tuples tuple=<the request>` | the request, when nobody took it; `conflict` naming the resolver that did |

A resolver, on each layer it serves:

| step | request | answer |
| --- | --- | --- |
| find requests | `Source urn:layer:{layer}:tuples after=<seq>`, or follow the feed's `out` events whose IRI is under `…:request:` | `text/plain`, a line per pending tuple: `seq created subject dropper` (`as=application/json`: `{"layer", "tuples": [{"seq", "created", "subject", "dropper"}]}`) |
| take one | `Delete urn:layer:{layer}:tuples tuple=<request>` | `text/turtle` (or `as=application/ld+json`): the request, stamped with its asker. `conflict` naming the winner when another resolver took it; `denied` when it is addressed to another |
| answer | `Sink urn:layer:{layer}:tuples content=<gw:Reply or gw:Failure>` | `text/plain`: the answer's subject |
| say what changed | `Sink urn:layer:gateway-events-{owner}:say content=<gw:Invalidation>` | `text/plain`: the entry's IRI |

What crosses, Turtle or JSON-LD under the layer's own context (`Source
urn:layer:{layer}:context`); answers come back as Turtle, or, asked `as=application/ld+json`,
as that context compacted (the reply below as `{"@context": …, "@graph": [{"@id": …,
"@type": "Reply", "offer": …, "mediaType": "text/plain", "bytes": "aGVsbG8=", "seq": "3",
…}]}`), which a participant with no RDF parser reads as plain JSON. Every term has ONE JSON
shape: `argument` is defined `"@container": "@set"`, so it is an array for one argument as
for several (and absent for none), and every other term is single-valued:

```json
{ "@context": { "…": "the layer's context, inline" },
  "@id": "urn:layer:gateway-plasma:request:01m4rjm4zt",
  "@type": "Request",
  "correlation": "01m4rjm4zt",
  "resource": "urn:example:hello",
  "verb": "Source",
  "argument": ["as=text/plain"] }
```

```turtle
<urn:layer:gateway-plasma:reply:01m4rjm4zt> a gw:Reply ;
    ik:offer <urn:layer:gateway-plasma:request:01m4rjm4zt> ;
    ik:addressedTo <urn:collab:participant:plasma> ;
    gw:correlation "01m4rjm4zt" ;
    ik:mediaType "text/plain" ;
    gw:bytes "aGVsbG8="^^xsd:base64Binary ;
    prov:wasAttributedTo <urn:collab:participant:remote> ;
    dcterms:created "2026-10-12T18:00:01.000Z"^^xsd:dateTime ;
    ik:seq 3 .
```

The shipped context is what fixes the JSON shape, so a participant can rely on it:

```rust
let context: serde_json::Value =
    serde_json::from_str(ikigai_layers::gateway::CONTEXT).unwrap();
assert_eq!(context["@context"]["argument"]["@container"], "@set");
```

Not built yet, and stated so nothing is inferred from silence: the HTTP front itself; any
publication of invalidations from golden-thread cuts (the shape is here, the mapping is the
research question); binary arguments (an argument is text; a `Sink` of bytes is not carried);
a per-asker capability on the resolver side (every asker gets the resolver's one); and any
cleanup of an answer that arrives after its asker gave up (it stays pending, addressed to the
asker).

## Hosting it

A host library: a host (ikigai-cli's `serve`) opens a `Host` over its configuration and
state directories, with the state's key, and binds `ikigai_layers::space(&host)`, alone, on a
kernel with a clock. State is files, sealed at rest (see below): each entry is written once to
`<state>/{layer}/graphs/{author}/{id}.ttl`, and each feed is `<state>/{layer}/feed.log`.

- **One host per state directory.** The host holds `<state>/host.lock` exclusively while it
  lives; a second host over the same directory, in this process or another, is refused with
  the holder's pid. The operating system releases the lock when the holder exits, however it
  exits.
- **A restore names a new feed epoch.** A backup carries `<state>/feed.epoch` with every other
  byte of state, so a restored directory is the same incarnation until it is told otherwise.
  After restoring it, and before its host first opens, run `ikigai-layers epoch <state dir>
  --renew` (or call `Host::renew_epoch`): every follower's cursor from before is then refused and
  it resynchronizes from 0, instead of silently skipping the events the restored feed numbers
  again. It is refused while a host holds the directory, and for a directory no host has opened.
  `ikigai-layers epoch <state dir>` prints the current one. The epoch is not a secret (every feed
  reader is given it), so it is the one state file that is not sealed, besides the lock.
- **Admission is the host's own call.** The host links
  [ikigai-shacl](https://crates.io/crates/ikigai-shacl) and validates every write itself,
  so a door binds no `urn:shacl:validate`: that endpoint declares no capability, and bound
  in a door it would be offered to every participant. A layer whose shapes the validator
  cannot compile stops the host at open. The host takes ikigai-shacl WITHOUT its `rudof`
  feature, so admission runs the subset validator (ikigai-shacl's README, "Two validators"),
  which refuses by name any construct outside its subset rather than skipping it: write a
  layer's shapes within the subset, or the layer never opens. A host binary that enables
  `ikigai-shacl/rudof` itself validates with rudof instead (cargo unifies the feature).
- **Who a participant can learn about.** `urn:layers:participants` is the whole host's
  roster and no generated grant reads it; each participant reads
  `urn:collab:{name}:participants` for its own collaborations, under the
  `urn:cap:collab:read:{name}` its grant already carries. The onboarding controller may also
  ask whether one name is in use, at `urn:layers:participant:name:{name}`, and learn one bit.
- **Who a participant is, by its own door's word.** `urn:layers:me` answers the principal the
  door minted for the caller, so a client never infers its identity from the attribution on
  records it already holds. It is readable under any generated grant, needs no new token, and
  lists only the collaborations whose exact tokens the caller holds. A request that names no
  principal (root names nobody) is refused, never answered with an empty graph.

A tuplespace layer fronts an [ikigai-intray](https://crates.io/crates/ikigai-intray) space
at `<state>/{layer}/tuples/`, which the host links and calls under its own
`urn:cap:space:*`: participants never hold a space capability, and the space is never
bound into the kernel. Intray's take is a rename, which is what makes it atomic. Receipts
are `<state>/{layer}/receipts/{id}.ttl`, and a leased take's standing since (renewed, done or
lapsed) is `<state>/{layer}/leases/{id}.json`, sealed like the rest. Keep the state directory out of any intray root a
reactor watches. The space holds each tuple sealed: intray seals it as it stores it and opens
it wherever it reads it, through a codec the host gives it, so a `match=` template is
evaluated by intray itself, within its bounds and the host's one time budget. A pending tuple
that does not open refuses a `match=`, naming the tuple, rather than reading as absent. At
open, before it serves, the host discards any drop or take intray had staged when the host
last stopped: a staged take is one the host's receipts already record.

### State, sealed at rest

**Every file the host writes under `<state>/{layer}/` is age ciphertext** (age v1), sealed
to the host's own **post-quantum hybrid** key (ML-KEM-768 + X25519, age's `mlkem768x25519`,
since 0.14.0, ledger #4713) and opened with it, so the files, a backup of them or an image
of the disk say nothing without the key (ledger #2011). An entry, a receipt (committed or
staged) and a tuple are each one age file; the feed stays a log of lines, each line one age
file in base64, so an append is still one synced write and a torn last line is still dropped
on open. age gives every file its own random file key, wrapped to the host's recipient:
envelope encryption. File names keep their suffixes; what is in a file says what it is.

- **The key is an age identity file** (`age-keygen -pq -o state.key`), and the host is handed its
  PATH: `StateKey::load(path)`, then `Host::open(config, state, &key)`. Never an environment
  variable, so a deployment can hand the file over from an in-memory credential store
  (systemd's `LoadCredentialEncrypted`, say). A missing or unreadable file, or one holding no
  identity, is refused at open naming the file, never echoing a line of it.
- **Only its owner can reach the key (unix).** `StateKey::load` refuses, before reading it and
  naming the command that fixes it: a file owned by neither the host's account nor root; a file
  with any group or other permission (`chmod 600`, which `age-keygen -o` already sets; the one
  exception is a root-owned file in group root, readable by that group, as systemd's credential
  store writes it); and a directory holding the file that is owned by neither, or that group or
  others can write without the sticky bit (`chmod go-w`). A symbolic link is checked along with
  the file it reaches, and the directory of each. Directories above the one holding the file are
  not checked. Other platforms have no such check.
- **A wrong key opens nothing.** `<state>/key-check.age` is a fixed text sealed to the key,
  written after the first open with it succeeds. An identity that cannot open it is refused
  before anything else is read, so a wrong key never opens an empty layer.
- **A state directory written before 0.3.0 is refused** while it holds any plaintext file,
  naming one. Open it ONCE with `Host::open_with(config, state, &key, Migration::Reseal)`: every
  plaintext file is sealed in place, file by file, each written whole to a `.partial` file and
  renamed over the old one, and each layer is then opened again refusing plaintext, so the
  open fails if anything was left behind. A run that stops part-way is resumed by running it
  again. A tuple sealed is a new intray id, so it is stored again and the old copy taken; a
  stop between the two leaves it twice, and the next open keeps one.
- **Write hybrid, read everything (0.14.0).** The FIRST identity in the file must be a hybrid
  one (`AGE-SECRET-KEY-PQ-1…`): the host never seals a file to X25519 alone. Identities after it
  may be X25519, so every file an older release sealed still opens.
- **Upgrading from any older release (0.2.0 to 0.13.0).** Releases 0.2.x wrote plaintext
  and had no key: mint one (`age-keygen -pq -o state.key`); a plain `Host::open` refuses the
  plaintext, and `Migration::Reseal` seals it in place (steps 2 and 3 below find nothing
  X25519). Releases from 0.3.0 to 0.13.0 sealed to an X25519 identity, and a plain
  `Host::open` over such a key file is refused, saying what to do. Open ONCE with `Migration::Reseal`. It runs these steps, each skipped when there is nothing for it
  to do, each atomic (a temporary file or directory renamed into place), each saying what it
  did in one line on stderr, so a run that stops part-way is finished by running it again:
  1. **The key file.** It is copied to `state.key.before-hybrid` beside itself, then written
     again with a new hybrid identity on its first line and every old line after it. A key
     file the host cannot rewrite (a read-only credential store) is refused with the manual
     step: put an `age-keygen -pq` identity first yourself and run the migration again.
  2. **A copy of the state directory**, `<state>/.before-hybrid-<unix seconds>/`, taken when
     any file is still sealed to X25519, before any is sealed again. Plaintext from before
     0.3.0 is not copied: a copy would keep it in the clear. Before the copy is made,
     `<state>/.reseal-under-way` is written, naming it; it is removed once every file is
     sealed again. A run that resumes one that stopped after it had sealed a file
     keeps the copy it names and makes no other, so that copy is the state as the older
     release left it. With no
     such file (no run stopped, or 0.14.0 to 0.14.2 stopped one, which wrote none) a copy is
     made, however the key file begins, unless a run from those releases visibly stopped
     half-way: some files already sealed to the hybrid identity, beside a copy that holds
     something. When it cannot tell, it copies: an extra copy is better than none. An empty
     `.before-hybrid-*` folder is not a copy.
  3. **Every file sealed again** to the hybrid identity, as rotation below does.

  The key file's directory is synced after its rewrite, and the state directory after its
  copy, before a single file is sealed again: a power loss never keeps files sealed to an
  identity the key file lost.

  Once you no longer need to go back, delete the copies and the X25519 line. They are sealed
  to X25519 (or hold it), and the copy of the state sits inside `<state>/`, so an off-site
  copy of the state carries it. Until they are gone, every open says so in one line on stderr,
  naming each.
- **Going back to an older release.** An older release reads neither a hybrid identity nor a
  hybrid file. Stop the host and put `state.key.before-hybrid` back as the key file. Then
  restore the state from the NEWEST copy, `<state>/.before-hybrid-<…>/` with the largest
  number:
  1. Move everything else in `<state>/` out of it, to a directory outside it: every layer
     directory and every file, `.reseal-under-way` too if it is there. Only the
     `.before-hybrid-*` folders stay. Do not move the copy's contents over the upgraded
     files: `mv` stops on a folder that is not empty, and a merge leaves files sealed to the
     hybrid identity, which the older release cannot open.
  2. Copy the newest copy's contents into `<state>/`, for example
     `cp -Rp <state>/.before-hybrid-<…>/. <state>/`. Keep the copy itself until you are sure
     you will not upgrade again; an empty `.before-hybrid-*` folder left after moving its
     contents counts for nothing.

  Anything written after the upgrade is lost: it is sealed to a key the older release cannot
  use. Delete what you moved out once the older release runs.
- **Upgrading again after going back.** Open the newer release with `Migration::Reseal` as
  the first time: it copies the state again, to a new `.before-hybrid-*` folder, so the
  newest copy holds what the older release wrote in between. This holds whether the host
  adds the hybrid identity to the key file or you put one first by hand. The older copies
  stay: delete them once you no longer need them.
- **Rotation is the same option.** The identity file may hold several identities: files are
  sealed to the FIRST and opened with any. Put the new identity first and keep the old one
  after it, open once with `Migration::Reseal` (everything sealed only to the old identity is
  sealed again, to the new one), then drop the old line.
- **Modes.** Files are created `0600` and directories `0700`, and every open makes what is
  already there the same (state written before 0.3.0, and the files intray creates with the
  process's umask).
- **What it does not cover.** The running host reads entries to validate them against the
  layer's shapes and opens tuples to evaluate `match=` templates, so it holds plaintext while
  it works; whoever holds the identity file reads everything; and a directory under the state
  directory that no layer definition names is not the host's state, so it is neither read
  nor sealed. Intray's `.err` notes beside a quarantined tuple stay plain text: an id and a
  fixed sentence. End-to-end sealing, which the host itself cannot read, is separate work.

```rust
use ikigai_layers::{Host, Migration, StateKey};

# let dir = std::env::temp_dir().join(format!("ikigai-layers-readme-key-{}", std::process::id()));
# let (config, state) = (dir.join("config"), dir.join("state"));
# std::fs::create_dir_all(&config).unwrap();
# std::fs::write(dir.join("state.key"), age::secrecy::ExposeSecret::expose_secret(
#     &age::pq::Identity::generate().to_string())).unwrap();
# #[cfg(unix)] {
#     use std::os::unix::fs::PermissionsExt;
#     std::fs::set_permissions(dir.join("state.key"), std::fs::Permissions::from_mode(0o600)).unwrap();
#     std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
# }
let key = StateKey::load(dir.join("state.key")).expect("an age identity file");
// Once, over a directory an older release wrote (or to rotate the key):
let host = Host::open_with(&config, &state, &key, Migration::Reseal).expect("sealed in place");
drop(host);
// Every open after that:
let host = Host::open(&config, &state, &key).expect("a sealed state directory");
assert!(state.join("key-check.age").exists());
# drop(host);
# std::fs::remove_dir_all(&dir).unwrap();
```

## Accessibility

People read this crate's write answers, plain listings, refusals and onboarding diagnostics, and
the `ikigai-layers` binary's terminal text. [ACCESSIBILITY.md](https://github.com/ikigai-rs/ikigai-layers/blob/main/ACCESSIBILITY.md)
says what that text is, the rules it follows, what is not tested, and how to report a barrier.

## License

Licensed under either of MIT or Apache-2.0, at your option.
