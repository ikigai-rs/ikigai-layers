# Changelog

## Unreleased

- A build without the `host` feature no longer links ikigai-jsonld. It had arrived through ikigai-rdf 0.7.1, whose default feature this crate does not need and now leaves off.
- Feed graphs now offer RSS 2.0 with `as=application/rss+xml`. Items credit the feed unless a publisher opts in to a display name in the layer definition (for example, `public_authors = { alex = "Alex Lee" }`). The face carries the newest 100 entries in sequence order and escapes plain-text bodies for HTML readers.
