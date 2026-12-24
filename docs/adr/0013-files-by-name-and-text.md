# Find files with a live name search and a text index, without meaning for now

Walking the home folder takes well under a second, so names are searched live and are never out of date. Only the text of documents is indexed, with SQLite's own full-text search. The plan also calls for search by meaning with `nomic-embed-text`. The model already tries several words and languages in one search, which found everything asked for so far, so meaning waits until real requests need it.

## Consequences

- The index holds copies of document text in Hotrod's private data folder, with known secret patterns removed. `contents = false` turns it off and empties it.
- PDF and office files are read by `pdftotext` and `unzip` inside the sandbox, because such files can come from anywhere.
- Scans without text are found by name only.
