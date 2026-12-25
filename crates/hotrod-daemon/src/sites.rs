//! Searches a fixed list of good websites directly, so that no search company sits in between.
//!
//! Each site is asked the way it offers itself: its own search service, its news feed or its published list of pages.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};

/// Results listed per site, and how many of them are opened for the parts that matter.
const RESULTS: usize = 5;
const READ: usize = 2;
/// Characters kept of each page.
const EXCERPT: usize = 1500;
const MAX_BODY: usize = 8 * 1024 * 1024;
/// How long a site that refuses is left alone, unless it says so itself.
const REST: Duration = Duration::from_secs(300);
const DAY: Duration = Duration::from_secs(86400);

/// The name the model uses, what it is good for, and the hosts it covers.
const SITES: &[(&str, &str, &[&str])] = &[
    ("wikipedia", "general knowledge, people, events, also recent ones", &["en.wikipedia.org"]),
    ("wiktionary", "the meaning of one word", &["en.wiktionary.org"]),
    ("news", "BBC News headlines; an empty query gives the latest", &["feeds.bbci.co.uk", "bbc.co.uk", "bbc.com"]),
    ("sport", "BBC Sport headlines", &["feeds.bbci.co.uk"]),
    ("tech-news", "Ars Technica and Phoronix headlines", &["feeds.arstechnica.com", "arstechnica.com", "phoronix.com"]),
    ("reviews", "tested product reviews and best-of lists from PCMag, TechGearLab and OutdoorGearLab", &["pcmag.com", "techgearlab.com", "outdoorgearlab.com"]),
    ("hackernews", "what people say about software, gadgets and tech", &["hn.algolia.com", "news.ycombinator.com"]),
    ("archwiki", "Linux programs, hardware and fixes", &["wiki.archlinux.org"]),
    ("nixos-wiki", "NixOS guides", &["wiki.nixos.org"]),
    ("nixos-forum", "NixOS problems others had", &["discourse.nixos.org"]),
    ("versions", "the latest version of a program, by its package name", &["repology.org", "release-monitoring.org"]),
    ("flathub", "Linux desktop apps", &["flathub.org"]),
    ("github", "open source projects", &["api.github.com", "github.com"]),
    ("mdn", "web development", &["developer.mozilla.org"]),
    ("stackoverflow", "programming questions", &["api.stackexchange.com", "stackoverflow.com"]),
    ("unix-forum", "Linux and Unix questions", &["unix.stackexchange.com"]),
    ("askubuntu", "Ubuntu questions", &["askubuntu.com"]),
    ("superuser", "computer questions", &["superuser.com"]),
    ("home-forum", "home improvement questions", &["diy.stackexchange.com"]),
    ("cooking-forum", "cooking questions", &["cooking.stackexchange.com"]),
    ("money-forum", "personal finance questions", &["money.stackexchange.com"]),
    ("travel-forum", "travel questions", &["travel.stackexchange.com"]),
    ("car-forum", "car and motorcycle questions", &["mechanics.stackexchange.com"]),
    ("garden-forum", "gardening questions", &["gardening.stackexchange.com"]),
    ("pet-forum", "pet questions", &["pets.stackexchange.com"]),
    ("gaming-forum", "video game questions", &["gaming.stackexchange.com"]),
    ("law-forum", "law questions", &["law.stackexchange.com"]),
    ("english-forum", "English language questions", &["english.stackexchange.com"]),
    ("ifixit", "repairs", &["ifixit.com"]),
    ("health", "MedlinePlus health topics", &["wsearch.nlm.nih.gov", "medlineplus.gov"]),
    ("science", "medical and life science papers", &["ebi.ac.uk", "europepmc.org"]),
    ("recipes", "Serious Eats", &["seriouseats.com"]),
    ("travel", "Wikivoyage travel guides", &["en.wikivoyage.org"]),
    ("places", "shops, addresses and opening hours on OpenStreetMap, such as 'pharmacy, Bergen'", &["nominatim.openstreetmap.org", "openstreetmap.org"]),
    ("weather", "the forecast; the query is only the name of the place", &["api.open-meteo.com"]),
    ("exchange-rates", "currency codes such as 'USD EUR'", &["api.frankfurter.dev"]),
    ("steam", "games, prices, and how well they run on Linux", &["store.steampowered.com", "protondb.com"]),
    ("tv", "TV series", &["api.tvmaze.com", "tvmaze.com"]),
    ("books", "Open Library", &["openlibrary.org"]),
];

/// The forums that share the Stack Exchange service, and what it calls them.
const FORUMS: &[(&str, &str)] = &[
    ("stackoverflow", "stackoverflow"), ("unix-forum", "unix"), ("askubuntu", "askubuntu"), ("superuser", "superuser"), ("home-forum", "diy"),
    ("cooking-forum", "cooking"), ("money-forum", "money"), ("travel-forum", "travel"), ("car-forum", "mechanics"), ("garden-forum", "gardening"),
    ("pet-forum", "pets"), ("gaming-forum", "gaming"), ("law-forum", "law"), ("english-forum", "english"),
];

#[derive(Debug, Clone, Default)]
struct Found {
    title: String,
    url: String,
    text: String,
    /// Whether the text already says it all, so that the page need not be opened.
    complete: bool,
}

impl Found {
    fn new(title: impl Into<String>, url: impl Into<String>, text: impl Into<String>) -> Self {
        Self { title: title.into(), url: url.into(), text: text.into(), complete: false }
    }
    fn complete(title: impl Into<String>, url: impl Into<String>, text: impl Into<String>) -> Self {
        Self { complete: true, ..Self::new(title, url, text) }
    }
}

/// A list of pages, and when it was fetched.
type Pages = (Instant, Arc<Vec<String>>);

pub struct Sites {
    on: bool,
    http: reqwest::Client,
    /// Hosts that refused, and until when to leave them alone.
    resting: Mutex<HashMap<String, Instant>>,
    lists: Mutex<HashMap<&'static str, Pages>>,
    /// OpenStreetMap allows one request a second.
    places: tokio::sync::Mutex<Option<Instant>>,
}

