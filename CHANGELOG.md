# Changelog

## Unreleased

- What a layer's feed announces can now be read at once (ledger #5495). Before, a reader woken by a new event could read `entries`, `tuples` or a receipt and get the cached answer from before the write, and miss it for good once it moved past the event. Every write (`say`, a join request, `out`, `take`, a settle) now cuts a new per-layer thread, `urn:layer:{layer}:changed`, before its event is visible, and every read of the layer's entries and tuples hangs from it. Reads are still cached between writes. A settle now also ends the cached `tuples` listings, not only its receipt's.
- A build without the `host` feature no longer links ikigai-jsonld. It had arrived through ikigai-rdf 0.7.1, whose default feature this crate does not need and now leaves off.
- Feed graphs now offer RSS 2.0 with `as=application/rss+xml`. Items credit the feed unless a publisher opts in to a display name in the layer definition (for example, `public_authors = { alex = "Alex Lee" }`). The face carries the newest 100 entries in sequence order and escapes plain-text bodies for HTML readers.
