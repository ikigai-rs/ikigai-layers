# Accessibility

What `ikigai-layers` emits that people read, the rules that output follows, how it is tested, and
how to report a barrier. It is not a conformance claim. Adapted from the
[ACCESSIBILITY.md template](https://github.com/mgifford/ACCESSIBILITY.md) (MIT).

| Field | Value |
|---|---|
| Target | WCAG 2.2 Level AA, for any page that presents this output; this repository writes text, RDF and JSON only (no HTML, SVG or color) |
| Status | Evaluation in progress. No conformance claim. |
| Owner | the maintainers of this repository |
| Report a barrier | [a GitHub issue](https://github.com/ikigai-rs/ikigai-layers/issues/new?labels=accessibility) with the `accessibility` label; anything security-sensitive through [private vulnerability reporting](https://github.com/ikigai-rs/ikigai-layers/security/advisories/new) |
| Last reviewed | 2026-12-31 |

## What it emits that people read

This is a layer host library and one binary. A host's door (QUIC, an HTTP front, MCP) carries
the library's answers to participants; the door and any page it serves are the host's, not this
repository's. Documentation is Markdown, read on GitHub or in an editor; its rendered
presentation has not been evaluated here.

- **Answers from the layer resources** (`src/endpoints.rs`): a write (`say`, `out`) answers the
  new entry's or tuple's IRI as `text/plain`; the feeds, the pending tuples and the receipts list
  one line per item as `text/plain`, space-separated (`<seq> <time> <kind> <iri> <participant>`
  for a feed event; a retention `sweep` appends labeled `count=N before=<UTC cutoff>`
  fields and includes the same aggregate in the event's JSON `sweep` object, its time being the
  instant the batch expired; a receipt past the window is left out of the receipts list, and
  its subject reads as no longer in the space, from that instant on, whether or not the
  `sweep` is recorded yet; a leased receipt
  appends labeled `attempt=N lease=<held, done or lapsed> until=<UTC time>` fields,
  `result=<iri>` once done, and `recorded=no` while a lapse is computed but not yet recorded,
  with the same in its JSON, there as `"recorded": false` or `true`; a kernel may serve a
  leased listing or receipt from its cache until the lease's `until`; a settle or renew of
  any lease the answer depends on, including one that makes the lapse earlier, ends that
  cached answer, and a kernel never caches one that shows `recorded=no`); entries,
  definitions and shapes are Turtle. An entries answer (`entries`, `entry-metadata`,
  `graph:{slug}`) that the host's byte budget (off unless `[entries] max_bytes` is set in
  `layers.toml`) ended early begins with a sentence for a person,
  ``# Truncated: the next entry would pass this host's entries budget of 65536 bytes. Continue
  with after=37.``, as a Turtle comment (an XML comment on the Atom face), then the same cursor
  as the `layers:continueAfter` triple, which the JSON-LD face carries as `continueAfter`
  (ledger #4749). The entry metadata graph (`urn:layer:{layer}:entry-metadata`)
  is Turtle or expanded JSON-LD with entry IRIs, sequence numbers, authors, creation times and
  reply links. Every answer a participant reads also comes as JSON or JSON-LD (README, "JSON faces").
- **Paging refusals** (`src/endpoints.rs`, ledger #4749): ``invalid argument `last`: last= and
  after= are both given: last= answers the newest entries and after= with limit= pages forward
  from a sequence number; give one or the other`` (the same naming `limit=`), ``0 is outside
  1..=1000`` for a count out of range, and, as `over-budget`, ``entry <iri> (ik:seq 2) of layer
  `example` is 3412 bytes, more than this host's entries budget of 1024 bytes, so no entries
  answer can hold it whole: read it alone at <iri>, then continue with after=2``. With a budget
  set, `say` refuses an entry whose stored form would pass it, as `invalid-argument` on
  `content`: ``stored, stamped, this entry would be 8396 bytes, more than this host's entries
  budget of 6144 bytes, so no entries answer of layer `example` could hold it: send a smaller
  entry (the host stores newlines, quotes and control characters in literals escaped, which can
  grow them several times, and writes full IRIs in place of your prefixes)``.
- **Nesting refusals** (`src/channel.rs`, ledger #5512): `say` and `out` refuse, as
  `invalid-argument` on `content`, JSON-LD that nests objects and arrays more than 64 deep
  (``this JSON-LD nests JSON objects and arrays deeper than 64 (MAX_JSON_NESTING): … Real
  JSON-LD nests about 10 deep at most; flatten this one``), a context whose terms lead to one
  another more than 64 deep (``this JSON-LD has a context whose terms lead to one another more
  than 64 deep (MAX_JSON_LD_CONTEXT_DEPTH), counting `@id`, `@type`, `@reverse`, `@index`, a
  prefix before a colon and scoped contexts. Map those terms to full IRIs to shorten the
  chain``), and JSON that is not well formed, naming the byte. These sentences come from
  ikigai-rdf; before 0.14.3 the nesting refusal read ``JSON-LD nested N levels deep, over the
  bound of 64: an entry is one subject, and no entry needs more``.
- **Size once parsed** (`src/channel.rs`): `say` and `out` refuse, as `invalid-argument` on
  `content`, a write that comes to more than the layer allows once parsed. The sentences are
  ikigai-rdf's: each names the limit in bytes, says what counts and what to shorten or split,
  and ends ``Nothing was written``.
- **Size once stored** (`src/endpoints.rs`): the same two verbs refuse an entry or a tuple that
  would be stored as more than 8 times what the layer takes: ``stored, stamped, this entry would
  be 131073 bytes, more than the 131072 bytes layer `example` stores of one (8 times its bound of
  16384 on what is sent, and at least 65536): send a smaller entry (…)``, with the causes the
  entries budget's refusal gives.
- **Shapes refusals** (`src/endpoints.rs`): each violation is at most 500 characters, and a longer
  one ends with `…`.
- **Feed answers** (`src/feeds/`): a feed layer's entries also come as Atom 1.0 XML
  (`as=application/atom+xml`), written from the SELECT's rows by a stylesheet (a missing title
  is written `(untitled)`), its graph as RSS 2.0 (`as=application/rss+xml`), and its graph and scheme as JSON-LD and JSON. RSS uses the feed label as author unless the author opted in, and escapes plain text bodies for HTML readers.
- **Refusals** (`src/endpoints.rs`, `src/channel.rs`, `src/tuplespace.rs`, `src/onboard/`):
  sentences that name the layer and the argument, such as ``cursor 9 is past layer `talk`'s last
  event, 4: … resynchronize from 0``, ``the cursor on layer `talk` is from feed epoch <epoch>,
  and this host's feed is epoch <epoch>: … resynchronize from 0 with epoch=<epoch>`` or ``tuple= names one tuple and match= selects by a
  template: give one``. An entitlement naming a participant another certificate holds answers
  ``onb:principal <participant> is already held by certificate <fingerprint>, …`` and says how
  to free it, on the onboarding status and the stderr line below. One naming a participant a
  manifest grants answers ``onb:principal <participant> is granted by manifest `<name>`, …`` and
  says how to change that, and one naming `onboard.controller` says it is never entitled, both
  in the same two places. A `say` whose `idempotency-key=` was used for a
  different say answers ``invalid argument `idempotency-key`: `<token>` was used for a different request``; a
  malformed token names the character and its position, or says the token is empty or longer
  than 256 characters, and spells out the alphabet (``ASCII letters, digits and - . _ ~ :``); a
  token on a join lobby says the lobby takes none. A repeat under a token answers the first
  answer exactly, so a reader sees nothing new. A write that fails admission answers ``does not conform to layer
  `talk`'s shapes (1 violation): …`` (``N violations`` for other counts), listing up to 20
  violations and a count of the rest. A settle after a lease lapsed answers ``receipt <iri>'s
  lease lapsed at <time>, and <tuple> went back to the space: a settle after the lapse is
  refused, so the tuple keeps one result. Take it again to work on it``; a take without a lease
  on a layer that requires one answers ``Layer `tasks-bobby` requires a lease on every take.
  Give a duration with lease=.``; a `lease=` longer than
  the layer allows answers ``… a lease is at most 1h``, and one that is not a length spells out
  the form (``such as "90s", "15m", "2h" or "1d"``).
  A `say` on a feed by a non-publisher answers ``layer `releases` is a feed, written only by
  its publishers, and <participant> is not one of them: ask in a Talk channel instead``; an
  entry whose `dcterms:subject` is outside the feed's scheme, and a `concept=` the scheme does
  not hold, each name the concept. A public join (`src/onboard/join.rs`) answers
  ``entitlement <iri>``, ``principal <iri>``, ``expires <time>`` and one ``granted <capability>``
  line each as `text/plain`, and the same as JSON. It refuses in sentences naming what it is
  about: a layer outside the public set (``layer `<name>` is not a public layer of this host: a
  join grants read and feed on public layers only, so nothing in this request was granted``),
  a limit (``retry after 60000 ms: join lobby `<name>` takes at most 5 requests an hour from one
  certificate, and <fingerprint> has reached that limit``; the per-address one says ``from one source
  address, counting an IPv6 /64 network as one address``, with the host's `join.ipv6_prefix`),
  the deny list, a certificate that has already
  joined, an identity that has lapsed (which says it may join again), and a request on a
  connection the host no longer remembers (``join lobby `<name>` no longer remembers the
  connection certificate <fingerprint> asked on, so it cannot count the request by its source
  address; reconnect and ask again``). No answer, refusal or
  diagnostic names a source address, and a door whose system cannot supply randomness gets the
  error ``the hourly key for source addresses cannot be drawn: …`` from `door_capability`.
  `urn:layer:{layer}:changed` (ledger #5495) answers nothing when allowed. Without the
  layer's write capability the kernel refuses, naming it; a verb it does not take answers
  ``urn:layer:talk:changed is cut by a write on layer `talk`, under the writer's own
  capability, and this request is a Delete``.
- **Whether a name is in use** (`src/endpoints.rs`, `urn:layers:participant:name:{name}`):
  `true` or `false` on one line as `text/plain`, and `{"name", "inUse"}` as JSON. A verb other
  than `Exists` or the administrator's `Source` (below) is refused with a sentence that says what
  the resource answers, names the verb asked and ends ``ask with Exists``; a malformed name is refused naming it and spelling out a
  short name's rule (lowercase letters, digits and hyphens, at most 48 characters, not starting
  or ending with a hyphen). A principal other than the controller is refused with ``only
  onboard.controller (<participant>) asks whether a participant name is in use, and this request
  is <principal>'s``.
- **The configuration resources** (`src/endpoints/admin.rs`, ledger #4307): the sets list one
  line per member as `text/plain`, each starting with a word that says what it is and labeling
  every field after the resource (``layer <resource> model=channel kind=talk
  mounted-by=bobby,chris``, ``shape <resource> file=layers/msg.shapes.ttl layers=notes,talk``,
  ``collab <resource> mounts=talk,notes`` then one ``mount <resource>`` line per mount,
  ``participant <iri> resource=<resource>``, ``enrollment <fingerprint> participant=<iri>``); an
  empty list reads `none`. ``revision <64 hex>`` is one line. A definition, a manifest and a
  document answer their file unchanged, and a participant its Turtle statements. Every one also
  answers JSON. A write is refused with ``<resource> is read-only and answers Source alone, and
  this request is <verb>: no configuration resource is written yet; ask with Source``; an atom
  nobody wrote is refused naming it and the file it would be (``no layer `nope` is defined:
  layers/nope.toml does not exist``), and a malformed key names it and spells out the rule.
- **Configuration writes from the host library** (`src/change.rs`, ledger #4308) name both
  revisions when `if=` is stale. A hand edit names the files that changed and says to reload
  the host or undo the edits. A failed staged check uses the host or generator's refusal.
- **Runtime configuration writes** (`src/change.rs`): a stale revision names the expected and
  current revisions; a disk edit names the files and says to reload or undo the edits. A
  conflicting pending change names the files and explains how to keep the edits or the change.
  A linked write target says why it cannot be replaced. Lock contention says another program is
  writing and that retrying is safe. A collaboration mount whose layer is stored but not yet
  served is named in a Turtle comment or the JSON `pendingLayers` field; the other mounts remain
  readable.
- **The state key's refusals** (`src/at_rest.rs`): ``the state identity <path>: …`` says what
  is wrong (does not exist, cannot be read, a bad line by its number, or, on unix, an owner or
  mode another account could use) and, for an owner or a mode, the `chmod` or `chown` to run,
  with the path quoted when it needs to be. No refusal echoes a line of the file.
- **The operator's join count** (`src/onboard/join.rs`, `urn:layers:join:count`): three labeled
  lines as `text/plain` (``joined <count>``, ``read-in-7-days <count>``, ``read-in-30-days
  <count>``), and the same as JSON, where a count under 5 reads `fewer than 5`.
- **Host diagnostics on stderr** (`src/onboard/apply.rs`, `src/feeds/mod.rs`): lines starting
  `ikigai-layers: onboard:`, one per onboarding verdict, and one when applying entitlements
  fails or needs the door restarted; one starting `ikigai-layers: join:` when recording a
  joined identity's read fails; and one starting ``ikigai-layers: feed `<layer>`:`` when
  warming a feed's shared copy after a publish fails (the entry stands, and the first reader
  computes the answer).
- **The upgrade to post-quantum state** (`src/at_rest.rs`, `src/host.rs`, ledger #4713): a
  plain open over a key file whose first identity is X25519 is refused in one sentence naming
  the file, the migration option to use and the manual alternative (`age-keygen -pq`). An open
  with `Migration::Reseal` writes one stderr line per step it ran, each starting
  `ikigai-layers:`: the hybrid identity added to the key file and where its copy is kept; the
  state directory copied before resealing, and that the copy can be deleted once going back is
  not needed; and how many layer state files were sealed again (``1 layer state file``, ``N
  layer state files``). A key file the host cannot rewrite is refused naming it, why, and the
  manual step. Every open, plain or not, while the upgrade's classical leftovers remain writes
  one more line starting ``ikigai-layers: still kept from before the post-quantum upgrade``,
  naming each (the state copies, the key file's copies, ``the X25519 identity line in
  <key>``, with a natural plural), then what to delete or drop once going back is no longer
  needed; nothing is printed once they are gone.
- **Configuration writes** (`src/endpoints/admin_write.rs`, ledger #4309): a manifest or
  mount write answers `text/plain`, one fact per line: ``changed <resource>`` or
  ``unchanged <resource>``, then ``grant <grant> added=<capabilities or none>
  removed=<capabilities or none>`` per grant that changed, ``revision <64 hex>``, a line
  beginning ``restart`` only when the door must be restarted, and ``check passed; nothing
  written`` for `check=true`; the JSON face holds the same facts. A refusal is the host's own
  sentence, as `Host::apply_change` gives it, of the kind set where it is raised: Conflict (a
  stale `if=`), unavailable (another writer; trying again is safe), invalid argument (a body
  the check refuses, a missing `if=`, which says to read `urn:layers:revision`, a body over
  256 KiB or nested deeper than 16, a mount key that is not a list of verbs, naming the key),
  denied (naming the capability needed) or an endpoint error (the host's own files, links or
  permissions, never blamed on the body). A refusal that repeats the body cuts each line at
  500 characters and writes control characters and invisible ones that reorder text as
  ``\u{202e}``, so a screen reader and a terminal show what is there.
- **Definitions refused at start** (`src/config.rs`): a layer whose `kind` is not one of the
  scheme's keys stops the host with a sentence naming the file, the value and every key it
  accepts: ``<dir>/layers/notes.toml: unknown kind `chat`: a layer's kind is one of talk,
  task, feed, inquiry, join``.
- **The `ikigai-layers` binary** (`src/bin/ikigai-layers.rs`): usage text; `grants` prints one
  line per grant, client, unenrolled participant and idle certificate, and one
  ``count-reader <grant>: gains urn:cap:layers:read:join-count, …`` line per participant
  `join.count_readers` names, one ``admin <grant>: gains urn:cap:layers:admin:read, …`` line per
  participant the `[admin]` table names, then what it wrote,
  and refuses a configuration directory that is missing, not a directory or holds no manifest,
  saying which and that nothing was written; it refuses a `join.count_readers` entry that is no
  participant or is a joined identity, naming the entry, saying what to do instead and that
  nothing was written;
  it refuses an `[admin]` key that is no capability, or an entry that is no participant or is a
  joined identity, and a manifest naming an administrative capability, saying where to name an
  administrator instead and that nothing was written;
  `onboard setup` prints what it did and a `stuck: …` line for each way a node would be left in
  the lobby; `descriptor` prints `wrote <path> and <path>`; `epoch` prints ``epoch <epoch>``,
  and with `--renew` ``epoch <epoch>: renewed; every follower starts again from 0``, and
  refuses a state directory a host holds (naming its pid) or that no host has opened. Failures
  go to stderr.

Not this repository's: the text participants write into entries and tuples, which is stored and
answered as written; and how a door, a client or a terminal presents any of this.

## The rules that output follows

These rules describe the intended output. The results below distinguish the checks run from
limitations and checks that could not run:

- A refusal is a sentence that names the layer, the argument or the participant it is about and
  says why; many say what to do instead (resynchronize from 0, give one of two arguments, pass a
  named flag).
- Every answer a participant reads has a JSON face, so a client can present it its own way
  without an RDF parser.
- The binary's lines start with a word that says what the line is (`grant`, `client`,
  `unenrolled`, `idle`, `count-reader`, `admin`, `stuck:`, `checked`, `wrote`, `unchanged`, `kept`, `differs`, `backup`), and a join's plain answer the same
  (`entitlement`, `principal`, `expires`, `granted`) and the join count's (`joined`,
  `read-in-7-days`, `read-in-30-days`); `--check` ends by saying nothing was
  written; `-h`/`--help` prints the usage on stdout; a usage error exits 2 and a failure exits 1,
  each with its message on stderr.
- The binary writes plain terminal text without color or terminal control sequences. Resource
  answers also include structured formats such as Turtle and Atom XML.

## How it is tested

Every named check has a result: Pass, Fail or Blocked, with evidence. A Pass covers only the
stated check, not overall accessibility or WCAG conformance. Completed checks below were run on
2026-11-12 against main at `92e37d77603f132a77793ab98f6e159f243fa913`, before this documentation
change. The result format follows [gonk-starter PR 91](https://github.com/ikigai-rs/ikigai-gonk-starter/pull/91).
The Rust tests check wording, data and exit codes for correctness; none was written
as an accessibility test. CI repeats the Rust tests, but not the manual source review or
assistive technology checks.

The test command was `cargo test --test grants --test setup --test channel --test tuplespace
--test door --test feed --test onboard --test me --test feed_layers --test join --test at_rest
--test json`, using Cargo 1.99.0 and rustc 1.99.0: all 230 tests passed. Each test-file row below identifies the part
of that run it covers. Source-review rows use Git 2.43.0's `git show` against the main commit
above; they describe code inspection, not a user evaluation.

| Check | Result | Evidence |
|---|---|---|
| Enrollment binary refusals and no-write behavior | Pass | `tests/grants.rs`: `the_binary_writes_both_files_or_nothing` and `a_missing_or_empty_config_directory_is_refused_and_nothing_is_written` check stderr naming the layer or directory and that refusal writes nothing. Does not evaluate terminal presentation. |
| Setup diagnostics and exit codes | Pass | `tests/setup.rs`: `setup_refuses_without_writing_anything`, the `check_finds_…` tests and `check_on_a_bare_config_names_every_missing_piece` check the named argument, exit codes 2 or 1, `stuck` reasons and no-write text. Does not test comprehension. |
| Admission and host refusals | Pass | `tests/channel.rs`, `tests/tuplespace.rs` and `tests/door.rs` check `does not conform`; the door suite also checks `a_second_host_over_one_state_directory_is_refused_naming_the_first`. Wording assertions do not establish that long SHACL messages are usable. |
| Feed cursor refusal | Pass | `tests/feed.rs`: `after_is_required_and_a_cursor_from_the_future_is_refused` checks the required argument and future cursor refusal; `tests/feed_epoch.rs`: `a_cursor_from_another_hosts_feed_is_refused_even_below_the_head` checks that the epoch refusal names the layer, both epochs and the resynchronization, and `the_binary_prints_and_renews_the_epoch` checks the binary's lines and refusals; no assistive technology used. |
| Onboarding identity refusals | Pass | `tests/onboard.rs`: the four `an_entitlement_naming_…_is_refused` tests cover a hand-enrolled participant, another certificate's participant, a manifest-granted participant and the uncertified controller. Checks refusal content, not how a door presents it. |
| Participant identity refusals | Pass | `tests/me.rs`: `no_principal_is_a_refusal` and `an_unknown_face_is_refused` check refusal text, not client presentation. |
| Feed publisher and concept refusals; Atom and JSON faces | Pass | `tests/feed_layers.rs`: `a_non_publisher_with_a_say_grant_is_refused_naming_the_feed`, `an_entry_subject_outside_the_scheme_is_refused_naming_it`, `an_unknown_concept_is_refused_naming_it`, and the suite's representation tests. Checks content and formats, not a rendered feed reader. |
| RSS feed content and attribution | Pass | `cargo test --test feed_layers rss_`: checks lifted content, escaped bodies, publisher fallback, opted-in names, missing fields, ordering and the 100-entry bound; no rendered feed reader was evaluated. |
| Public join answers, refusals and counts | Pass | `tests/join.rs`: covers non-public layers, denied fingerprints, certificate and address limits (including IPv6 /64), expired identities, bad descriptors, labeled plain answers, three count fields, counts under five and unknown count faces. Does not evaluate reading or navigating the output with assistive technology. |
| State key refusal guidance | Pass | `tests/at_rest.rs`: `a_key_another_account_can_read_or_write_is_refused_naming_the_chmod`, `a_key_in_a_directory_another_account_can_write_is_refused_naming_the_chmod`, `a_path_with_a_space_is_quoted_in_the_chmod`. Checks command text and quoting on Unix, not user comprehension. |
| Post-quantum upgrade refusals and stderr lines | Pass | `tests/at_rest.rs`: `an_older_release_state_is_refused_then_upgraded_to_hybrid` checks the refusal names the key file, `Migration::Reseal` and `age-keygen -pq`; `an_x25519_key_the_host_cannot_rewrite_is_refused_with_the_manual_step` checks the manual step; `tests/upgrade.rs` checks the refusal for state from every tag. The reminder at every open is asserted by `every_open_names_what_the_upgrade_kept_until_it_is_gone` (one line, naming each leftover, absent once they are gone); the other stderr lines were read in the test output (`cargo test --test upgrade -- --nocapture`, Cargo 1.100.1), not asserted. Checks wording, not user comprehension. |
| JSON-LD nesting and context refusals | Pass | Added 2026-12-30 (ledger #5512) and repeated by CI: `tests/json_ld_context.rs::a_chained_context_is_refused_before_the_parse` checks that each refusal is on `content` and names the context rule or the malformed JSON, and that the next write is answered; `tests/audit.rs::deeply_nested_json_ld_is_refused_not_a_stack_overflow` checks the nesting refusal. Cargo/rustc 1.100.1. Checks wording, not how a client presents it. |
| Size once parsed refusals | Pass | Added 2026-12-31 and repeated by CI: `tests/parsed_max.rs::a_write_past_the_maximum_is_refused_and_nothing_is_written` checks that each refusal is on `content`, gives the maximum in bytes, says to shorten the IRIs and ends "Nothing was written", for `say` and `out`. Cargo/rustc 1.100.1. Checks wording, not how a client presents it. |
| Size once stored refusals | Pass | Added 2026-12-31 and repeated by CI: `tests/parsed_max.rs::a_write_is_stored_within_the_maximum_and_not_one_byte_past_it` checks both sizes, the noun ("entry" or "tuple") and "send a smaller"; `the_smaller_of_the_budget_and_the_maximum_applies` checks which of the two bounds the sentence names. Cargo/rustc 1.100.1. Checks wording, not how a client presents it. |
| Shapes refusal length | Pass | Added 2026-12-31 and repeated by CI: `tests/parsed_max.rs::a_shapes_refusal_is_short_however_long_the_names_are` checks the whole refusal's length. Cargo/rustc 1.100.1. Checks length, not user comprehension. |
| Entries truncation note and paging refusals | Pass | Added 2026-12-05 (ledger #4749) and repeated by CI: `tests/entries_window.rs` pins the Turtle note's exact sentence and its `layers:continueAfter` triple, the JSON-LD `continueAfter` node, the metadata note, the `last=` refusals naming both arguments and the `over-budget` refusal's exact sentence (entry, size, budget, what to do); `tests/feed_layers.rs::the_byte_budget_ends_a_feed_answer_in_every_face_and_says_where_to_continue` pins the Atom comment; `a_budget_below_the_largest_entry_max_and_the_overhead_is_refused_at_load_naming_both` and `with_a_budget_say_refuses_an_entry_whose_stored_form_would_pass_it` pin the load and write refusals' values. Cargo/rustc 1.100.1. Checks wording and placement, not how a client presents it. |
| Machine-readable alternatives | Pass | `tests/json.rs`: write answers, entry and graph JSON-LD, tuple and receipt JSON, unknown faces and `every_json_face_is_declared`; join and feed-layer suites cover their own faces. These are representation checks, not an evaluation of any client's accessible presentation. |
| Binary line labels, help streams and exit routing | Pass | `git show 92e37d7:src/bin/ikigai-layers.rs`: inspected `run`, `main`, `grants` and `onboard_setup` for labels, help on stdout, errors on stderr and exit codes. Source review only; no manual terminal usability pass. |
| Binary color and terminal control sequences | Pass | `git show 92e37d7:src/bin/ikigai-layers.rs`: inspected output calls and string literals; no color or terminal control sequences added by the binary. Does not cover arbitrary supplied paths or a terminal's rendering. |
| Manual keyboard and terminal navigation | Blocked | No person performed a keyboard or terminal navigation pass for this review; no interactive user evaluation session was available. |
| Browser rendering of documentation or host output | Blocked | No browser evaluation was run. This repository does not supply the host's door or client UI; documentation as rendered on GitHub also remains unevaluated. |
| Automated accessibility checker (such as axe) | Blocked | No automated accessibility checker was run; no rendered client or documentation checker was configured for this review. Rust tests are not a substitute. |
| Screen reader | Blocked | No screen reader was used on this output; no screen reader session was available for this review. |
| Screen magnifier | Blocked | No screen magnifier was used on this output; no magnifier session was available for this review. |
| Speech input | Blocked | No speech-input software was used on this output; no speech-input session was available for this review. |
| Switch access | Blocked | No switch-access software was used on this output; no switch-access session was available for this review. |
| Braille display | Blocked | No braille display was used on this output; no braille display was available for this review. |

## Known limitations

Rechecked by reading main's source on 2026-11-12 with `git show` (Git 2.43.0), not by testing
with users. Fail records a remaining output limitation, not a completed WCAG assessment.
These source reviews are dated evidence; CI does not repeat them. The two Pass rows below
were retested on 2026-11-15 and identify regression tests CI repeats; the remaining Fail rows
retain the original source-review evidence.

| Check | Result | Evidence |
|---|---|---|
| Plain listing column labels | Fail | `git show 92e37d7:src/endpoints.rs`: feed, tuple and receipt plain listings use space-separated values without headers or field labels; meaning depends on position. |
| Admission refusal readability | Fail | `git show 92e37d7:src/endpoints.rs`: admission messages use full property IRIs, constraint component names and validator messages, up to 20 violations joined by semicolons on one line; `(node)` substitutes for a missing path. |
| Naming the invalid grants argument | Pass | Reproduced and retested on 2026-11-15 with Cargo/rustc 1.99.0: `tests/grants.rs::grants_names_invalid_arguments_before_usage` checks the first stderr line names an unknown flag, stray argument or missing `--out` value (also when another flag follows), followed by usage, with exit 2 and no stdout. |
| Readability of opaque identifiers | Fail | `git show 92e37d7:src/bin/ikigai-layers.rs` and `git show 92e37d7:src/endpoints.rs`: client lines use full certificate fingerprints; write answers and listings use full entry and tuple IRIs. |
| Natural plurals and urgency wording | Pass | Reproduced and retested on 2026-11-15 with Cargo/rustc 1.99.0: `endpoints::message_tests::admission_refusal_uses_natural_plurals` pins the refusal for 0, 1, 2 and 21 violations, including truncation; `tests/setup.rs::lobby_check_uses_natural_plurals` and `setup_summary_uses_natural_plurals` pin singular and plural lobby summaries; `onboard::apply::message_tests::restart_notice_uses_sentence_case_and_explains_why` pins the sentence-case restart instruction and startup-only trust-list reason. Spoken presentation has not been tested. |
| Message localization | Fail | Source review of `src/bin/ikigai-layers.rs`, `src/endpoints.rs` and `src/onboard/` at the main commit above: built-in messages are English only, with no localized alternatives. |

## Contributing

Read this file before changing any output listed above: a write answer, a listing's plain face, a
refusal, an onboarding diagnostic or the binary's text. Keep meaning in words, name what a
refusal is about, and keep a JSON face for anything a participant reads. Say in the pull request
what was tested in a Check | Result | Evidence table. Give each check Pass, Fail or Blocked,
with its test or command and tool version, or why it could not run. Keep unrun checks Blocked,
including assistive technologies nobody used. A historical run CI does not repeat is Blocked
with its date until rerun; it is not a current Pass.

## Reporting a barrier

[Open an issue](https://github.com/ikigai-rs/ikigai-layers/issues/new?labels=accessibility) with
the `accessibility` label (the link sets it when GitHub lets you add labels; otherwise a
maintainer adds it): what you were doing, what happened, and your client, terminal and any
assistive technology, if you are comfortable sharing them. Anything security-sensitive goes
through [private vulnerability reporting](https://github.com/ikigai-rs/ikigai-layers/security/advisories/new).
**We acknowledge a report within 7 days**, and promise nothing further.

## Change history

| Date | Change |
|---|---|
| 2026-10-31 | First version. |
| 2026-11-08 | The refusal of an entitlement naming a participant another certificate holds. |
| 2026-11-08 | Feed layers: their refusals, the Atom face and the warm-failure stderr line. |
| 2026-11-08 | The public join: its answer, its refusals, its stderr line, and `descriptor`. |
| 2026-11-08 | The error when the join's hourly address key cannot be drawn; no output names an address. |
| 2026-11-08 | The operator's join count: labeled lines and a JSON face. |
| 2026-11-08 | The per-address join refusal says an IPv6 network counts as one address. |
| 2026-11-09 | The state key's refusals, with the owner and mode ones naming the command to run. |
| 2026-11-12 | Record checks as Pass, Fail or Blocked, with current main evidence and explicit evaluation gaps. |
| 2026-11-13 | `grants`' `count-reader` line and its refusals of a `join.count_readers` entry. |
| 2026-11-15 | Fix natural plurals, name invalid grants arguments, and use sentence case for the restart notice; add wording regression tests. |
| 2026-11-15 | Whether a name is in use: a one-word answer, a JSON face, and its three refusals. |
| 2026-11-23 | The feed epoch: its refusal of a cursor from another epoch, its JSON fields and the `epoch` command. |
| 2026-11-24 | A retention `sweep` is timed at the instant its batch expired, and a read leaves an expired receipt out before the sweep is recorded. |
| 2026-11-24 | The configuration resources: labeled set lines, the revision line, the read-only refusal, and `grants`' `admin` line and refusals. |
| 2026-11-25 | Leased reads are cached until the lapse: the receipt line's `lease=` and `recorded=no` are never served stale; no wording changes. |
| 2026-11-26 | A renew that shortens a lease ends the cached pending listing, so `rd` shows the tuple pending at the new lapse; no wording changes. |
| 2026-11-26 | The public join's refusal of a request on a connection the host no longer remembers, which says to reconnect. |
| 2026-12-03 | The post-quantum upgrade: the refusal of an X25519 state key and the migration's stderr lines. |
| 2026-12-03 | The post-quantum upgrade: one stderr line at every open naming the classical copies and X25519 identity still kept. |
| 2026-12-05 | Entries answers: the truncation note and cursor when a configured byte budget (off by default) ends one early, the refusal of a `max_bytes` below `entry_max` at load, and the `last=` and `over-budget` refusals. |
| 2026-12-05 | The load refusal now names the stored overhead (`entry_max` plus 2048 bytes); `say` refuses, naming both sizes, an entry whose stored form would pass a configured budget. |
| 2026-12-22 | Enrollment and public join rate refusals give the wait in milliseconds. HTTP doors also give whole seconds in `Retry-After`. |
| 2026-12-22 | RSS feed face: escaped body text, author opt-in, and the newest 100 entries. |
| 2026-12-31 | The refusals of a write that comes to more than the layer allows once parsed or once stored; each violation in a shapes refusal is cut to 500 characters. |
| 2027-01-01 | Runtime configuration write refusals and the notice for a stored layer awaiting restart. |
