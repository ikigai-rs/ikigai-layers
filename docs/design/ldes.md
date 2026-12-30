# Design spike: layer feeds as Linked Data Event Streams, and replicating remote ones

**Status:** a design for a decision, not a decision. Nothing here is built. This note changes no
host code, client, shape or configuration (ledger #5026). Nothing was published or posted
upstream: no issue, pull request or comment on the LDES or KNoWS repositories. Feedback for them
is drafted in [section 8](#8-feedback-drafted-for-upstream-not-sent) and waits for a decision.
Brian decides before any build item is filed.

**The question.** Linked Data Event Streams (LDES) is a SEMIC specification for an append-only
collection of RDF members. A client replicates it, keeps in sync with it and resumes from saved
state. A feed layer's entries are already append-only and gapless, resumable by cursor, and
stamped with `dcterms:created` and `ik:seq`. Can a read-only view publish them as an LDES, with no
second store? And how would we replicate someone else's LDES into ours?

**How facts are cited.** `file:line` refers to this repository at `e86c9b2`, the base of this
branch. A claim marked **(unverified)** was not checked against source or a running system.

## Sources

| Source | Read | Used for |
| --- | --- | --- |
| [LDES 1.0.0](https://semiceu.github.io/LinkedDataEventStreams/releases/1.0.0/index.html) (the spec root redirects here; dated 9 May 2026) | 2026-12-16 | member extraction, `timestampPath`, `sequencePath` (section 4.1), `tree:view`, relations, retention, immutability, HTTP and resume rules for clients |
| [LDES server primer](https://semiceu.github.io/LinkedDataEventStreams/releases/1.0.0/server-primer.html) (dated 11 June 2026; "a living document of derived normative rules") | 2026-12-23 | the root node's context (sections 3 and 6.1), entry points (4.1), relative IRIs (4), `410` and redirects (5.1, 5.2), `ETag`, `Cache-Control: immutable` and `Vary: Accept` (2), ordering paths (4) |
| [ldes-client](https://github.com/KNowledgeOnWebScale/ldes-client) README (main branch), and its [releases](https://github.com/KNowledgeOnWebScale/ldes-client/releases) | 2026-12-16, README again 2026-12-23 | license (MIT), CLI options, saved state, `404` and `410` handling, `ldes:pollingInterval` replacing `--poll-interval`, version status (v0.6.2, 18 Nov 2026), no Docker image |
| ldes-client [`lib/ldes1/strategy/ordered.ts` at v0.6.2](https://raw.githubusercontent.com/KNowledgeOnWebScale/ldes-client/v0.6.2/lib/ldes1/strategy/ordered.ts) | 2026-12-23 | which relations count for ordering (`extractRelation`) |
| [SEMICeu/LinkedDataEventStreams PR 116](https://github.com/SEMICeu/LinkedDataEventStreams/pull/116), "First proposal for LDES2.0" | 2026-12-16 | open since 29 Oct 2026, ready for review 3 Dec 2026, described by its author as a discussion draft with breaking changes |
| ikigai-cli `crates/ikigai-web` at [`8b49a01`](https://github.com/ikigai-rs/ikigai-cli/tree/8b49a01d96f308a4cd8068f1f525ed85d70f091e/crates/ikigai-web): `src/entity.rs` (`EndpointHeader`), `src/lib.rs` (`cache_control_of`, `etag_of`, the `Vary` it adds) | 2026-12-23 | what the HTTP door sets itself and what an endpoint may ask for |
| ikigai-layers [PR 118](https://github.com/ikigai-rs/ikigai-layers/pull/118), "Serve RSS 2.0 from feed graphs with opt-in attribution", **open**, read at head `e91c1fc` | 2026-12-23 | `public_authors`: a name is public only when its author opted in; otherwise the feed is the author |
| ikigai-gonk `docs/design/feed-faces-and-the-atmosphere.md` at [`1f4e9f1`](https://github.com/ikigai-rs/ikigai-gonk/blob/1f4e9f1d60e78ab56096eca9183990d61df5d8f4/docs/design/feed-faces-and-the-atmosphere.md) (ledger #5007) | 2026-12-16 | the outbound faces of one graph |
| ikigai-log `docs/design/time-series-sources.md` at [`ad2103c`](https://github.com/ikigai-rs/ikigai-log/blob/ad2103c1c9e835128ec76bde200225a5a751674d/docs/design/time-series-sources.md) (ledger #5024) | 2026-12-16 | RDF Message framing, and where its reader lives |
| ikigai-linkeddata `docs/design/jelly.md` at [`4eb82a7`](https://github.com/ikigai-rs/ikigai-linkeddata/blob/4eb82a7c637a891e7971000974137798d6435a8e/docs/design/jelly.md) | 2026-12-16 | its LDES page profile deferral (check-by 2027-03-31), which waits on this note |
| this repository: `README.md`, `src/feeds/mod.rs`, `src/channel.rs`, `src/endpoints.rs`, `src/config.rs` | 2026-12-16, again 2026-12-23 | what a feed layer serves today, how it is cached, who may read it |

Not read, so not relied on: the LDES vocabulary page beside the 1.0.0 spec, and the W3C RSP
Community Group's [RDF Messages](https://w3c-cg.github.io/rsp/spec/messages.html) draft.

## Summary

- **Serve: yes, as a read-only face of feed layers that opt in to anonymous reading.** `public`
  is not that opt-in: it means a certificate may join. Each entry is a member and keeps its IRI,
  without its author's principal. Pages are fixed by count and by a constant byte limit, keyed by
  the feed epoch and the page's exclusive start. A full page never changes and says so. Pages are
  built from the channel index, as plain `entries` is. Only the head page hangs from the say
  thread. Serving persists nothing.
- **Order: `ldes:sequencePath ik:seq` alone.** `dcterms:created` can go backward, so it is not a
  `timestampPath`.
- **Version: LDES 1.0.** Add a 2.0 face when PR 116 (or its successor) is merged **and** an
  ldes-client release marks 2.0 stable. Check by 2027-06-30.
- **Conformance: a pinned ldes-client 0.6.2 in a `node:24` container**, against a fixture host
  the job starts itself, on relevant pull requests and by hand. Never a live host.
- **Consume: in ikigai-events, with a Rust client of its own,** not the ldes-client sidecar,
  because only a client inside the host can hold the bounds, the origin limit and the crash
  guarantee. Recommended, not built.
- **Overlap: an LDES view is one more face of the same stored entries** (ledger #5007's "one
  source, many faces"), and under 2.0 its page is the RDF Message Log that ledger #5024 reads.

## 1. Serve

### 1.1 What a feed layer already is, and what it is not

- Entries are append-only and never change: an entry is cacheable with no thread
  (`src/endpoints.rs:1892`). A channel has no retention, so an entry is never removed. Only a
  tuplespace's receipts expire.
- `ik:seq` is the entry's place in the layer's feed, from 1, with no gaps (`src/feed.rs:63`).
- **`dcterms:created` can go backward.** A channel's `say` stamps the entry with the clock it is
  given and checks nothing against the previous entry. The ordering guarantee at `src/host.rs:105`
  is about a tuplespace's lapses and receipts, not channels. A clock stepped back by NTP, or a
  host restored onto another machine, writes an earlier time after a later one.
- Plain `entries` and the entry metadata read the **channel index** (`channel.entries()`, each
  entry's stored Turtle by `channel.turtle(meta)`) and hang from the say thread
  (`src/endpoints.rs:1771`, `:1792`, `:1848`, `:1878`). A feed's `graph` and the Atom and `concept=` faces read
  `urn:layer:{layer}:source` in the feed kernel (`src/feeds/mod.rs:48`, `:206`). That answer
  depends on the say thread, so anything built from it inherits the dependency, even for entries
  that can no longer change. **Pages are therefore built from the channel index**, not from
  `:source`.
- The host has one feed epoch. A restored state directory keeps its old epoch until an operator
  runs `ikigai-layers epoch <state dir> --renew` before the host first opens (`README.md:1350`).
- **`public = true` does not mean anonymous.** It means "a feed that says `public = true` may be
  read by a certificate nobody enrolled", and advertised for joining through the lobby
  (`README.md:564`, "Public layers and joining"). Every read today is by a certificate.
- **An entry carries its author's principal** in `prov:wasAttributedTo`, a participant IRI. PR 118
  (open) adds `public_authors`: a name is public only after its author opts in, and otherwise
  the feed's label is the author.

How that maps onto LDES 1.0:

| LDES 1.0 needs | The layer has |
| --- | --- |
| Members that are never updated or removed, each named by an IRI | entries, `urn:layer:{layer}:entry:{id}`, immutable, kept forever on a channel |
| An order that never goes backward: `ldes:timestampPath`, or `ldes:sequencePath` alone (section 4.1 allows either) | `ik:seq`, gapless and strictly increasing. Not `dcterms:created`, which can go backward |
| Immutable pages a client fetches once; a mutable page revalidated by `ETag` | pages that fill once and stay full; the head hangs from the say thread; the door's strong `ETag` |
| A client that resumes from its own saved state | the client keeps it; the host keeps nothing per reader |

### 1.2 Who may read: anonymous reading is its own setting

An LDES client cannot present a client certificate from its CLI; it sends HTTP Basic credentials
at most (`--basic-auth`). So in version 1 the LDES face is for **anonymous** readers, and that
needs its own opt-in.

**Recommendation (Decision 1):** a new feed option, `anonymous = true`, refused without
`feed = true`, and independent of `public`. `public` keeps its meaning (joining). A feed may be
`anonymous` without being `public` and the other way round.

- **Only an `anonymous` feed is served at the LDES paths.** The door grants an anonymous request
  `urn:cap:layer:stream:{layer}` only, a capability that reads the LDES resources of that one
  layer and nothing else (not `graph`, not `entries`). A certificate that holds
  `urn:cap:layer:read:{layer}` may read the LDES resources of any feed it may read, `anonymous`
  or not, with its pages cached `private`.
- **A non-`anonymous` layer and an absent one answer the same.** An anonymous request for either
  gets `404` with the body `no event stream at this address`, the same bytes for both, naming no
  layer and no epoch. Neither the status, the body, the headers nor the timing (both answered
  before any channel is opened) says which it was.
- **When `anonymous` is removed,** the host answers the `404` above from its next open. Pages
  already handed out cannot be recalled: a shared cache may serve a full page until its
  `max-age` runs out. That is why a full page carries `max-age=86400` (one day), not a year:
  withdrawal reaches every honest cache within a day. The README must say so beside the option.

### 1.3 Attribution: no principal on a page

A page served to an anonymous reader must not carry a principal. **Recommendation:** a page
carries each entry's stored triples **minus** `prov:wasAttributedTo`. The stream's root node
names the feed as `dcterms:publisher` (its label, a literal), which is the PR 118 rule "otherwise
the feed is the author" applied to the whole stream.

Per-author names from `public_authors` are **not** put on pages in version 1. A full page is
immutable; if it carried a name, a later opt-in could not add it, and a withdrawal could not
remove it from copies already cached for up to a day, or from replicas forever. Withdrawal must
work, so names stay off immutable bytes. If a consumer asks for author names (a deferral below),
they go on a mutable resource, `urn:layer:{layer}:stream:author`, revalidated on every read, and
a withdrawal removes the name from it at the next read.

### 1.4 The resource map

Names are singular, the type comes first, and every key is named, as for `entry:{id}`. `{after}`
is the `ik:seq` before the page's first member (0 for the first page).

| Resource (kernel) | HTTP path | Verb | Answers | Capability | Holds state | Cacheable |
| --- | --- | --- | --- | --- | --- | --- |
| `urn:layer:{layer}:stream` | `/ldes/{layer}/stream` | Source | the root node and entry point: the `ldes:EventStream`, its `ldes:sequencePath ik:seq`, `ldes:pollingInterval`, `dcterms:publisher`, `tree:view`, and one relation to the first page of the current epoch | `urn:cap:layer:stream:{layer}` or `urn:cap:layer:read:{layer}` | no: computed from configuration and the epoch | mutable; the door's `ETag`; `no-cache` |
| `urn:layer:{layer}:page:epoch:{epoch}:after:{after}` | `/ldes/{layer}/page/epoch/{epoch}/after/{after}` | Source | a `tree:Node` with its members, and a `tree:GreaterThanRelation` to the next page when this one is full | the same | no: a window over the channel index | a full page: `public, max-age=86400, immutable`. The head: `no-cache` |
| the channel index and stored entries | none | (existing) | what pages are built from | (existing) | **yes**, unchanged: `<state>/…` as today | (existing) |
| the feed epoch | none | (existing) | the `{epoch}` key | (existing) | **yes**, unchanged: `<state>/feed.epoch` | (existing) |

The replica's resources are in [section 4](#4-consume-replicating-a-remote-ldes-into-the-store).

**Node IRIs are relative (Decision 3).** The primer says "You SHOULD use relative IRIs when
referring to other pages" (section 4). A page names its next page as `<100>` (the last path
segment), and the stream names its first page as `<page/epoch/{epoch}/after/0>`. So no `base`
URL is configured and none is written into an immutable page: a change of host name or mount
changes no page's bytes. Members link from the stream, which a page names as
`<../../../../stream>`. Member IRIs stay as `urn:layer:…` names: LDES uses a member's IRI only
to remember what it has emitted, and never dereferences it.

Relative IRIs rule out **N-Triples and N-Quads**, which allow absolute IRIs only. The faces are
Turtle and JSON-LD, both of which ldes-client must accept.

### 1.5 The root node and a page, as served

The stream resource is the root node. The primer requires the root to link the stream to the view
with `tree:view` and to carry the stream's context (sections 3, 4.1 and 6.1), with at most one of
each property. Everything that is configuration lives here, on a mutable resource:

```turtle
# GET /ldes/news/stream   (prefixes omitted)
<> a ldes:EventStream , tree:Node ;
    ldes:sequencePath ik:seq ;
    ldes:pollingInterval 60 ;
    dcterms:publisher "News of the collaboration" ;
    tree:view <> ;
    tree:relation [
        a tree:GreaterThanRelation ;
        tree:path ik:seq ;
        tree:value 0 ;
        tree:node <page/epoch/5f0c9e3a1b2d4c6e8f0a1b2c3d4e5f60/after/0>
    ] .
```

A full page carries no configuration, only what the entries and the epoch fix:

```turtle
# GET /ldes/news/page/epoch/5f0c…/after/0
<../../../../stream> tree:member <urn:layer:news:entry:01m4hhr0z80000000000001> , … .

<> a tree:Node ;
    ldes:immutable true ;
    tree:relation [
        a tree:GreaterThanRelation ;
        tree:path ik:seq ;
        tree:value 100 ;
        tree:node <100>
    ] .

<urn:layer:news:entry:01m4hhr0z80000000000001> a ik:Message ;
    ik:body "…" ;
    dcterms:created "2026-10-10T00:00:01.000Z"^^xsd:dateTime ;
    ik:seq 1 .
```

There is no `prov:wasAttributedTo` (section 1.3). The relation's `tree:path` is `ik:seq`, the
declared `sequencePath`, so ldes-client counts it for ordering (below). A head page has no
relation and no `ldes:immutable`: the primer says not to write `false`.

**JSON-LD uses a fixed context (Decision 5).** The layer's egress context prunes every term it
does not define (`README.md:1049`), so it would remove the `tree:` and `ldes:` triples. The LDES
face compacts with a fixed context of its own, `src/feeds/ldes.context.jsonld`, as `graph` uses
`src/feeds/graph.context.jsonld` (`src/feeds/mod.rs:41`), and it does not prune. Pruning the
members' own terms would make the JSON-LD face answer different members' triples from the
Turtle face; the members are already bounded by the layer's closed shapes.

### 1.6 Order: sequence alone

The stream declares **`ldes:sequencePath ik:seq` and no `ldes:timestampPath`**. LDES 1.0 section
4.1 allows a sequence path alone, and the primer says it "MAY be used as an addition, or as an
alternative" (section 4). A `timestampPath` would promise that no member is added earlier than
the latest one, which `say` does not ensure (section 1.1).

This matches what ldes-client 0.6.2 does. In `ordered.ts`, the primary path is the timestamp path
whenever one is declared, and `extractRelation` skips every relation whose path is not the
primary one. So with both declared, our `ik:seq` relations would not count for ordering. With
the sequence path alone, they do. The cost: the client's `--after` and `--before` filter "by
timestamp" and take dates, so with no timestamp path they do not apply. The conformance job
(section 3) does not use them.

The alternative is a stamp that never goes backward: `say` would stamp
`max(clock, previous created + 1 ms)` under the write lock. **Recommendation: no.** It changes
what every entry records about time, for every reader, to suit one face. If a consumer needs
`--after`, revisit it (a deferral below).

### 1.7 Page bounds and the page size limit

An immutable page must answer the same members every time, whatever the configuration becomes.
So a page boundary is a function of stored entries and two **constants of the view**, never
configuration:

- **At most 100 members** (`PAGE_MEMBERS`).
- **At most 4 MiB of member Turtle** (`PAGE_BYTES`), measured over each entry's stored bytes,
  which never change. A page closes before the member that would take it past 4 MiB; a member
  larger than 4 MiB alone is a page of its own.

The earlier draft's "1.8 MiB at most" was wrong. A stored entry is not bounded by
`entry_max + 2048`: escaping can grow a literal about six times (`README.md:127`), prefixed
names are written out in full, and `entry_max` may be up to 1 MiB (`src/config.rs:54`). So a
count alone does not bound a page.

**The size limit and its refusal.** The LDES face requires `[entries] max_bytes`; a host that
enables it without one is refused when it opens: ``LDES pages need `[entries] max_bytes`: a page
is bounded by the largest stored entry, and this host sets no bound``. Then no page passes
`max(4 MiB, max_bytes)` of members, at most 16 MiB plus the page's own few triples. An entry
stored before a budget was set can still be larger. A page holding one is refused, every time,
as `over-budget` (`413` at the door): ``entry 812 of layer `news` is 23 MiB stored, over this
view's page limit of 16 MiB; it cannot be served as an LDES member``. The text names the entry,
not the reader, and says what cannot be done.

**`{after}` is no longer a multiple of 100.** The host finds page boundaries by walking the
stored sizes from the start of the epoch. It keeps them in memory, extends them on each `say`, and
rebuilds them at open (one size read per entry; **(unverified)** that the store can read a
stored entry's size without reading it). They are never persisted. An `{after}` that is not a
boundary of the current epoch answers `404`, like a page of another epoch.

**Changing either constant changes every boundary.** That is a new view, so it would add a key
(`page:epoch:{epoch}:size:{n}:after:{after}`) and a new path; the old pages would answer `404`
(Decision 4). Version 1 fixes both and leaves them out of the key.

### 1.8 What is cacheable, and what a new entry cuts

The HTTP door is ikigai-cli's `ikigai-web`. It computes a **strong `ETag` from the bytes** of
every read (`etag_of`) and answers `304` to a matching `If-None-Match` itself. An endpoint
cannot set `ETag`. It may ask for `Cache-Control` (which **replaces** the value the door projects
from the answer's expiry) and `Vary` (which is **added** to the door's own), by answering an
entity envelope (`entity.rs`, `EndpointHeader`). Without one, a cacheable answer with no expiry
is projected as `public, no-cache` (`cache_control_of`). When credentials shaped the answer, the
door drops `public` and adds `private` itself. The door already adds `Vary: Accept` to a
negotiated read with more than one face, which the primer asks for (section 2).

| Answer | Kernel | HTTP |
| --- | --- | --- |
| a full page | `cacheable()` with no thread, like an entry | the door's `ETag`; the endpoint asks for `Cache-Control: public, max-age=86400, immutable`; `ldes:immutable true` in the body |
| the head page | `cacheable().depends_on(say thread)`, like plain `entries` | the door's `ETag` (a hash of the bytes, so it changes exactly when the page does) and `304`; `Cache-Control: public, no-cache` as projected |
| a page past the head | not a boundary yet: `404` | `404`. A client reaches the next page only through a relation, which a head page does not have |
| the stream (root node) | `cacheable().depends_on(say thread)`: its relation names the current epoch, and its context is configuration read at open | the door's `ETag`, `public, no-cache` |
| a page of another epoch, or an `{after}` that is not a boundary | `not-found` | `404`, naming the current epoch to a reader who may read the layer, and the bare `404` of section 1.2 to an anonymous one |
| anything over the page size limit | `over-budget` | `413`, section 1.7 |

**A new entry cuts one thing: the say thread.** That is already the case. Under it hang the head
page and the stream. On the publish that fills the head, its range is recomputed as a full page
with no thread, and the next page starts empty as the new head. No full page depends on the say
thread, so a publish never evicts one.

### 1.9 The epoch is a precondition of immutable pages

A restore numbers entries again from the backup's head. Pages keep their meaning only if the
restored directory gets a new epoch **before the host first opens**: `ikigai-layers epoch <state
dir> --renew`. The host cannot detect a missed renewal. If it is missed, the same
`page:epoch:{epoch}:after:{after}` names other members than the copies caches hold for a day and
replicas hold forever. So the README section on serving LDES must list the renewal as a step of
every restore, and the restore procedure must link to it. B1 cannot close without that text.

### 1.10 Retention

A channel keeps every entry, so the stream states **no** `ldes:retentionPolicy`. Under 1.0, a
stream with no policy promises that every member is available, which is true. If channel
retention is ever built, the view must state it on the root node with `ldes:fullLogDuration`.
The primer computes retention windows against the `timestampPath` value, which this stream does
not have, so retention would also reopen section 1.6.

### 1.11 Scope of version 1

- **Feed layers with `anonymous = true` only,** for anonymous readers; any feed for a certificate
  that may read it. A plain channel's entries are not one shared copy, and its writers are its
  participants, so it is deferred.
- **Tuplespaces are out of scope.** Their tuples are taken and their receipts expire.
- **No `tree:shape`.** `urn:layer:{layer}:shapes` is not served over anonymous HTTP, and the
  client would try to dereference it.

## 2. Version: 1.0 now, 2.0 on a trigger

| | LDES 1.0 | LDES 2.0 (PR 116) |
| --- | --- | --- |
| Status | released 1.0.0, 9 May 2026 | open PR; its author calls it a discussion draft, not meant to be merged as is, with breaking changes |
| Reference client | "LDES 1.0 support is stable" | "experimental", may change incompatibly in any release |
| Pages | TREE nodes; members found through `tree:member` | each page is an RDF Message Log, one message per member; `ldes:page`, `ldes:relation`, `ldes:member` |
| Relations | `tree:GreaterThanRelation` and others, with `tree:path` and `tree:value` | one relation per target page, with `[from, until)` bounds (`ldes:sequenceFrom`/`sequenceUntil`) |
| Retention | on the root node; old policy classes still accepted | on the stream; old policy classes removed |
| Our fit | direct (section 1) | also direct: a page is `[after + 1, next after + 1)` |

**Recommendation: build 1.0** (Decision 2). **Trigger for 2.0:** the 2.0 text is merged into the
specification **and** an ldes-client release notes its 2.0 support as stable. Then add a 2.0
face over the same page bounds and keys; only the serialization and the relation terms change.
Check by 2027-06-30. Two points of 2.0 are open upstream: RDF Messages has no media type yet,
and `ldes:memberPath` may be renamed. Both block a stable 2.0 face.

## 3. Conformance: the reference client in CI, in a container

**The claim to prove:** ldes-client can replicate our view from scratch, resume from its saved
state without repeating a member, and see a new entry while it follows.

**The setup.** There is no published ldes-client image: v0.6.2 removed the Dockerfile. The job
uses the official `node:24` image, pinned by digest, and installs `ldes-client@0.6.2` from a
`package-lock.json` committed under `tests/ldes/`. The host is a fixture binary built from this
repository (`examples/ldes_fixture.rs`). It opens a `Host` over a temporary state directory with
one `anonymous` feed layer, and serves the LDES paths over **plain HTTP** with a small HTTP/1.1
loop on the standard library, adding no dependency. Plain HTTP is allowed because node IRIs are
relative and nothing names a scheme; if Decision 3 chooses a configured `base` instead, the
fixture sets `http://fixture:8080` through a test-only constructor, never through `layers.toml`,
and the HTTPS rule of the configuration stays. The fixture's stream declares
`ldes:pollingInterval 1`, which **replaces** the client's `--poll-interval` (ldes-client README).
A control path, `POST /control/say`, exists only in the fixture. Both containers share a Docker
network created for the job. Nothing runs against a live host, and nothing leaves the runner
except the npm install.

| Step | Command (in the node container) | Passes when |
| --- | --- | --- |
| 1. Seed | the fixture starts with 250 small entries: two full pages of 100 and a head of 50 | the fixture answers `/ldes/news/stream` |
| 2. Replicate from scratch | `ldes-client $URL -o ascending --save /state/s.json` | 250 distinct members, `ik:seq` 1 to 250 in ascending order; the fixture's access log shows each full page fetched once |
| 3. Resume | `POST /control/say`, then the same command again | exactly one member, `ik:seq` 251; full pages not fetched again; head revalidated with `If-None-Match` |
| 4. Unchanged | the same command again, no publish | zero members; the head answered `304` |
| 5. Follow | `--follow` in the background, then 60 publishes, crossing the 300 boundary | 60 new members within 30 seconds (the stream's 1 second interval), ascending, no repeats; page `after/200` now served as `immutable` |
| 6. Restore | `ikigai-layers epoch <state> --renew` on a stopped fixture, restart, run with the old state | the client stops with an error at the old-epoch page (Decision 4), and a run with `--start-fresh` replicates again |
| 7. Large entry | a seeded entry with 5 MiB of escaped body | it is a page alone, and the pages either side of it are full at fewer than 100 members |

No step uses `--after` or `--before`, which need a timestamp path (section 1.6).

A plain Rust test runs beside it on every CI job, with no container. It checks the invariants the
client depends on. A full page answers the same bytes before and after later publishes and after
a change of `polling_interval` or of the feed's label. The head's bytes change on every publish and
on nothing else. Following the relations from the root reaches every `ik:seq` exactly once. A
publish evicts no full page. An anonymous request for a non-`anonymous` layer and for an absent
one answers the same status and bytes. No page contains `prov:wasAttributedTo`.

**When it runs (Decision 6).** This repository has no scheduled workflow, and this job does not
add one. It runs on pull requests that touch `src/feeds/`, `src/endpoints.rs` or `tests/ldes/`
(a `paths:` filter), and by hand (`workflow_dispatch`).

## 4. Consume: replicating a remote LDES into the store

**Recommendation: build it in ikigai-events, not here** (Decision 7). ikigai-events is
"Events, streams and resources for ikigai: the shared identifiers, and subcrates for specific
bridges". An LDES consumer is a bridge: an `ikigai-events-ldes` subcrate. A layer holds what its
participants write, admitted by its own shapes. A replica holds what someone else published,
admitted by their rules. ikigai-linkeddata keeps what both sides share: the `ldes:` and `tree:`
terms, and later the RDF Message framing reader (section 5).

### 4.1 Which client: a Rust client, not the sidecar

The ldes-client sidecar keeps its own state file, does its own fetching, and has no byte, page,
member or time limit. Piping its output into the host would lose all of this:

- **The crash guarantee.** Its state and our graph are written by two processes. A crash between
  them leaves the replica with members the state does not know of, or the reverse.
- **The bounds.** Nothing stops a remote page of a gigabyte or a stream of endless pages before
  the host sees a byte.
- **The origin limit.** It follows every `tree:node` it is given, to any host.

**Recommendation: a Rust client inside ikigai-events-ldes,** fetching through the host's
outbound capability, so that each of these holds. The reference client stays the
conformance oracle for our **serving** face (section 3).

### 4.2 Names and state

| Resource | Holds state | What |
| --- | --- | --- |
| `urn:replica:name:{name}` | **yes** | the replica graph: every member's triples. `{name}` is the host's own key (`[[replica]] name = "rail-stations"`, `url = "https://…"`). The remote IRI is recorded as `prov:wasDerivedFrom` and is never a key |
| `urn:replica:name:{name}:graph:{hash}` | **yes** | a member's own named graph, kept apart (below). `{hash}` is the SHA-256 of the remote graph IRI |
| `urn:replica:name:{name}:state` | **yes** | the client's state: format version, the stream's remote IRI, the frontier of mutable pages with their `ETag`s, the immutable pages already read, the last `sequencePath` or `timestampPath` value and the members that share it, and the counters below |
| `urn:replica:name:{name}:status` | no: computed from state | the replica's health, as plain text and RDF: running, stopped and why |
| `urn:cap:replica:read:{name}` | | read the replica graph and its named graphs |
| `urn:cap:replica:write:{name}` | | held only by the replicator's own principal, never by a participant |
| `urn:cap:net:fetch:origin:{origin}` | | outbound GET to one origin (scheme, host, port), narrowed from the replica's `url` |

### 4.3 Trust rule

**Remote triples are data.** They stay in the replica's graphs and are never read as
configuration, capability, shape or grant. They may name any subject, including `urn:layer:…`
and `urn:cap:…` IRIs; that never affects those resources, because nothing outside
`urn:replica:name:{name}…` ever reads them. A read that joins a replica with a layer sees the
replica's triples as the replica's, by graph.

- **Blank nodes** are skolemized when stored, to
  `urn:replica:name:{name}:bnode:{hash}`, `{hash}` over the member IRI and the blank node's label
  in the RDFC-1.0 canonical form of that member's triples. The same member fetched again gives
  the same IRIs, and two members never share one.
- **A member's own named graph** (the 1.0 extraction includes it) is stored as
  `urn:replica:name:{name}:graph:{hash}`, with one triple in the replica graph recording the
  remote graph name. It is never merged into the replica graph and never becomes a graph name of
  ours.

### 4.4 Bounds

Each is configured per replica, with these defaults, and each refused by name when exceeded:

| Bound | Default | On exceeding |
| --- | --- | --- |
| bytes per page | 16 MiB | the page is not parsed; the run stops; status names the page and the size |
| pages per run | 1,000 | the run commits what it has and ends; the next run resumes |
| bytes per run | 256 MiB | as pages per run |
| time per fetch | 30 seconds | the fetch fails; retried as the 1.0 spec's retryable statuses are |
| time per run | 10 minutes | as pages per run |
| triples per replica | 10,000,000 | the run stops before committing the batch; status says the replica is full |
| redirects per fetch | 3, same origin only | the run stops; status names the target |

### 4.5 What the client does when the remote misbehaves

| Event | Action |
| --- | --- |
| `410` on a page | as the 1.0 spec says: the page has no members and no relations; that branch ends. Status records it; members already stored stay |
| `404` or another error on a page | the run stops; state is not advanced past it; status names the page. The next run tries again |
| a redirect | followed only to the same origin and at most 3 times; any other target stops the run |
| an immutable page answers different bytes | never seen in normal operation, since it is not fetched again. If it is fetched again (after a reset of our state) and its members differ, the rule below applies to each |
| a member IRI seen again with other triples | the first version stays. The repeat is not stored, and is counted and named in status as a remote fault. Members are immutable under 1.0 |
| a remote reset (the root names other pages, our frontier answers `404`, or sequence values go back) | the replica stops and keeps its graph and state. An operator runs `replica reset {name}`, which drops the graphs and the state in one commit and starts fresh |

### 4.6 State and graph commit together

A batch is what one run read since its last commit (the 1.0 spec: a pipeline should wait for the
end of a run before committing). The batch's quads and the new state are written in **one store
transaction**, the state being triples in `urn:replica:name:{name}:state`. If the store cannot
write two graphs in one transaction **(unverified)** for the store ikigai-events uses, the order is
quads first, then state, and replay is harmless: a member already stored is skipped by the rule
above, so a batch applied twice stores it once. After the commit the client cuts one thread,
`urn:replica:name:{name}`, from which every read of the replica hangs. Nothing is cut per member.

## 5. Overlap with ledger #5007 and ledger #5024

- **Ledger #5007 (feed faces from one graph).** That note's rule is that every outbound face
  reads one source, not a copy of the mapping. The LDES view follows it: its pages are windows
  over the same stored entries the feed's `entries` reads, through the channel index, not a copy.
  **So yes: an LDES view is one more face of the same graph**, with two differences. Its members
  are the entries as stored (the layer's own vocabulary), not the `rss:item` lift, because a
  data-space consumer wants the data and a feed reader wants the lift. And it reads the index
  rather than `:source`, so that full pages carry no thread. PR 118 (open) applies the same
  attribution rule to the RSS face that section 1.3 applies here.
- **Ledger #5024 (RDF Time Series Sources).** Its note plans a restricted reader for Turtle RDF
  Message framing in ikigai-linkeddata, and a local parser probe failed at the first `MESSAGE`
  line (`time-series-sources.md`, section 6). Under LDES 2.0, a page is an RDF Message Log and a
  member is one message. The 2.0 face would use the same framing writer, and the consumer the
  same reader. That is one more reason to wait for 2.0 to stabilize instead of writing a second
  framing.
- **Jelly (ikigai-linkeddata `jelly.md`).** It defers an LDES page profile to this note, check by
  2027-03-31. A Jelly page is a 2.0 page format, so it follows the 2.0 trigger.

## 6. Upgrade from older versions

- **What serving persists: nothing.** No file, column or key is added to the state directory.
  Page boundaries live in memory and are rebuilt at open. So a host that upgrades, or downgrades,
  needs no migration, and a backup is unchanged.
- **An older host given a newer configuration** sees `anonymous = true` and refuses it at open as
  an unknown key, naming it, as it does every unknown key today **(unverified** for this option;
  B2 adds the test). It never serves a feed anonymously by accident.
- **A newer host given an older configuration** has no `anonymous` key, so it serves no LDES face
  to anonymous readers. A certificate that may read a feed can read its LDES face from the
  upgrade on.
- **A page-size change** (either constant of section 1.7) is a new view: a new key segment and new
  paths, and the old paths answer `404`. A client with saved state stops loudly and is started
  again with `--start-fresh`. The change goes in the CHANGELOG as breaking for LDES readers.
- **The consumer's state is versioned.** `urn:replica:name:{name}:state` carries
  `format 1`. A newer replicator reads every older format, writes its own, and refuses a newer
  one by name (``replica `rail-stations` has state format 2, and this host reads up to 1``),
  without touching the graph.

## 7. Build items

Each item is bounded. None is filed before the decisions below.

| # | Item | Bound | Done when |
| --- | --- | --- | --- |
| B1 | The `stream` and `page:epoch:{epoch}:after:{after}` resources, built from the channel index, in `src/feeds/` | about 500 lines, the Rust invariant test of section 3, Turtle and JSON-LD under a fixed context, no new dependency | the invariant test passes; the README states the anonymous rule, the one-day withdrawal and the epoch renewal as a restore step (section 1.9) |
| B2 | Configuration: the feed option `anonymous`, the requirement of `[entries] max_bytes`, and `[ldes] polling_interval` (default 60 seconds) | one feed option and one table in `layers.toml`, with a test for each refusal | a host with no `anonymous` feed serves no anonymous LDES resource; each refusal names its key |
| B3 | Routes in the HTTP door for `/ldes/{layer}/stream` and `/ldes/{layer}/page/epoch/{epoch}/after/{after}`, granting an anonymous request `urn:cap:layer:stream:{layer}` only | route entries and a capability mapping in ikigai-cli's `serve`; no header code, since `ikigai-web` already computes the `ETag`, answers `304`, adds `Vary: Accept` and accepts an endpoint's `Cache-Control` | the conformance job passes against the door, and a full page's response carries `immutable` |
| B4 | The conformance job of section 3 | one workflow job (pull request `paths:` filter and `workflow_dispatch`), a fixture example, a pinned lockfile and image digest | steps 1 to 7 pass in CI |
| B5 | Plain-text refusals: the anonymous `404`, an old-epoch or unknown page, a page over the limit, a host without `max_bytes`; following ACCESSIBILITY.md | the messages and a test for each | each says what happened and what to do, in the words of section 1 |
| B6 | The consumer, in ikigai-events (section 4) | a separate item in that repository, after Decision 7 | not scoped here |

## Deferrals

Each has a trigger someone can observe, and a date by which it is looked at again whether or not
the trigger fired.

| Deferred | Trigger | Check by |
| --- | --- | --- |
| LDES 2.0 face (RDF Message Log pages, `[from, until)` relations) | the 2.0 text is merged into SEMICeu/LinkedDataEventStreams **and** an ldes-client release note marks 2.0 stable | 2027-06-30 |
| Jelly pages | the 2.0 face exists and ikigai-linkeddata's Jelly face has passed its own acceptance gates | 2027-03-31 (the Jelly note's date) |
| A members-only stream over HTTP (a bearer token, with a `## Tokens` design) | a collaboration files a ledger item asking for a members-only stream | 2027-03-31 |
| Author names from `public_authors` on a mutable `stream:author` resource | PR 118 is merged **and** a consumer files a ledger item asking for names | 2027-03-31 |
| A `timestampPath` (and a stamp that never goes backward) | a consumer files a ledger item needing `--after`/`--before` or time-based retention | 2027-06-30 |
| Plain channels (not feeds) as streams | a ledger item asks for one, with a per-reader cache design | 2027-06-30 |
| `tree:shape` with the layer's closed shapes | the door serves `urn:layer:{layer}:shapes` anonymously | 2027-03-31 |
| `ldes:fullLogDuration` retention | a ledger item for channel retention is filed | 2027-06-30 |
| Tuplespace feeds as versioned members | a ledger item asks for task state as a stream | 2027-06-30 |
| Latest-version materialization of a replica | the first replica of a stream with `ldes:versionOfPath` is configured | 2027-06-30 |
| The Rust client of section 4.1 | Decision 7 is taken and the B6 item is filed in ikigai-events | 2027-03-31 |
| Sending the upstream feedback of section 8 | B1 and B4 are merged and step 6 (restore) has been seen with the client | 2027-03-31 |

## 8. Feedback drafted for upstream (not sent)

These are drafts only. Nothing was posted. Sending any of them is Decision 8.

1. **To the specification (and PR 116):** a publisher restored from a backup numbers members again.
   Neither 1.0, the primer nor the 2.0 draft says how a server announces "this stream was reset:
   start fresh" in a way that is different from a page being gone. The primer's `410` makes a
   client treat the page as empty and stop following that branch without an error. A `404` stops
   it at that page on every run. A reset signal on the root node would let a client start fresh
   on purpose.
2. **To ldes-client:** the README says both that ETag revalidation is not implemented for 2.0 and
   that it applies to 2.0. A publisher designing its head page needs to know which is true. And
   the README could say that `--after` and `--before` apply only when the stream has a
   `timestampPath`, which `ordered.ts` implies.
3. **To PR 116:** sequence ranges map onto `ldes:sequenceFrom`/`sequenceUntil` directly. A worked
   example of a range-keyed log, besides page-numbered logs, would help publishers whose order key
   is a sequence rather than a page number.

## Decisions for Brian

Each has a recommendation.

1. **Who may read.** Serve the LDES face anonymously only for feeds with a new `anonymous = true`,
   independent of `public` (which keeps meaning "may join"), with a non-`anonymous` layer and an
   absent one answering the same bare `404`, and full pages cached for one day so a withdrawal
   reaches caches within a day? Recommended: yes.
2. **Version.** LDES 1.0 now, 2.0 on the trigger of section 2? Recommended: yes.
3. **Node IRIs.** Relative node IRIs, as the primer advises, with no `base` configured and the
   N-Triples face dropped, or a configured HTTPS `base`? Recommended: relative. A `base` inside
   immutable pages would make a change of host name a new view.
4. **Old pages.** A page of another epoch, an unknown boundary, or a retired page size answers
   `404` (the client stops loudly until run with `--start-fresh`), not the primer's `410` (the
   client treats the page as empty and silently follows nothing more)? Recommended: `404`. The
   primer's `410` is for pages whose members stay reachable elsewhere in the same stream, which a
   reset does not give.
5. **JSON-LD context.** A fixed context for this face, not the layer's egress context, and no
   pruning? Recommended: yes.
6. **CI.** Run the container job on pull requests that touch the face and by hand, with no
   schedule? Recommended: yes, with the lockfile and image digest pinned.
7. **Consumer.** In ikigai-events as `ikigai-events-ldes`, with shared terms in
   ikigai-linkeddata, and a Rust client rather than the ldes-client sidecar? Recommended: yes to
   both; the sidecar cannot keep the bounds, the origin limit or the crash guarantee.
8. **Upstream feedback.** Send any of section 8? Recommended: item 1 only, after the deferral's
   trigger, and by a person, not a worker.
9. **Order.** `ldes:sequencePath ik:seq` alone, rather than a stamp that never goes backward?
   Recommended: sequence alone.
10. **Attribution.** No principal and no per-author name on pages, the feed as `dcterms:publisher`
    on the root? Recommended: yes.