impl Sites {
    pub fn new(on: bool) -> Result<Self> {
        let http = reqwest::Client::builder().user_agent(concat!("Hotrod/", env!("CARGO_PKG_VERSION"), " (desktop assistant)")).timeout(Duration::from_secs(25)).build()?;
        Ok(Self { on, http, resting: Mutex::default(), lists: Mutex::default(), places: Default::default() })
    }

    /// Names and descriptions, or nothing if searching is turned off.
    pub fn list(&self) -> Vec<(&'static str, &'static str)> {
        SITES.iter().filter(|_| self.on).map(|(name, what, _)| (*name, *what)).collect()
    }

    /// Whether an address belongs to one of the sites.
    pub fn covers(&self, url: &str) -> bool {
        let Some(host) = Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)) else { return false };
        let host = host.trim_start_matches("www.");
        self.on && SITES.iter().any(|(.., hosts)| hosts.contains(&host))
    }

    pub async fn search(&self, query: &str, sites: &[String]) -> Result<String> {
        let words = &words(query);
        let asked = join_all(sites.iter().map(|site| async move {
            let found = self.ask(site, query.trim(), words).await;
            (site, match found {
                Ok(found) => Ok(join_all(found.into_iter().take(RESULTS).enumerate().map(|(i, f)| self.fill(i, f, words))).await),
                Err(e) => Err(e),
            })
        })).await;
        let (mut out, mut any) = (String::new(), false);
        for (site, found) in asked {
            match found {
                Ok(found) if found.is_empty() => out.push_str(&format!("## {site}\nNothing found. This site wants one to three plain keywords.\n\n")),
                Ok(found) => {
                    any = true;
                    out.push_str(&format!("## {site}\n"));
                    found.iter().for_each(|f| out.push_str(&format!("{}\n{}\n{}\n\n", f.title, f.url, f.text.trim())));
                }
                Err(e) => out.push_str(&format!("## {site}\nNot available right now: {e:#}. Mention that to the user in a few words if it matters.\n\n")),
            }
        }
        if !any {
            out.push_str("Nothing was found, so do not guess the answer. Try other keywords or another site.");
        }
        Ok(out)
    }

    /// Open the best results and add the parts of the page that fit.
    async fn fill(&self, place: usize, mut f: Found, words: &[String]) -> Found {
        if !f.complete && place < READ {
            let page = tokio::time::timeout(Duration::from_secs(8), crate::system::fetch(&f.url)).await;
            if let Ok(Ok(page)) = page {
                let mut parts = if f.url.contains("/best-") || f.url.contains("/picks/") { winners(&page) } else { String::new() };
                if parts.is_empty() {
                    parts = passages(&page, words);
                }
                if !parts.is_empty() {
                    f.text = parts;
                }
            }
        }
        f.text = f.text.chars().take(EXCERPT).collect();
        f
    }

    async fn body(&self, request: reqwest::RequestBuilder) -> Result<String> {
        let request = request.build()?;
        let host = request.url().host_str().unwrap_or_default().to_owned();
        if self.resting.lock().unwrap().get(&host).is_some_and(|until| *until > Instant::now()) {
            bail!("it asked to be left alone for a while");
        }
        let r = self.http.execute(request).await.map_err(|e| e.without_url()).context("it did not answer")?;
        let status = r.status();
        let wait = r.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse().ok()).map(Duration::from_secs);
        let mut stream = r.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
            body.extend_from_slice(&chunk.map_err(|e| e.without_url())?);
            if body.len() > MAX_BODY {
                bail!("its answer is too large");
            }
        }
        let body = String::from_utf8_lossy(&body).into_owned();
        // Stack Exchange says how long to wait in the answer itself.
        static WAIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"more requests available in (\d+) seconds").unwrap());
        let said = WAIT.captures(&body).filter(|_| !status.is_success()).and_then(|c| c[1].parse().ok()).map(Duration::from_secs);
        if [403, 429, 503].contains(&status.as_u16()) || said.is_some() {
            self.resting.lock().unwrap().insert(host, Instant::now() + said.or(wait).unwrap_or(REST).min(DAY));
            bail!("it is turning requests away for now");
        }
        if !status.is_success() {
            bail!("it answered {status}");
        }
        Ok(body)
    }

    async fn text(&self, url: &str, query: &[(&str, &str)]) -> Result<String> {
        self.body(self.http.get(Url::parse_with_params(url, query)?)).await
    }

    async fn json(&self, url: &str, query: &[(&str, &str)]) -> Result<Value> {
        serde_json::from_str(&self.text(url, query).await?).context("it answered in an unknown form")
    }

    async fn ask(&self, site: &str, query: &str, words: &[String]) -> Result<Vec<Found>> {
        if query.is_empty() && !["news", "sport", "tech-news"].contains(&site) {
            bail!("the query is empty");
        }
        if let Some((_, forum)) = FORUMS.iter().find(|(name, _)| *name == site) {
            return self.forum(forum, words).await;
        }
        Ok(match site {
            "wikipedia" => self.wiki("https://en.wikipedia.org/w/api.php", "https://en.wikipedia.org/wiki/", &[query.to_owned()]).await?,
            "travel" => self.wiki("https://en.wikivoyage.org/w/api.php", "https://en.wikivoyage.org/wiki/", &[query.to_owned()]).await?,
            "archwiki" => self.wiki("https://wiki.archlinux.org/api.php", "https://wiki.archlinux.org/title/", &fewer(words)).await?,
            "nixos-wiki" => self.wiki("https://wiki.nixos.org/w/api.php", "https://wiki.nixos.org/wiki/", &fewer(words)).await?,
            "news" => self.feeds(&["https://feeds.bbci.co.uk/news/rss.xml", "https://feeds.bbci.co.uk/news/world/rss.xml", "https://feeds.bbci.co.uk/news/technology/rss.xml"], words).await?,
            "sport" => self.feeds(&["https://feeds.bbci.co.uk/sport/rss.xml"], words).await?,
            "tech-news" => self.feeds(&["https://feeds.arstechnica.com/arstechnica/index", "https://www.phoronix.com/rss.php"], words).await?,
            "reviews" => self.reviews(words).await?,
            "recipes" => fitting(links(&self.text("https://www.seriouseats.com/search", &[("q", query)]).await?, "https://www.seriouseats.com"), words),
            "wiktionary" => {
                let word = query.split_whitespace().next().unwrap_or_default().to_lowercase();
                let mut url = Url::parse("https://en.wiktionary.org/api/rest_v1/page/definition/")?;
                url.path_segments_mut().ok().context("bad address")?.pop_if_empty().push(&word);
                let found = self.json(url.as_str(), &[]).await?;
                found["en"].as_array().into_iter().flatten().map(|m| {
                    let all: Vec<String> = list(&m["definitions"]).map(|d| strip(&s(d, "definition"))).filter(|d| !d.is_empty()).take(4).collect();
                    Found::complete(format!("{word} ({})", s(m, "partOfSpeech")), format!("https://en.wiktionary.org/wiki/{word}"), all.join("\n"))
                }).collect()
            }
            "hackernews" => {
                let api = "https://hn.algolia.com/api/v1/search";
                let (story, comment) = (&[("query", query), ("tags", "story"), ("hitsPerPage", "2")], &[("query", query), ("tags", "comment"), ("hitsPerPage", "3")]);
                let (stories, comments) = tokio::join!(self.json(api, story), self.json(api, comment));
                let (stories, comments) = (stories?, comments?);
                list(&stories["hits"]).chain(list(&comments["hits"])).map(|h| {
                    let date: String = s(h, "created_at").chars().take(10).collect();
                    let title = if h["title"].is_string() { s(h, "title") } else { format!("A comment on {}", s(h, "story_title")) };
                    let text = if h["title"].is_string() { format!("{} points. {}", h["points"], strip(&s(h, "story_text"))) } else { strip(&s(h, "comment_text")) };
                    Found::complete(format!("{title} ({date})"), format!("https://news.ycombinator.com/item?id={}", s(h, "objectID")), text)
                }).collect()
            }
            "nixos-forum" => {
                let found = self.json("https://discourse.nixos.org/search.json", &[("q", query)]).await?;
                list(&found["topics"]).map(|t| {
                    let blurb = list(&found["posts"]).find(|p| p["topic_id"] == t["id"]).map(|p| s(p, "blurb")).unwrap_or_default();
                    Found::new(s(t, "title"), format!("https://discourse.nixos.org/t/{}", t["id"]), blurb)
                }).collect()
            }
            "versions" => self.versions(words).await?,
            "flathub" => {
                let body = self.body(self.http.post("https://flathub.org/api/v2/search").json(&json!({ "query": query }))).await?;
                let found: Value = serde_json::from_str(&body)?;
                list(&found["hits"]).map(|h| Found::complete(s(h, "name"), format!("https://flathub.org/apps/{}", s(h, "app_id")), s(h, "summary"))).collect()
            }
            "github" => {
                let found = self.json("https://api.github.com/search/repositories", &[("q", query), ("per_page", "5")]).await?;
                list(&found["items"]).map(|r| {
                    let pushed: String = s(r, "pushed_at").chars().take(10).collect();
                    Found::new(s(r, "full_name"), s(r, "html_url"), format!("{} ({} stars, last changed {pushed})", s(r, "description"), r["stargazers_count"]))
                }).collect()
            }
            "mdn" => {
                // Its search is not meant for programs, but the index of its pages is a plain file.
                let pages = self.lists.lock().unwrap().get("mdn").filter(|(when, _)| when.elapsed() < DAY).map(|(_, pages)| pages.clone());
                let pages = match pages {
                    Some(pages) => pages,
                    None => {
                        let index = self.json("https://developer.mozilla.org/en-US/search-index.json", &[]).await?;
                        let pages = Arc::new(list(&index).map(|p| format!("{}\t{}", s(p, "url"), s(p, "title"))).collect::<Vec<_>>());
                        self.lists.lock().unwrap().insert("mdn", (Instant::now(), pages.clone()));
                        pages
                    }
                };
                let mut fits: Vec<(usize, Found)> = pages.iter().filter_map(|p| p.split_once('\t')).map(|(url, title)| (hits(title, words), Found::new(title, format!("https://developer.mozilla.org{url}"), "")))
                    .filter(|(h, _)| *h * 2 > words.len()).collect();
                fits.sort_by_key(|(h, f)| (std::cmp::Reverse(*h), f.title.len()));
                fits.into_iter().map(|(_, f)| f).collect()
            }
            "ifixit" => {
                let mut url = Url::parse("https://www.ifixit.com/api/2.0/search/")?;
                url.path_segments_mut().ok().context("bad address")?.pop_if_empty().push(query);
                let found = self.json(url.as_str(), &[("limit", "5")]).await?;
                list(&found["results"]).map(|r| Found::new(format!("{} ({})", s(r, "title"), s(r, "dataType")), s(r, "url"), s(r, "text") + &s(r, "summary"))).collect()
            }
            "health" => health(&self.text("https://wsearch.nlm.nih.gov/ws/query", &[("db", "healthTopics"), ("term", query), ("retmax", "3")]).await?),
            "science" => {
                let found = self.json("https://www.ebi.ac.uk/europepmc/webservices/rest/search", &[("query", query), ("format", "json"), ("resultType", "core"), ("pageSize", "4")]).await?;
                list(&found["resultList"]["result"]).map(|r| {
                    let about = format!("{}, {}, cited {} times", s(r, "pubYear"), s(&r["journalInfo"]["journal"], "title"), r["citedByCount"]);
                    Found::complete(s(r, "title"), format!("https://europepmc.org/article/{}/{}", s(r, "source"), s(r, "id")), format!("{about}\n{}", strip(&s(r, "abstractText"))))
                }).collect()
            }
            "places" => self.places(query).await?,
            "weather" => self.weather(query).await?,
            "exchange-rates" => {
                let codes: Vec<String> = query.split(|c: char| !c.is_ascii_alphabetic()).filter(|w| w.len() == 3).map(str::to_uppercase).filter(|w| w != "THE").collect();
                let base = codes.first().context("give currency codes, such as USD EUR")?;
                let others = codes[1..].join(",");
                let mut ask = vec![("base", base.as_str())];
                if !others.is_empty() {
                    ask.push(("symbols", &others));
                }
                let r = self.json("https://api.frankfurter.dev/v1/latest", &ask).await?;
                let rates: Vec<String> = r["rates"].as_object().into_iter().flatten().map(|(k, v)| format!("1 {base} = {v} {k}")).collect();
                vec![Found::complete(format!("Reference rates of {}", s(&r, "date")), "https://frankfurter.dev", rates.join("\n"))]
            }
            "steam" => {
                let found = self.json("https://store.steampowered.com/api/storesearch/", &[("term", query), ("cc", "us"), ("l", "en")]).await?;
                join_all(list(&found["items"]).take(3).map(|g| async move {
                    let id = &g["id"];
                    let runs = self.json(&format!("https://www.protondb.com/api/v1/reports/summaries/{id}.json"), &[]).await.map(|p| s(&p, "tier")).unwrap_or_else(|_| "unknown".into());
                    let price = g["price"]["final"].as_f64().map_or("free or not for sale".into(), |p| format!("${:.2}", p / 100.0));
                    let native = if g["platforms"]["linux"] == true { "has a Linux version, " } else { "" };
                    Found::complete(s(g, "name"), format!("https://store.steampowered.com/app/{id}"), format!("{price} in the US, {native}ProtonDB rating on Linux: {runs}"))
                })).await
            }
            "tv" => {
                let found = self.json("https://api.tvmaze.com/search/shows", &[("q", query)]).await?;
                list(&found).map(|r| &r["show"]).map(|t| {
                    let about = format!("{}, started {}, ended {}, rated {}", s(t, "status"), t["premiered"], t["ended"], t["rating"]["average"]);
                    Found::complete(s(t, "name"), s(t, "url"), format!("{about}\n{}", strip(&s(t, "summary"))))
                }).collect()
            }
            "books" => {
                let fields = "key,title,author_name,first_publish_year,ratings_average,ratings_count";
                let found = self.json("https://openlibrary.org/search.json", &[("q", query), ("limit", "5"), ("fields", fields)]).await?;
                list(&found["docs"]).map(|b| {
                    let authors: Vec<&str> = list(&b["author_name"]).filter_map(Value::as_str).take(3).collect();
                    let rating = b["ratings_average"].as_f64().map_or(String::new(), |r| format!(", rated {r:.1} of 5 by {} readers", b["ratings_count"]));
                    Found::complete(s(b, "title"), format!("https://openlibrary.org{}", s(b, "key")), format!("by {}, first published {}{rating}", authors.join(", "), b["first_publish_year"]))
                }).collect()
            }
            _ => bail!("there is no site called {site}"),
        })
    }

    /// Search a wiki. Some want every word to match, so shorter searches follow if the first finds nothing.
    async fn wiki(&self, api: &str, page: &str, searches: &[String]) -> Result<Vec<Found>> {
        for search in searches {
            let found = self.json(api, &[("action", "query"), ("list", "search"), ("format", "json"), ("srlimit", "5"), ("srsearch", search)]).await?;
            let out: Vec<Found> = list(&found["query"]["search"]).filter(|r| !s(r, "snippet").starts_with("#REDIRECT")).map(|r| {
                let title = s(r, "title");
                Found::new(&title, format!("{page}{}", title.replace(' ', "_").replace('?', "%3F").replace('#', "%23")), strip(&s(r, "snippet")))
            }).collect();
            if !out.is_empty() {
                return Ok(out);
            }
        }
        Ok(vec![])
    }

    /// Questions and their best answers.
    async fn forum(&self, site: &str, words: &[String]) -> Result<Vec<Found>> {
        const API: &str = "https://api.stackexchange.com/2.3";
        for search in fewer(words) {
            let found = self.json(&format!("{API}/search/advanced"), &[("site", site), ("q", &search), ("answers", "1"), ("sort", "relevance"), ("order", "desc"), ("pagesize", "4")]).await?;
            let ids: Vec<String> = list(&found["items"]).map(|q| q["question_id"].to_string()).collect();
            if ids.is_empty() {
                continue;
            }
            let answers = self.json(&format!("{API}/questions/{}/answers", ids.join(";")), &[("site", site), ("filter", "withbody"), ("sort", "votes"), ("order", "desc"), ("pagesize", "20")]).await?;
            return Ok(questions(&found, &answers));
        }
        Ok(vec![])
    }

    async fn feeds(&self, urls: &[&str], words: &[String]) -> Result<Vec<Found>> {
        let mut all = Vec::new();
        for text in join_all(urls.iter().map(|u| self.text(u, &[]))).await {
            all.push(feed(&text?));
        }
        let wanted: Vec<String> = words.iter().filter(|w| !["news", "latest", "today", "headlines", "headline", "recent", "sport", "sports", "tech"].contains(&w.as_str())).cloned().collect();
        if wanted.is_empty() {
            // The latest of each in turn. Headlines are what was asked for, so no page is opened.
            let longest = all.iter().map(Vec::len).max().unwrap_or(0);
            return Ok((0..longest).flat_map(|i| all.iter().filter_map(move |f| f.get(i))).map(|f| Found { complete: true, ..f.clone() }).collect());
        }
        Ok(fitting(all.concat(), &wanted))
    }

    /// Finds pages in the lists that review sites publish.
    async fn reviews(&self, words: &[String]) -> Result<Vec<Found>> {
        let maps = ["https://www.pcmag.com/picks", "https://www.techgearlab.com/sitemap.xml", "https://www.outdoorgearlab.com/sitemap.xml"];
        let lists = join_all(maps.iter().map(|m| self.pages(m))).await;
        if lists.iter().all(Result::is_err) {
            bail!("the review sites do not answer");
        }
        let mut best: Vec<Found> = Vec::new();
        for pages in lists.into_iter().flatten() {
            // The best of each site, so that one cannot crowd out the others.
            best.extend(review_pages(&pages, words).into_iter().take(2));
        }
        best.sort_by_key(|f| std::cmp::Reverse(hits(&f.title, words)));
        Ok(best)
    }

    async fn pages(&self, map: &'static str) -> Result<Arc<Vec<String>>> {
        if let Some((when, pages)) = self.lists.lock().unwrap().get(map)
            && when.elapsed() < DAY
        {
            return Ok(pages.clone());
        }
        static PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<loc>\s*([^<\s]+)|href="(/picks/[a-z0-9-]+)""#).unwrap());
        let pages: Arc<Vec<String>> = Arc::new(PAGE.captures_iter(&self.text(map, &[]).await?).filter_map(|c| match (c.get(1), c.get(2)) {
            (Some(url), _) => Some(plain(url.as_str())),
            (_, Some(path)) => Some(format!("https://www.pcmag.com{}", path.as_str())),
            _ => None,
        }).collect::<std::collections::BTreeSet<_>>().into_iter().collect());
        self.lists.lock().unwrap().insert(map, (Instant::now(), pages.clone()));
        Ok(pages)
    }

    async fn versions(&self, words: &[String]) -> Result<Vec<Found>> {
        let name = words.iter().filter(|w| !["latest", "version", "release", "newest", "current", "stable"].contains(&w.as_str())).cloned().collect::<Vec<_>>().join("-");
        if name.is_empty() {
            bail!("give the name of the program");
        }
        // Repology is slow or down at times, so it gets little time and then another source is asked.
        let first = match tokio::time::timeout(Duration::from_secs(5), self.repology(&name)).await {
            Ok(found) => found,
            Err(_) => {
                self.resting.lock().unwrap().insert("repology.org".into(), Instant::now() + REST);
                Err(anyhow::anyhow!("it did not answer"))
            }
        };
        match first {
            Ok(found) if !found.is_empty() => Ok(found),
            _ => Ok(releases(&self.json("https://release-monitoring.org/api/v2/projects/", &[("name", &name)]).await?)),
        }
    }

    async fn repology(&self, name: &str) -> Result<Vec<Found>> {
        let exact = self.json(&format!("https://repology.org/api/v1/project/{name}"), &[]).await?;
        if list(&exact).next().is_some() {
            return Ok(vec![version(name, &exact)]);
        }
        let found = self.json("https://repology.org/api/v1/projects/", &[("search", name)]).await?;
        let mut projects: Vec<(&String, &Value)> = found.as_object().into_iter().flatten().collect();
        projects.sort_by_key(|(_, p)| std::cmp::Reverse(list(p).count()));
        Ok(projects.into_iter().take(4).map(|(name, p)| version(name, p)).collect())
    }

    async fn places(&self, query: &str) -> Result<Vec<Found>> {
        let mut last = self.places.lock().await;
        if let Some(wait) = last.and_then(|l| Duration::from_millis(1100).checked_sub(l.elapsed())) {
            tokio::time::sleep(wait).await;
        }
        *last = Some(Instant::now());
        let found = self.json("https://nominatim.openstreetmap.org/search", &[("q", &query.replace(',', " in ")), ("format", "jsonv2"), ("extratags", "1"), ("limit", "6"), ("accept-language", "en")]).await?;
        Ok(list(&found).map(|p| {
            let tag = |k: &str| Some(s(&p["extratags"], k)).filter(|v| !v.is_empty()).map(|v| format!("{}: {v}", k.replace('_', " ")));
            let about: Vec<String> = [Some(format!("kind: {}", s(p, "type"))), tag("opening_hours"), tag("phone"), tag("website")].into_iter().flatten().collect();
            Found::complete(s(p, "display_name"), format!("https://www.openstreetmap.org/{}/{}", s(p, "osm_type"), p["osm_id"]), about.join("\n"))
        }).collect())
    }

    async fn weather(&self, query: &str) -> Result<Vec<Found>> {
        const EXTRA: &[&str] = &["weather", "forecast", "today", "tomorrow", "tonight", "this", "next", "week", "weekend", "in", "for", "the", "temperature", "now", "current"];
        let place: Vec<&str> = query.split([' ', ',']).filter(|w| !w.is_empty() && !EXTRA.contains(&w.to_lowercase().as_str())).collect();
        let mut at = Value::Null;
        // "Portland Oregon" is known as Portland, so drop words from the end, then use them to choose.
        for n in (1..=place.len()).rev() {
            let found = self.json("https://geocoding-api.open-meteo.com/v1/search", &[("name", &place[..n].join(" ")), ("count", "10")]).await?;
            let rest: Vec<String> = place[n..].iter().map(|w| w.to_lowercase()).collect();
            let best = list(&found["results"]).enumerate().max_by_key(|(i, r)| (hits(&format!("{} {} {}", s(r, "admin1"), s(r, "country"), s(r, "country_code")), &rest), std::cmp::Reverse(*i)));
            if let Some((_, r)) = best {
                at = r.clone();
                break;
            }
        }
        if at.is_null() {
            bail!("it does not know a place called {}", place.join(" "));
        }
        let us = at["country_code"] == "US";
        let (lat, lon) = (at["latitude"].to_string(), at["longitude"].to_string());
        let f = self.json("https://api.open-meteo.com/v1/forecast", &[
            ("latitude", &lat), ("longitude", &lon), ("timezone", "auto"), ("current", "temperature_2m,apparent_temperature,precipitation,wind_speed_10m,weather_code"),
            ("daily", "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,precipitation_sum,wind_speed_10m_max"),
            ("temperature_unit", if us { "fahrenheit" } else { "celsius" }), ("wind_speed_unit", if us { "mph" } else { "kmh" }),
        ]).await?;
        Ok(vec![Found::complete(format!("Weather in {}, {}, {}", s(&at, "name"), s(&at, "admin1"), s(&at, "country")), "https://open-meteo.com", forecast(&f))])
    }
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn s(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}

