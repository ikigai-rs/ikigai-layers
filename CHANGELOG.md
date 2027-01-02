# Changelog

## Unreleased

### Upgrade from older versions

Runtime configuration writes use `<config>/.change/` as a private journal. A published
change is finished when a newer host opens the configuration. An older host ignores that
journal: finish the change with a newer host, or remove `.change/` to keep the files currently
on disk, before going back. If recovery reports newer edits, follow its instructions to keep
those edits or restore the files the change expects. Configuration opens and writers coordinate
with a bounded lock; retry if another program is writing. On Unix the lock is on the directory.
The Windows fallback uses a lock file in the configuration directory and removes it when it
created the file. Opening a read-only directory is not yet supported there; a preexisting lock
file is kept.

A `layers.toml` without `collab` under `[admin]` works as before. An older host refuses the
new `collab` key at its next start (`[admin] has no key`): remove the key before going back to
an older release.

### Added

- A collaboration's manifest and its mounts are written while the host runs (ledger #4309):
  Sink on `urn:layers:collab:name:{collab}` replaces the manifest, Sink and Delete on
  `urn:layers:collab:name:{collab}:mount:layer:{layer}` write one mount and keep the rest of
  the file, comments included. Each needs `urn:cap:layers:admin:collab:name:{collab}`, given by
  the new `collab` key of `[admin]` in `layers.toml`, and `if=<revision>`; `check=true` writes
  nothing. The answer names each resource changed or unchanged, each grant's capabilities
  added and removed, the revision, and a restart only when one is needed.
- `Host::change` is `Host::apply_change` reporting what changed, with a check-only mode on the
  same path. A change that changes no file now writes nothing, the derived pair included. Its
  `ChangeError` says where a refusal was raised (`ChangeKind`: stale, busy, refused or host),
  and a write answers by that kind, never by the words of the sentence: a failure of the host
  itself, such as a read-only `collabs/` or a linked manifest, is an endpoint error, not the
  caller's body.
- A mount write takes a manifest the host accepts in any form: `mount = []` and a list of inline
  tables become `[[mount]]` tables. It keeps CRLF line ends, a byte order mark, and the comment
  that heads the file when the first mount is deleted. A JSON body that names a key twice is
  refused, as TOML refuses it, and a refusal cuts each line at 500 characters and writes control
  and invisible characters escaped.
- `toml_edit` 0.22 (MIT OR Apache-2.0) is a new dependency of the `host` feature, to keep a
  manifest's comments and order when one mount is written.

### Changed

- `Host::apply_change` checks and commits a batch of configuration files through the journal.
  It derives grants and clients after installation. Layer definition changes are stored but
  need a restart before the host serves them. Deleting a configuration file is not supported
  yet. A hand edit made between the last disk check and the renames is lost; stop other editors
  while a runtime write is in progress.
- When onboarding cannot write because a pending configuration change conflicts with a newer
  edit, or another program holds the configuration, its status answers the reason as `error`.
  What is in force stays as it was.

## 0.14.4

### Upgrade from older versions

Nothing stored changes, and no configuration needs an edit. Only a new write is held to the
maximums below. Stored entries are not held to them
(`tests/parsed_max.rs::an_entry_stored_past_the_maximum_still_reads_and_opens`). A client whose
write is now refused shortens the IRIs its prefixes or JSON-LD terms stand for, writes fewer
names, or sends smaller entries.

### Changed

- `say` and `out` refuse, as `invalid-argument` on `content`, a write that comes to more than 512
  times the layer's `entry_max` once parsed, at least 8 MiB and at most 32 MiB
  (`channel::parsed_max`). Every name is counted in full, wherever a prefix or a term wrote it
  short, and each triple counts 256 bytes more. JSON-LD is counted from its text, before the
  parse, by an estimate that errs high; Turtle's prefixes, base and open brackets are checked
  before the parse and its triples as they are read. The counts are ikigai-rdf 0.7.3's
  `ParsedBytes` and `check_json_ld_expansion`, which this release requires.
- On a layer whose `entry_max` is 512 KiB, that refuses JSON-LD of many short values from about
  115 KB, depending on its context: short tags from about 130 KB when a term has a language
  map, readings such as `12.34` from about 190 KB, and numbers of one digit from about 65 KB.
  Send such an entry as Turtle, which is counted as it is read, or as several entries. Layers
  with an `entry_max` of 64 KiB or less take all of these up to that size, but for the last
  1 KB of one-digit numbers.
- A scoped `@context` counts again for each value it applies to, about 2 to 3 KiB for each of
  its terms, so on a default layer one of 12 terms is refused from about 200 such values. Define
  those terms in the entry's own `@context`, or send the entry as Turtle.
- `say` and `out` refuse, the same way, an entry or a tuple that would be stored as more than 8
  times the layer's `entry_max`, and never less than 64 KiB (`channel::stored_max`): the host
  escapes literals and writes in full the names it has no prefix for. The refusal gives both
  sizes. Where `entries.max_bytes` is set and smaller, it applies instead, now to `out` too.
  This is checked before the layer's shapes are.
