# Changelog

## Unreleased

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