/// Turn the codes HTML uses for some characters back into the characters.
fn plain(text: &str) -> String {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#x?[0-9a-fA-F]+|[a-z]+);").unwrap());
    CODE.replace_all(text, |c: &regex::Captures| match &c[1] {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" | "rsquo" | "lsquo" => "'".into(),
        "nbsp" => " ".into(),
        n => {
            let code = n.strip_prefix("#x").map(|h| u32::from_str_radix(h, 16)).or_else(|| n.strip_prefix('#').map(str::parse));
            code.and_then(Result::ok).and_then(char::from_u32).map_or_else(|| c[0].to_owned(), String::from)
        }
    }).into_owned()
}

/// Text without its HTML.
fn strip(html: &str) -> String {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</?(p|br|li|ul|ol|div|pre|h\d)\b[^>]*>").unwrap());
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
    let text = plain(&TAG.replace_all(&BREAK.replace_all(html, "\n"), ""));
    text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

/// The words of a search that say what it is about, in order.
fn words(query: &str) -> Vec<String> {
    const COMMON: &[&str] = &["the", "an", "of", "in", "on", "to", "for", "and", "or", "is", "are", "how", "do", "does", "what", "who", "when", "where", "which", "my", "with", "can", "it"];
    let mut out: Vec<String> = Vec::new();
    for w in query.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 1 && !COMMON.contains(w)) {
        if !out.iter().any(|o| o == w) {
            out.push(w.to_owned());
        }
    }
    out
}

