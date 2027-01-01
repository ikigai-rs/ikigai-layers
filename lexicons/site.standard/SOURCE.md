# Source of the vendored `site.standard` lexicons

- Repository: <https://tangled.org/standard.site/lexicons> (not GitHub)
- Commit: `040df64aeeb4435bad1ee09a37a3068db7326757`, the head of `main`, committed
  2026-04-19T02:45:54Z
- Copied: 2027-01-01, unchanged, for ledger #5047
- License: MIT, `LICENSE` here, copied from the repository's own `LICENSE` at that commit
  ("Copyright (c) 2025 Standard.site")

| File here | Path in the repository | SHA-256 |
| --- | --- | --- |
| `site.standard.document.ts` | `src/lexicons/site.standard.document.ts` | `9063288ff3ab94acf6f2246ac9eb557577d85e2dc1236bce65aadd3d9c6014fe` |
| `site.standard.publication.ts` | `src/lexicons/site.standard.publication.ts` | `04cdafc0364585e9e4806e7ff5995da0203ffcc41c49ce8d2d29f6c468791238` |
| `LICENSE` | `LICENSE` | `13da36faf2b474abebb8e6cdb0ab81920c4509237c1043d15bc5232b69b2ff17` |

## Why TypeScript and not `out/site/standard/*.json`

The lexicon JSON (`out/site/standard/document.json`, `out/site/standard/publication.json`)
is build output: the repository's `.gitignore` lists `out`, and asking for either file at
that commit answers `FileNotFound`. The repository holds the sources those files are
generated from, written with `prototypey`'s `lx` builder, so these are what is copied. No JSON
was generated or written by hand here.

`src/feeds/standard.rs` checks this host's own output against the fields and limits these two
files state (required `site`, `title`, `publishedAt`; `url`, `name`; `maxLength` in UTF-8
bytes and `maxGraphemes` in grapheme clusters). It is not a lexicon engine and does not read
these files; `tests/site_standard.rs` checks that the limits it holds are the ones written here.

A later change upstream is a diff to review, never an automatic update: the lexicons carry no
version.
