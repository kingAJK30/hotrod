# Find files with a live name search and a text index

Walking the home folder takes well under a second, so names are searched live and are never out of date. Only the text of documents is indexed, with SQLite's own full-text search. Search by meaning came later, see [ADR 16](0016-search-by-meaning.md).

## Consequences

- The index holds copies of document text in Hotrod's private data folder, with known secret patterns removed. `contents = false` turns it off and empties it.
- PDF and office files are read by `pdftotext` and `unzip` inside the sandbox, because such files can come from anywhere.
- Scans without text are found by name only.