/// The same search with fewer and fewer words, for sites that want all of them to match.
fn fewer(words: &[String]) -> Vec<String> {
    let mut out: Vec<String> = [words.len(), 3, 2, 1].iter().filter(|n| **n > 0 && **n <= words.len()).map(|n| words[..*n].join(" ")).collect();
    out.dedup();
    out
}

fn hits(text: &str, words: &[String]) -> usize {
    let text = text.to_lowercase();
    words.iter().filter(|w| text.contains(if w.len() > 3 { w.trim_end_matches('s') } else { w.as_str() })).count()
}

/// Those that mention at least half of the words, best first and otherwise in their own order.
fn fitting(found: Vec<Found>, words: &[String]) -> Vec<Found> {
    let mut out: Vec<(usize, Found)> = found.into_iter().map(|f| (hits(&f.title, words) * 2 + hits(&f.text, words), hits(&format!("{} {} {}", f.title, f.text, f.url), words), f))
        .filter(|(_, any, _)| *any * 2 >= words.len().max(1)).map(|(score, _, f)| (score, f)).collect();
    out.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let mut seen = std::collections::HashSet::new();
    out.into_iter().map(|(_, f)| f).filter(|f| seen.insert(f.url.clone())).collect()
}

/// The text of a page without its menus, link numbers and contents list.
fn readable(page: &str) -> impl Iterator<Item = String> {
    static LINK_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\s*•/|.\d]*\[[^\]]*\](\[\d+\])?[\s*•/|.]*$|^\]?\[\d+\]|^[*•\[\]\s/|]*$|^\d+(\.\d+)*\s.{0,60}$").unwrap());
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\]\[\d+\]").unwrap());
    let lines: Vec<&str> = page.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    // Everything above the title is menus.
    let start = lines.iter().position(|l| l.starts_with("# ")).unwrap_or(0);
    // Menus are rows of links, or a word or two without a number or a sign.
    let menu = |l: &str| l.matches("][").count() > 2 || (!l.starts_with('#') && l.split_whitespace().count() < 4 && !l.contains(|c: char| c.is_ascii_digit() || "=:$`".contains(c)));
    let kept: Vec<String> = lines[start..].iter().filter(|l| !LINK_ONLY.is_match(l) && !menu(l)).map(|l| MARK.replace_all(l, "").replace('[', "")).collect();
    kept.into_iter()
}

