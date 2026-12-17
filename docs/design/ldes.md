# Design spike: layer feeds as Linked Data Event Streams, and replicating remote ones

**Status:** a design for a decision, not a decision. Nothing here is built. This note changes no
host code, client, shape or configuration (ledger #5026). Nothing was published or posted
upstream: no issue, pull request or comment on the LDES or KNoWS repositories. Feedback for them
is drafted in [section 7](#7-feedback-drafted-for-upstream-not-sent) and waits for a decision.
Brian decides before any build item is filed.

**The question.** Linked Data Event Streams (LDES) is a SEMIC specification for an append-only
collection of RDF members. A client replicates it, keeps in sync with it and resumes from saved
state. A feed layer's entries are already append-only and gapless, resumable by cursor, and
stamped with `dcterms:created` and `ik:seq`. Can a read-only view publish them as an LDES, with no
second store? And how would we replicate someone else's LDES into ours?

**How facts are cited.** `file:line` refers to this repository at `e86c9b2`. A claim marked
**(unverified)** was not checked against source or a running system.

## Sources

| Source | Read | Used for |
| --- | --- | --- |
| [LDES 1.0.0](https://semiceu.github.io/LinkedDataEventStreams/releases/1.0.0/index.html) (the spec root redirects here; dated 9 May 2026) | 2026-12-16 | member extraction, `timestampPath`, `sequencePath`, `tree:view`, relations, retention, immutability, HTTP and resume rules for clients |
| [ldes-client](https://github.com/KNowledgeOnWebScale/ldes-client) README, and its [releases](https://github.com/KNowledgeOnWebScale/ldes-client/releases) | 2026-12-16 | license (MIT), CLI options, saved state, version status (v0.6.2, 18 Nov 2026), no Docker image |
| [SEMICeu/LinkedDataEventStreams PR 116](https://github.com/SEMICeu/LinkedDataEventStreams/pull/116), "First proposal for LDES2.0" | 2026-12-16 | open since 29 Oct 2026, ready for review 3 Dec 2026, described by its author as a discussion draft with breaking changes |
| ikigai-gonk `docs/design/feed-faces-and-the-atmosphere.md` at [`1f4e9f1`](https://github.com/ikigai-rs/ikigai-gonk/blob/1f4e9f1d60e78ab56096eca9183990d61df5d8f4/docs/design/feed-faces-and-the-atmosphere.md) (ledger #5007) | 2026-12-16 | the outbound faces of one graph |
| ikigai-log `docs/design/time-series-sources.md` at [`ad2103c`](https://github.com/ikigai-rs/ikigai-log/blob/ad2103c1c9e835128ec76bde200225a5a751674d/docs/design/time-series-sources.md) (ledger #5024) | 2026-12-16 | RDF Message framing, and where its reader lives |
| ikigai-linkeddata `docs/design/jelly.md` at [`4eb82a7`](https://github.com/ikigai-rs/ikigai-linkeddata/blob/4eb82a7c637a891e7971000974137798d6435a8e/docs/design/jelly.md) | 2026-12-16 | its LDES page profile deferral (check-by 2027-03-31), which waits on this note |
| this repository: `README.md`, `src/feeds/mod.rs`, `src/feed.rs`, `src/endpoints.rs`, `src/host.rs` | 2026-12-16 | what a feed layer serves today and how it is cached |

Not read, so not relied on: the LDES **server primer** (`server-primer.html`) and the
**vocabulary** page beside the 1.0.0 spec, the W3C RSP Community Group's
[RDF Messages](https://w3c-cg.github.io/rsp/spec/messages.html) draft, and the code of any HTTP
front that carries this host's resources. The server primer must be read before build item B1
closes, because the client spec states rules for clients only.

## Summary

- **Serve: yes, as a read-only face, for feed layers first.** Each entry is a member and keeps its
  IRI. Pages are fixed ranges of `ik:seq`, keyed by the feed epoch and the range's exclusive start.
  A full page never changes and says so. The one head page hangs from the say thread, which a
  publish already cuts. No second store and no new state file are needed: the pages are windows
  over the same source the feed's `graph` and `entries` read (`src/feeds/mod.rs:50`).
- **Version: LDES 1.0.** It is the stable release, and the reference client calls its own 2.0
  support experimental. Add a 2.0 face when PR 116 (or its successor) is merged **and** a client
  release marks 2.0 stable. Check by 2027-06-30.
- **Conformance: a pinned `ldes-client` 0.6.2 in a `node:24` container**, run in CI against a
  fixture host that the job starts itself. It replicates from scratch, resumes from saved state,
  and follows new entries. Never a live host.
- **Consume: in ikigai-events, as a bridge subcrate.** Members land in one named graph per stream.
  A committed batch cuts that graph's thread. The client's state is a sealed file beside it. A
  host grants a fetch to one origin and a write to one replica graph. Recommended, not built.
- **Overlap: an LDES view is one more face of the same stored entries.** It follows the #5007 rule
  of "one source, many faces". Under LDES 2.0 its page becomes an RDF Message Log, the same unit
  #5024 reads, so the message framing reader planned for ikigai-linkeddata serves both.

## 1. Serve

### 1.1 What a feed layer already is

- Entries are append-only and never change (`src/endpoints.rs:1892`). A channel has no retention,
  so an entry is never removed. Only a tuplespace's receipts expire (`README.md:857`).
- `ik:seq` is the entry's place in the layer's feed, from 1, with no gaps (`src/feed.rs:63`).
  `dcterms:created` is the host's clock at the write. Under the write lock the feed's times never
  go backward (`src/host.rs:105`), but two entries can share a millisecond.
- A feed layer's reads run once for all readers, in the host's own kernel. They hang from the say
  thread, which a publish cuts (`src/feeds/mod.rs:1`, `src/feeds/mod.rs:241`).
- The host has one feed epoch. A restored state directory is given a new one, and a cursor from
  another epoch is refused (`README.md:804`).

Those four facts map onto LDES 1.0 almost exactly:

| LDES 1.0 needs | The layer has |
| --- | --- |
| Members that are never updated or removed, each named by an IRI | entries, `urn:layer:{layer}:entry:{id}`, immutable, kept forever on a channel |
| `ldes:timestampPath`: no member may be added earlier than the latest one | `dcterms:created`, which never goes backward |
| `ldes:sequencePath` to order members that share a timestamp | `ik:seq`, gapless and strictly increasing |
| Immutable pages a client fetches once; a mutable page revalidated by `ETag` | ranges of `ik:seq` that fill once and stay full; the head hangs from the say thread |
| A client that resumes from its own saved state | the client keeps it; the host keeps nothing per reader |

### 1.2 The resource map

Names are singular, the type comes first, and keys follow it, as for `entry:{id}` and
`receipt:{id}`. `P` is the page size, a constant of the view: 100 (see Decision 2).

| Resource | Verb | Answers | Capability | Cacheable |
| --- | --- | --- | --- | --- |
| `urn:layer:{layer}:stream` | Source | the `ldes:EventStream`: `ldes:timestampPath dcterms:created`, `ldes:sequencePath ik:seq`, `ldes:pollingInterval`, `tree:view` to the root page of the current epoch | `urn:cap:layer:read:{layer}` | yes; it changes only when the epoch does, which takes a restart |
| `urn:layer:{layer}:page:{epoch}:{after}` | Source | a `tree:Node`: the members with `after < ik:seq <= after + P`, where `after` is a multiple of `P`; `tree:member` triples, each entry's stored triples, and a `tree:GreaterThanRelation` to the next page when this one is full | `urn:cap:layer:read:{layer}` | a full page: forever. The head page: until the next publish (it hangs from the say thread) |

Over HTTP the same two resources are `{base}/{layer}/stream` and
`{base}/{layer}/page/{epoch}/{after}`. `base` is an HTTPS URL that the host's configuration
names (Decision 3). Node IRIs inside the RDF must be those HTTP URLs, because the client
dereferences every `tree:node`. Member IRIs stay as `urn:layer:…` names. LDES 1.0 requires a
member to be named by an IRI and uses that IRI only to remember what it has emitted. It does not
dereference members.

A full page, in Turtle (prefixes omitted):

```turtle
<https://example.org/ldes/news/stream> a ldes:EventStream ;
    tree:member <urn:layer:news:entry:01m4hhr0z80000000000001> , … .

<https://example.org/ldes/news/page/5f0c…/0> a tree:Node ;
    ldes:immutable true ;
    tree:relation [
        a tree:GreaterThanRelation ;
        tree:path ik:seq ;
        tree:value 100 ;
        tree:node <https://example.org/ldes/news/page/5f0c…/100>
    ] .

<urn:layer:news:entry:01m4hhr0z80000000000001> a ik:Message ;
    ik:body "…" ;
    prov:wasAttributedTo <urn:collab:participant:…> ;
    dcterms:created "2026-10-10T00:00:01.000Z"^^xsd:dateTime ;
    ik:seq 1 .
```

The relation's `tree:path` is `ik:seq`, the declared `sequencePath`, so in ordered mode the client
counts it for ordering, as the 1.0 spec requires. The page also answers as N-Triples and as
JSON-LD under the layer's egress context. The 1.0 spec requires a client to accept N-Quads,
N-Triples, TriG, Turtle and JSON-LD.

### 1.3 Why fixed ranges, and why the byte budget does not cut a page

An immutable page must answer the same members every time it is fetched, whatever the host's
configuration becomes later. The page boundary is therefore a function of `ik:seq` and the
constant `P` alone:

- **Not the byte budget.** `[entries] max_bytes` is configuration and can change. A page cut by it
  would gain or lose members after a change, while every cache that holds it as immutable keeps the
  old copy. A page is therefore bounded by count. Its bytes are at most `P` times the largest stored
  entry. On a feed layer that is `P × (entry_max + 2048)`, plus escaping (`README.md:122`). With the
  default `P = 100` and a 16 KiB `entry_max`, a page is about 1.8 MiB at most. Decision 2 asks
  whether that is acceptable or whether `P` should come from `entry_max`.
- **Not the reader's `limit=` or `last=`.** Those make one page per reader, which defeats the
  shared cache.
- **The epoch is in the key.** A restore numbers entries again from the backup's head
  (`README.md:804`). Without the epoch, `page:{after}` would answer other members under an IRI that
  caches hold as immutable.

Changing `P` changes every boundary. That is a new view, so `P` would join the key as
`page:{epoch}:{P}:{after}`. Version 1 fixes `P` and leaves it out of the key.

### 1.4 What is cacheable, and what a new entry cuts

| Answer | Kernel | HTTP (the front's headers) |
| --- | --- | --- |
| a full page | `cacheable()` with no thread, like an entry (`src/endpoints.rs:1892`) | `Cache-Control: public, max-age=31536000, immutable`, plus `ldes:immutable true` in the body |
| the head page | `cacheable().depends_on(say thread)`, like `entries` today | `Cache-Control: no-cache`, `ETag: "{epoch}:{last ik:seq}"`, `304` on a matching `If-None-Match` |
| a page past the head (aligned, not yet reached) | the same as the head: empty, mutable | the same as the head. A client reaches it only through a relation, so in practice it is never asked for early |
| the stream | `cacheable()` | `Cache-Control: public, max-age=300` |
| a page from another epoch, or an unaligned `after` | `not-found`, naming the current epoch | `404`, see Decision 4 |

**A new entry cuts one thing: the say thread.** That is already the case. Under it hang the head
page and, on the publish that fills the range, the page that becomes full. The cut recomputes that
page as immutable with its relation to the next one, and the next page starts as the new head. No
full page and no stream answer depends on the say thread, so a publish never evicts them. A head
page warmed after a publish, as the default `entries` page is today (`src/feeds/mod.rs:13`),
answers the first poll from cache.

### 1.5 Retention

A channel keeps every entry, so the stream states **no** `ldes:retentionPolicy`. Under 1.0, a
stream with no policy promises that every member is available, which is true. If channel retention
is ever built, the view must state it, with `ldes:fullLogDuration` (the current 1.0 term; the older
`ldes:DurationAgoPolicy` is discouraged). The trigger and check-by date are in
[Deferrals](#deferrals).

### 1.6 Scope of version 1

- **Feed layers only** (`ik:Feed`). Their reads are already one copy for every reader, and their
  writers are a known set of publishers. A plain channel's entries name its participants in
  `prov:wasAttributedTo`, and it has no shared cache, so it is deferred.
- **Public feed layers only over unauthenticated HTTP.** The door checks `read` for every other
  reader. An LDES client sends HTTP Basic credentials at most (`--basic-auth`), so a non-public
  stream needs a bearer token design (a `## Tokens` section). That is deferred.
- **Tuplespaces are out of scope.** Their tuples are taken and their receipts expire, so they are
  not members that are never removed. Their feed events could be versioned members
  (`ldes:versionOfPath`) later.
- **No `tree:shape`.** The layer's closed shapes are a fit, but `urn:layer:{layer}:shapes` cannot be
  fetched over HTTP, and the client would try to dereference it. The view adds it when the HTTP
  front serves the shapes.

## 2. Version: 1.0 now, 2.0 on a trigger

| | LDES 1.0 | LDES 2.0 (PR 116) |
| --- | --- | --- |
| Status | released 1.0.0, 9 May 2026 | open PR; its author calls it a discussion draft, not meant to be merged as is, with breaking changes |
| Reference client | "LDES 1.0 support is stable" | "experimental", may change incompatibly in any release |
| Pages | TREE nodes; members found through `tree:member` | each page is an RDF Message Log, one message per member; `ldes:page`, `ldes:relation`, `ldes:member` |
| Relations | `tree:GreaterThanRelation` and others, with `tree:path` and `tree:value` | one relation per target page, with `[from, until)` bounds (`ldes:sequenceFrom`/`sequenceUntil`) |
| Retention | on the root node; old policy classes still accepted | on the stream; old policy classes removed |
| Our fit | direct (section 1) | also direct: our fixed ranges are exactly `[after + 1, after + P + 1)` |

**Recommendation: build 1.0.** **Trigger for 2.0:** the 2.0 text is merged into the specification
**and** an `ldes-client` release states its 2.0 support is stable. Then add a 2.0 face of the same
pages, keyed the same way. Only the serialization and the relation terms change. Check by
2027-06-30. Two points of 2.0 are already open questions upstream: RDF Messages has no media type
yet, and `ldes:memberPath` may be renamed. Both block a stable 2.0 face.

## 3. Conformance: the reference client in CI, in a container

**The claim to prove:** `ldes-client` can replicate our view from scratch, resume from its saved
state without repeating a member, and see a new entry while it follows.

**The setup.** There is no published `ldes-client` image: v0.6.2 removed the Dockerfile. The job
therefore uses the official `node:24` image, pinned by digest. It installs `ldes-client@0.6.2`
from a `package-lock.json` committed under `tests/ldes/`. The host is a fixture binary built from
this repository (`examples/ldes_fixture.rs`). It opens a `Host` over a temporary state directory
with one public feed layer. It serves only the two LDES paths with a small HTTP/1.1 loop on the
standard library, adding no dependency. It also has a control path, `POST /control/say`, that only
the fixture has. Both containers share a Docker network created for the job. Nothing runs against
a live host, and nothing leaves the runner except the npm install.

| Step | Command (in the node container) | Passes when |
| --- | --- | --- |
| 1. Seed | fixture starts with 250 entries (`P = 100`: two full pages and a head page of 50) | fixture answers `/stream` |
| 2. Replicate from scratch | `ldes-client $URL -o ascending --save /state/s.json --format n-quads` | 250 distinct members, `ik:seq` 1 to 250 in ascending order; the fixture's access log shows each full page fetched once |
| 3. Resume | `POST /control/say`, then the same command again | exactly one member, `ik:seq` 251; full pages not fetched again; head revalidated with `If-None-Match` |
| 4. Unchanged | the same command again, no publish | zero members; the head answered `304` |
| 5. Follow | `--follow --poll-interval 500` in the background, then 60 publishes, crossing the 300 boundary | 60 new members within 30 seconds, ascending, no repeats; page 200 now served as `immutable` |
| 6. Restore | `ikigai-layers epoch <state> --renew` on a stopped fixture, restart, run with the old state | the client stops with an error naming the old-epoch page (Decision 4), and a run with `--start-fresh` replicates again |

A plain Rust test runs beside it on every CI job, with no container. It checks the invariants the
client depends on. A full page answers the same bytes before and after later publishes. The head's
`ETag` changes on every publish and on nothing else. Following the relations from the root reaches
every `ik:seq` exactly once. A publish evicts no full page (`Host::feed_computations` counts).

The container job is slower and fetches from npm, so it runs on pull requests that touch
`src/feeds/` or `tests/ldes/` and nightly. It does not run on every push (Decision 6).

## 4. Consume: replicating a remote LDES into the store

**Recommendation: build it in ikigai-events, not here.** ikigai-events is described as "Events,
streams and resources for ikigai: the shared identifiers, and subcrates for specific bridges". An
LDES consumer is a bridge: an `ikigai-events-ldes` subcrate. Layers are a different thing. A layer
holds what its participants write, admitted by its own shapes. A replica holds what someone else
published, admitted by their rules. ikigai-linkeddata keeps what both sides share: the `ldes:` and
`tree:` terms, and later the RDF Message framing reader (section 5). This repository keeps only the
serving face.

| Concern | Design |
| --- | --- |
| Where members land | one named graph per stream, `urn:replica:{name}`, where `name` is the host's own key for the stream (`[[replica]] name = "rail-stations"`, `url = "https://…"`). The remote IRI is recorded as the graph's `prov:wasDerivedFrom` and never used as a key. Each member's quads go in as the 1.0 extraction defines them: the member's triples from the default graph, its own named graph, and the blank nodes they reach. Members of a stream with `ldes:versionOfPath` are kept as versions. A latest-version graph is a later, separate view (deferred) |
| What a new member cuts | the replicator commits members in batches, and the end of a client sync run is the batch boundary (the 1.0 spec says a pipeline should wait for that signal before committing). After a commit it cuts one thread, `urn:replica:{name}`, which every read of that graph hangs from. A read joining replicas hangs from each. Nothing is cut per member |
| The client's state | the frontier of mutable pages with their `ETag`s, and, in ordered mode, the last timestamp or sequence value with the members that share it. It is kept as a file sealed at rest beside the graph (`<state>/replica/{name}/state`), written in the same commit as the batch, so state and graph never disagree after a crash. A remote whose pages answer `404` stops the replica and reports it. Nothing is deleted |
| The capability a host grants | `urn:cap:replica:write:{name}`, held only by the replicator's own principal, and an outbound fetch narrowed to the stream's origin, `urn:cap:net:fetch:{origin}`. Readers hold `urn:cap:replica:read:{name}`. A participant never holds the write capability |
| Bounds | bytes per page, members per run, and total triples per replica, each configured and each refused by name when it is exceeded, as the byte budget does here |
| Client | either the reference client, run as a sidecar with its `--format n-quads` output piped in, or a Rust client. The sidecar is the fastest to build; a Rust client removes Node from the host. Decision 5 |

## 5. Overlap with #5007 and #5024

- **#5007 (feed faces from one graph).** That note's rule is that every outbound face reads one
  source, not a copy of the mapping. Its section 2.1 points out that Atom already breaks this rule.
  The LDES view follows it. Its pages are windows over the same `urn:layer:{layer}:source` that the
  feed's `graph` and `entries` read, in the same shared kernel, under the same say thread. **So
  yes: an LDES view is one more face of the same graph**, with one difference. Its members are the
  entries as stored (the layer's own vocabulary, valid under its closed shapes), not the
  `rss:item` lift. A data-space consumer wants the data; a feed reader wants the lift. Both are
  correct faces of one source, and neither is stored twice.
- **#5024 (RDF Time Series Sources).** Its note plans a restricted reader for Turtle RDF Message
  framing in ikigai-linkeddata, and a local parser probe failed at the first `MESSAGE` line
  (`time-series-sources.md`, section 6). Under LDES 2.0, a page is an RDF Message Log and a member
  is one message. The 2.0 face would therefore use the same framing writer, and the consumer the
  same reader. That is one more reason to wait for 2.0 to stabilize instead of writing a second
  framing.
- **Jelly (ikigai-linkeddata `jelly.md`).** It defers an LDES page profile to this note, check by
  2027-03-31. A Jelly page is a 2.0 page format, so it follows the 2.0 trigger, not 1.0.

## 6. Build items

Each item is bounded. None is filed before the decisions below.

| # | Item | Bound | Done when |
| --- | --- | --- | --- |
| B1 | The `stream` and `page:{epoch}:{after}` resources for public feed layers, in `src/feeds/` | about 400 lines and the Rust invariant test from section 3; Turtle, N-Triples and JSON-LD; no new dependency | the invariant test passes; the server primer has been read and any conflict is written into the README |
| B2 | Configuration: `[ldes] base` (HTTPS only, refused otherwise, by name) and `polling_interval` | one table in `layers.toml` | a host without `[ldes]` binds no LDES resource |
| B3 | The HTTP front maps the two paths and sets `Cache-Control`, `ETag` and `304` from the representation | in the front's repository (ikigai-cli's `serve`, **(unverified)** that it carries HTTP) | the conformance job passes against it |
| B4 | The conformance job in section 3 | one workflow job, a fixture example, a pinned lockfile | steps 1 to 6 pass in CI |
| B5 | Plain-text refusals for an old-epoch or unaligned page, following ACCESSIBILITY.md | the messages, and a test for each | each message names the current epoch and says what to do |
| B6 | The consumer, in ikigai-events (section 4) | a separate item in that repository, after Decision 5 | not scoped here |

## Deferrals

| Deferred | Trigger | Check by |
| --- | --- | --- |
| LDES 2.0 face (RDF Message Log pages, `[from, until)` relations) | the 2.0 text is merged **and** an `ldes-client` release marks 2.0 stable | 2027-06-30 |
| Jelly pages | the 2.0 face exists and ikigai-linkeddata's Jelly face has passed its own acceptance gates | 2027-03-31 (the Jelly note's date) |
| A non-public stream over HTTP (a bearer token, with a `## Tokens` design) | a collaboration asks for a members-only stream | 2027-03-31 |
| Plain channels (not feeds) as streams | a request for one, and a per-reader cache design | 2027-06-30 |
| `tree:shape` with the layer's closed shapes | the HTTP front serves `urn:layer:{layer}:shapes` | 2027-03-31 |
| `ldes:fullLogDuration` retention | channel retention is built | when that item is filed |
| Tuplespace feeds as versioned members | a consumer asks for task state as a stream | 2027-06-30 |
| Latest-version materialization of a replica | the first replica of a versioned stream | 2027-06-30 |
| `P` from `entry_max` instead of a constant | a feed layer whose page passes 4 MiB | 2027-03-31 |

## 7. Feedback drafted for upstream (not sent)

These are drafts only. Nothing was posted. Sending any of them is Decision 7.

1. **To the specification (and PR 116):** a publisher restored from a backup numbers members again.
   Neither 1.0 nor the 2.0 draft says how a server announces "this stream was reset: start fresh"
   in a way that is different from a page being gone. A `410` makes a client treat the page as
   empty and stop following, without an error. A `404` stops it at that page on every run. A
   reset signal on the stream description would let a client start fresh on purpose.
2. **To ldes-client:** the README says both that ETag revalidation is not implemented for 2.0 and
   that it applies to 2.0. A publisher designing its head page needs to know which is true.
3. **To PR 116:** fixed sequence ranges map onto `ldes:sequenceFrom`/`sequenceUntil` directly. A
   worked example of a range-keyed log, besides page-numbered logs, would help publishers whose
   order key is a sequence rather than a page number.

## Decisions for Brian

1. **Serve LDES 1.0 from public feed layers, as a read-only face** (`stream` and
   `page:{epoch}:{after}`), deferring 2.0 to the trigger in section 2? Recommended: yes.
2. **Fixed pages of 100 by count, not cut by the byte budget**, so that full pages are immutable
   whatever the configuration becomes? The alternative is `P` from `entry_max`, as a new view
   whenever it changes. Recommended: fixed 100 now, with the deferral above.
3. **Node IRIs from a configured HTTPS `base`**, or relative IRIs resolved against the request URL?
   Relative IRIs need no configuration, but every face, JSON-LD included, would have to serialize
   them relative, which the host's serializers do not do today **(unverified)**. Recommended: a
   configured `base`.
4. **An old-epoch page answers `404`** (the client stops, loudly, until it is run with
   `--start-fresh`), not `410` (the client treats the page as empty and silently follows nothing)?
   Recommended: `404`, with the message naming the new epoch, and the restore procedure in the
   README telling operators to tell subscribers.
5. **Put the consumer in ikigai-events as `ikigai-events-ldes`**, with shared terms in
   ikigai-linkeddata, and choose between the reference client as a sidecar or a Rust client?
   Recommended: ikigai-events. Start with the sidecar and its pinned version, and write a Rust
   client only if Node on the host is unwelcome.
6. **Run the container conformance job on relevant pull requests and nightly**, not on every
   push? It fetches from npm on each run. Recommended: yes, with the lockfile and image digest
   pinned.
7. **Send any of the drafted upstream feedback?** Recommended: item 1 only, after the view is
   built and the restore case has been seen with the client.
