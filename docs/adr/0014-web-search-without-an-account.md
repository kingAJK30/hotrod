# Search the web through several services, none of which needs an account

Search has to work from the first start, and no free service answers every time. Tested on 2026-12-24 from a home connection: Parallel and Exa both offer search without a key but refused after a few quick searches, and most engines behind SearXNG refuse automated searches. So Hotrod tries three in turn: Parallel, Exa, then its own SearXNG with the engines that do answer.

## Consequences

- A service that refuses is left alone for two minutes. Hotrod does not retry through a limit or disguise itself.
- The words of a search can reach up to three parties. The question names them, and one "always" covers searching from then on.
- SearXNG reaches Bing and Google in ways they may close at any time. It is the last resort for that reason.
- SearXNG adds about 350 MB. It starts on demand, stops after ten idle minutes, and runs in a sandbox with the network and none of the user's files.
- An Exa key (`exa_key_variable`) gives higher limits, and `search` replaces all three with the user's own service or turns search off.