/// The parts of a page that mention the most of the words, in the order they appear.
pub fn passages(page: &str, words: &[String]) -> String {
    const PART: usize = 350;
    let mut parts = vec![String::new()];
    for line in readable(page) {
        if parts.last().is_some_and(|p| p.len() > PART) {
            parts.push(String::new());
        }
        if let Some(p) = parts.last_mut() {
            p.extend(line.chars().take(1000));
            p.push('\n');
        }
    }
    let mut ranked: Vec<(usize, usize)> = parts.iter().enumerate().map(|(i, p)| (hits(p, words), i)).filter(|(h, _)| *h > 0).collect();
    // The start of a page usually says what it is about.
    if let Some(first) = ranked.iter_mut().find(|(_, i)| *i == 0) {
        first.0 += 1;
    }
    ranked.sort_by_key(|(h, i)| (std::cmp::Reverse(*h), *i));
    let (mut room, mut chosen) = (EXCERPT, Vec::new());
    for (_, i) in ranked {
        let size = parts[i].chars().count();
        if size <= room || chosen.is_empty() {
            room = room.saturating_sub(size);
            chosen.push(i);
        }
    }
    chosen.sort();
    chosen.iter().map(|i| parts[*i].trim().chars().take(EXCERPT).collect::<String>()).collect::<Vec<_>>().join("\n...\n")
}

