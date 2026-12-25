# Search documents by meaning with a small model, next to words

Words come first, because they are exact and always up to date. `nomic-embed-text` adds documents that say the same thing in other words. It runs on the user's own model server, takes about 25 seconds for 1,000 documents, and works only while no task needs the model and the computer is idle.

## Consequences

- A document is cut into at most 16 pieces of 1,200 characters. Each becomes 256 bytes, so 1,000 documents take about 1 MB.
- With this model, unrelated texts still score up to 0.62 of 1. Matches below 0.64 are left out, and the rest are offered as "may not fit" for the main model to judge.
- Documents are not sent to a model server on another computer unless the user names the model in the settings.
- Documentation that came with downloaded packages is left out of the index. It outnumbered the user's own documents.
