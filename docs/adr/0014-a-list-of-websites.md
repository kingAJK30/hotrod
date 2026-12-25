# Search a fixed list of good websites directly

Web search should work by default, stay small and send nothing to AI search companies. Three earlier attempts, all on 2026-12-24, failed on that:

- **Parallel and Exa** answer without an account, but are AI search companies.
- **SearXNG** depended on one unofficial way into Google, which soon refused, and added 275 MB.
- **Offline copies** of good sites would take about 70 GB.

So Hotrod asks about 40 sources on a list, each in the way it offers itself: its public search service, news feed or published list of pages. The model chooses one to three per search. Manual pages on the computer come first.

## Consequences

- There is no search of the whole web. Shop prices, local reviews and small blogs are out of reach unless the user gives an address.
- Each site sees only the searches sent to it, with the user's IP address.
- One yes covers the whole list, including opening pages on it.
- A site that refuses is left alone for as long as it says, or five minutes, and the answer says so. A task may search five times.
- **What may be on the list:** a site must allow the way it is used, in documentation for programs or in its robots.txt. That ruled out the IRS, Wirecutter and Reddit; Reddit searches open in the user's own browser instead. RTINGS now hides its results behind an account. PCMag refuses named AI crawlers but not other programs. If it extends that to all, it goes.
- Program versions come from Repology, and from Fedora's release watcher (release-monitoring.org) when Repology does not answer within five seconds.
- Stack Exchange allows about 300 requests a day without an account, and a search takes two or more.