/// What a list of the best products recommends: the award, the product and the first words about it. Empty if the page is not
/// laid out like that.
fn winners(page: &str) -> String {
    let mut award = String::new();
    let mut out: Vec<(String, String)> = Vec::new();
    for line in readable(page) {
        let line = line.replace(']', "");
        let line = line.split("Jump To").next().unwrap_or_default();
        if let Some(product) = line.strip_prefix("### ") {
            out.push((format!("{award}: {}", product.trim()), String::new()));
        } else if let Some(section) = line.strip_prefix("## ") {
            award = section.trim().to_owned();
        } else if let Some((_, about)) = out.last_mut().filter(|_| line.len() > 50 && !line.starts_with(['#', '*', '│']))
            && about.len() < 160
        {
            about.push_str(&format!("{line} "));
        }
    }
    out.retain(|(name, about)| !about.is_empty() && name.split(':').next().is_some_and(|a| ["best", "top", "pick", "versatile", "budget", "value"].iter().any(|w| a.to_lowercase().contains(w))));
    if out.len() < 2 {
        return String::new();
    }
    out.iter().take(9).map(|(name, about)| format!("- {name}. {}\n", about.chars().take(170).collect::<String>().trim())).collect()
}

/// The items of a news feed.
fn feed(xml: &str) -> Vec<Found> {
    static ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<item\b.*?</item>").unwrap());
    let part = |item: &str, tag: &str| {
        let start = item.find(&format!("<{tag}>")).map(|i| i + tag.len() + 2)?;
        let text = &item[start..start + item[start..].find(&format!("</{tag}>"))?];
        Some(strip(&plain(text.trim().trim_start_matches("<![CDATA[").trim_end_matches("]]>"))))
    };
    ITEM.find_iter(xml).map(|i| {
        let i = i.as_str();
        let date: String = part(i, "pubDate").unwrap_or_default().chars().take(16).collect();
        Found::new(format!("{} ({date})", part(i, "title").unwrap_or_default()), part(i, "link").unwrap_or_default(), part(i, "description").unwrap_or_default().chars().take(400).collect::<String>())
    }).collect()
}