- A host admits one write at a time, on whichever of its layers, from before `content` is parsed
  until the entry is stored, in the order the writes arrived. Reads, takes and settles do not
  wait for it, and a request that is dropped before it ends gives up its place.
- `rdf::parse_turtle` refuses Turtle whose prefixes, base and open brackets hold together more
  than 64 MiB, or 64 times the text when that is more. It does not count triples, since it also
  reads what the host stored. The host writes neither a base nor brackets, so its own text
  always passes.
- `rdf::parse_turtle_within` counts the triples too, to a maximum its caller gives. The gateway
  participant (`gateway::parse_request`, `gateway::parse_reply`, `Asker` and `serve`) reads the
  tuples a layer's door answers with it, to at most `rdf::MAX_ANSWER_PARSED`: what a write may
  come to on a layer of any size.
- A refusal by a layer's shapes gives at most 500 characters of each violation.

## 0.14.3

### Upgrade from older versions

Nothing stored changes, and no configuration needs an edit. Entries and tuples are stored as
the Turtle of their triples, never as the JSON-LD they were written in, so an entry written
before this release from JSON-LD the new rule refuses is read, followed and opened as before
(`tests/json_ld_context.rs::an_entry_stored_from_a_chained_context_still_reads_and_opens`).
A client that writes JSON-LD whose context chains terms more than 64 deep maps those terms to
full IRIs, or writes Turtle.

An operator who went back from a hybrid-sealed state to an older release and now upgrades again
follows the README's new steps for that; see Fixed below.

### Changed

- An entry or tuple whose JSON-LD context has terms that lead to one another more than 64 deep
  is refused before the parse (ledger #5512), as is JSON-LD that is not one well-formed JSON
  document (text after the body, for one). A term leads to another through its mapping, its
  `@id`, `@type`, `@reverse` or `@index`, a prefix before a colon, or a scoped context; a
  repeated `@context` counts each one, and names such as `@1` count as terms. A context of
  any number of independent terms is still written. The check is ikigai-rdf 0.7.2's
  `check_json_nesting`, which this release requires, in place of `json_depth`.
- The refusal of JSON-LD nested more than 64 deep now reads ``this JSON-LD nests JSON objects
  and arrays deeper than 64 (MAX_JSON_NESTING): …``, from ikigai-rdf, in place of ``JSON-LD
  nested N levels deep, over the bound of 64: …``. It is still `invalid-argument` on
  `content`. `channel::MAX_JSON_DEPTH` (still 64) and `channel::json_depth` keep working.

### Fixed

- Upgrading a second time, after going back to an older release, now always copies the state
  first (ledger #5508). Before, a key file whose first identity was already hybrid, as when the
  operator put one there by hand, was taken for a stopped run being resumed, and the copy from
  the first upgrade was kept instead of a new one: what the older release wrote in between was
  in no copy. A run with `Migration::Reseal` now writes `<state>/.reseal-under-way`, naming its
  copy, before it makes the copy, and removes it once every file is sealed again; only a run
  that finds it, naming a copy that holds something, and some file already sealed again, keeps
  that copy. State from 0.14.0 to
  0.14.2 has no such file: the copy is kept only when the stopped run had already sealed files
  to the hybrid identity, and otherwise a new copy is made. An empty `.before-hybrid-*` folder
  no longer counts as a copy. The README now says how to go back (move everything but the
  copies out of the state directory, then copy the newest copy's contents in) and how to
  upgrade again after going back.

## 0.14.2

Upgrade: nothing stored changes, and no configuration needs an edit.

- A write's feed event can now be read at once (ledger #5495). Before, a reader woken by a new
  event could read `entries`, `tuples` or a receipt, get the cached answer from before the write,
  and miss the entry for good once it moved past the event. Every write (`say`, a join request,
  `out`, `take`, a settle) now cuts a new per-layer thread, `urn:layer:{layer}:changed`, before
  its event is visible, and every read of the layer's entries and tuples hangs from it. Reads are
  still cached between writes. A settle now also ends the cached `tuples` listings, not only its
  receipt's.
- A full hourly limit on the public join or the enrollment lobby now says how long to wait
  (ledger #4232). It is refused as `RetryAfter`, which HTTP answers as 429; it was
  `Unavailable`, answered as 503. A client that retries only on 503 needs to handle 429 too.
- A build without the `host` feature no longer links ikigai-jsonld. It had arrived through ikigai-rdf 0.7.1, whose default feature this crate does not need and now leaves off.
- Feed graphs now offer RSS 2.0 with `as=application/rss+xml`. Items credit the feed unless a publisher opts in to a display name in the layer definition (for example, `public_authors = { alex = "Alex Lee" }`). The face carries the newest 100 entries in sequence order and escapes plain-text bodies for HTML readers.