/// The links of a results page, on that site only.
fn links(html: &str, site: &str) -> Vec<Found> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<a\b[^>]*?href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap());
    LINK.captures_iter(html).filter_map(|c| {
        let url = plain(&c[1]);
        let url = if url.starts_with('/') && !url.starts_with("//") { format!("{site}{url}") } else { url };
        let title = strip(&c[2]).split_whitespace().collect::<Vec<_>>().join(" ");
        (url.starts_with(&format!("{site}/")) && !url.contains(['?', '#']) && title.len() > 3).then(|| Found::new(title, url, ""))
    }).collect()
}

fn review_pages(pages: &[String], words: &[String]) -> Vec<Found> {
    let mut out: Vec<(usize, usize, Found)> = pages.iter().filter_map(|url| {
        let path = url.splitn(4, '/').nth(3)?;
        let name = path.replace(['-', '_', '/'], " ");
        let fits = hits(&name, words);
        // Lists of the best answer more questions than single reviews, and shorter addresses are broader.
        let kind = usize::from(name.contains("best")) + usize::from(path.contains("/best-"));
        (fits * 2 > words.iter().filter(|w| *w != "best" && *w != "review" && *w != "reviews").count()).then(|| (fits * 2 + kind, path.len(), Found::new(name, url, "")))
    }).collect();
    out.sort_by_key(|(score, length, _)| (std::cmp::Reverse(*score), *length));
    out.into_iter().map(|(.., f)| f).collect()
}

fn questions(found: &Value, answers: &Value) -> Vec<Found> {
    list(&found["items"]).map(|q| {
        let best = list(&answers["items"]).filter(|a| a["question_id"] == q["question_id"]).max_by_key(|a| (a["is_accepted"] == true, a["score"].as_i64().unwrap_or(0)));
        let text = best.map_or("No answer yet.".into(), |a| format!("Best answer ({} votes):\n{}", a["score"], strip(&s(a, "body"))));
        Found::complete(plain(&s(q, "title")), s(q, "link"), text)
    }).collect()
}

fn health(xml: &str) -> Vec<Found> {
    static TOPIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<document [^>]*url="([^"]+)".*?</document>"#).unwrap());
    TOPIC.captures_iter(xml).map(|c| {
        let part = |name: &str| {
            let after = c[0].split(&format!("<content name=\"{name}\">")).nth(1)?;
            Some(strip(&plain(after.split("</content>").next()?)))
        };
        Found::complete(part("title").unwrap_or_default(), &c[1], part("FullSummary").unwrap_or_default())
    }).collect()
}

fn version(name: &str, packages: &Value) -> Found {
    let mut newest: Vec<String> = list(packages).filter(|p| p["status"] == "newest").map(|p| s(p, "version")).collect();
    newest.sort();
    newest.dedup();
    let nix = list(packages).find(|p| p["repo"] == "nix_unstable").map_or(String::new(), |p| format!("\nIn nixpkgs unstable: {}", s(p, "version")));
    let text = if newest.is_empty() { "Its newest version is not known.".into() } else { format!("Newest version: {}", newest.join(", ")) };
    Found::complete(name, format!("https://repology.org/project/{name}/versions"), text + &nix)
}

/// Programs called the same, from Fedora's release watcher. Libraries of a programming language come last.
fn releases(found: &Value) -> Vec<Found> {
    let mut all: Vec<&Value> = list(&found["items"]).collect();
    all.sort_by_key(|p| !s(p, "ecosystem").starts_with("http"));
    all.into_iter().filter_map(|p| {
        // Its `version` may be a test version.
        let newest = p["stable_versions"][0].as_str()?;
        let kind = Some(s(p, "ecosystem")).filter(|e| !e.starts_with("http")).map_or(String::new(), |e| format!(" (the {e} package)"));
        Some(Found::complete(s(p, "name") + &kind, format!("https://release-monitoring.org/project/{}/", p["id"]), format!("Newest stable version: {newest}\nHome page: {}", s(p, "homepage"))))
    }).collect()
}

fn forecast(f: &Value) -> String {
    let sky = |code: &Value| match code.as_u64().unwrap_or(99) {
        0 => "clear",
        1 | 2 => "partly cloudy",
        3 => "cloudy",
        45 | 48 => "fog",
        51..=57 => "drizzle",
        61..=67 | 80..=82 => "rain",
        71..=77 | 85 | 86 => "snow",
        95..=99 => "thunderstorms",
        _ => "unknown",
    };
    let (now, daily, unit, wind) = (&f["current"], &f["daily"], s(&f["daily_units"], "temperature_2m_max"), s(&f["current_units"], "wind_speed_10m"));
    let mut out = format!("Now ({}): {}, {}{unit}, feels like {}{unit}, wind {} {wind}\n", s(now, "time"), sky(&now["weather_code"]), now["temperature_2m"], now["apparent_temperature"], now["wind_speed_10m"]);
    for (i, day) in list(&daily["time"]).enumerate() {
        out.push_str(&format!("{}: {}, {} to {}{unit}, {}% chance of rain or snow\n", day.as_str().unwrap_or_default(), sky(&daily["weather_code"][i]), daily["temperature_2m_min"][i], daily["temperature_2m_max"][i], daily["precipitation_probability_max"][i]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_consistent() {
        let sites = Sites::new(true).unwrap();
        assert!(FORUMS.iter().all(|(name, _)| SITES.iter().any(|(n, ..)| n == name)));
        assert!(sites.covers("https://www.pcmag.com/picks/the-best-tvs") && sites.covers("https://en.wikipedia.org/wiki/Foot"));
        for other in ["https://evil.example/en.wikipedia.org", "https://en.wikipedia.org.evil.example/", "https://notpcmag.com/", "nonsense"] {
            assert!(!sites.covers(other), "{other}");
        }
        assert!(Sites::new(false).unwrap().list().is_empty());
    }

    #[test]
    fn reads_feeds_links_and_forums() {
        let rss = "<item><title><![CDATA[Storm &amp; flood hits]]></title><link>https://x/1</link><description>&lt;p&gt;Rain&lt;/p&gt;</description><pubDate>Thu, 24 Dec 2026 10:00:00 GMT</pubDate></item>";
        let f = feed(rss);
        assert_eq!((f[0].title.as_str(), f[0].text.as_str()), ("Storm & flood hits (Thu, 24 Dec 2026)", "Rain"));
        let l = links(r##"<a class="x" href="/publications/p550"><b>Capital gains</b></a><a href="https://other/x">Capital</a><a href="#top">Capital</a>"##, "https://www.irs.gov");
        assert_eq!((l.len(), l[0].url.as_str()), (1, "https://www.irs.gov/publications/p550"));
        let q = json!({ "items": [{ "question_id": 1, "title": "It&#39;s slow", "link": "https://q/1" }] });
        let a = json!({ "items": [{ "question_id": 1, "score": 9, "is_accepted": false, "body": "<p>no</p>" }, { "question_id": 1, "score": 3, "is_accepted": true, "body": "<p>Use <code>-j</code></p>" }] });
        let f = questions(&q, &a);
        assert_eq!((f[0].title.as_str(), f[0].text.as_str()), ("It's slow", "Best answer (3 votes):\nUse -j"));
    }

    #[test]
    fn a_program_comes_before_a_library_of_the_same_name() {
        let f = releases(&json!({ "items": [
            { "id": 1, "name": "pipewire", "ecosystem": "crates.io", "homepage": "https://crates.io/crates/pipewire", "version": "0.10.1", "stable_versions": ["0.10.1"] },
            { "id": 2, "name": "pipewire", "ecosystem": "https://pipewire.org", "homepage": "https://pipewire.org", "version": "1.7.0-rc1", "stable_versions": ["1.6.12", "1.6.11"] },
            { "id": 3, "name": "pipewire", "ecosystem": "x", "homepage": "", "version": null, "stable_versions": [] },
        ] }));
        assert_eq!(f.iter().map(|f| f.title.as_str()).collect::<Vec<_>>(), ["pipewire", "pipewire (the crates.io package)"]);
        assert!(f[0].text.contains("1.6.12") && !f[0].text.contains("rc1"));
    }

    #[test]
    fn finds_reviews_by_their_address() {
        let pages: Vec<String> = ["topics/audio/sony-wh-1000xm5", "topics/audio/best-wireless-headphones", "topics/floor-cleaning/best-vacuum-cleaner", "company/jobs"].iter().map(|p| format!("https://www.techgearlab.com/{p}")).collect();
        let first = |q: &str| review_pages(&pages, &words(q)).first().map(|f| f.url.clone()).unwrap_or_default();
        assert!(first("best wireless headphones").ends_with("best-wireless-headphones"));
        assert!(first("Sony WH-1000XM5 review").ends_with("wh-1000xm5"));
        assert_eq!(first("electric guitar"), "");
        let page = "# Best Toasters\n## Best on a Budget\n### [Dualit 2][4]\nIt toasts evenly on both sides and costs less than most of the others.\n## Best 4-Slice\n### Smeg\nIt is large, handsome and heavy, and takes four thick slices at once.\n## How to choose\n### Size\nMeasure the counter first, because some of these are larger than they look.\n";
        assert_eq!(winners(page).lines().map(|l| l.split('.').next().unwrap()).collect::<Vec<_>>(), ["- Best on a Budget: Dualit 2", "- Best 4-Slice: Smeg"]);
        assert_eq!(winners("# A page\nText."), "");
    }

    #[test]
    fn picks_the_parts_that_matter() {
        let filler = "Nothing of interest here, only filler. ".repeat(10);
        let page = format!("{filler}\n{filler}\nThe font size is set with font=monospace:size=12\n{filler}\n{filler}\n");
        let out = passages(&page, &words("font size"));
        assert!(out.contains("size=12") && out.chars().count() <= EXCERPT, "{out}");
        let page = "* [Log in][1]\n[\nMenu\n][2]\n# Foot\n1. [Web][3]\n2.1 Usage\nThe font of [foot][4] is set in its file.\n";
        assert_eq!(passages(page, &words("font")), "# Foot\nThe font of foot is set in its file.");
        assert_eq!(fewer(&words("how do I set the foot terminal font size")), ["set foot terminal font size", "set foot terminal", "set foot", "set"]);
    }

    /// `cargo test -p hotrod-daemon --lib every_site -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "uses the web"]
    async fn every_site_answers() {
        let sites = Sites::new(true).unwrap();
        let query = |site: &str| match site {
            "wikipedia" => "2026 Ballon d'Or", "wiktionary" => "petrichor", "news" | "sport" | "tech-news" => "", "reviews" => "best wireless headphones", "hackernews" => "mechanical keyboard",
            "archwiki" => "foot terminal font size", "nixos-wiki" => "boot loader timeout", "nixos-forum" => "loadModels ollama", "versions" => "pipewire", "flathub" => "photo editor",
            "github" => "foot terminal wayland", "mdn" => "fetch abort", "ifixit" => "thinkpad battery", "health" => "migraine", "science" => "caffeine sleep", "recipes" => "lasagna",
            "travel" => "Lisbon", "places" => "pharmacy, Bergen", "weather" => "Portland Oregon tomorrow", "exchange-rates" => "USD EUR JPY", "steam" => "hades",
            "tv" => "severance", "books" => "project hail mary", _ => "clean",
        };
        let only = std::env::var("SITE").ok();
        let mut wrong = Vec::new();
        for (site, _) in sites.list().into_iter().filter(|(s, _)| only.as_ref().map_or(!FORUMS.iter().any(|(f, _)| f == s), |o| o == s)) {
            let start = Instant::now();
            let out = sites.search(&std::env::var("QUERY").unwrap_or_else(|_| query(site).into()), &[site.into()]).await.unwrap();
            let show = if only.is_some() { 6000 } else { 420 };
            println!("---- {:.1}s, {} characters\n{}\n", start.elapsed().as_secs_f32(), out.len(), out.chars().take(show).collect::<String>());
            if out.contains("Nothing was found") {
                wrong.push(site);
            }
        }
        assert!(wrong.is_empty(), "no answer: {wrong:?}");
    }
}
