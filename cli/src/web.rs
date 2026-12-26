//! Reading web pages without a browser: only what is worth reading, as Markdown.
//! `dom_smoothie` finds the main text, and `texting_robots` says what a site allows
//! programs to read when several pages are wanted.

use crate::backend::page_reader;
use anyhow::{Context, Result, bail};
use dom_smoothie::dom_query::Document;
use dom_smoothie::{Config, Readability, TextMode};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};
use texting_robots::Robot;
use url::Url;

/// How websites see us. No tricks: a site that does not want programs can say so.
const NAME: &str = "MaaX";
const MAX_BYTES: u64 = 20_000_000;
/// How many characters of a page the model gets at once.
const PART: usize = 16_000;
const MOST_PAGES: usize = 30;
const PAUSE: Duration = Duration::from_millis(500);
/// Sites that want longer pauses than this are left alone.
const LONGEST_PAUSE: f32 = 10.0;
const TIME: Duration = Duration::from_secs(150);

#[derive(Clone, Debug)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub text: String,
    links: Vec<Url>,
    /// Hardly any text: scripts may build this page.
    pub thin: bool,
}

/// Pages that were read, so that going on in one does not fetch it again.
#[derive(Default)]
pub struct Library {
    pages: VecDeque<Page>,
}

impl Library {
    pub fn get(&self, url: &str) -> Option<&Page> {
        let wanted = clean(&Url::parse(url).ok()?);
        self.pages.iter().find(|p| p.url == wanted.as_str())
    }

    pub fn keep(&mut self, page: Page) {
        self.pages.retain(|p| p.url != page.url);
        self.pages.push_back(page);
        if self.pages.len() > 60 {
            self.pages.pop_front();
        }
    }
}

impl Page {
    /// Builds a page from what a site or the browser gave us.
    pub fn from_html(url: &Url, html: &str) -> Self {
        let whole = Document::from(html);
        let base = whole.select("base[href]").attr("href");
        let base = base.and_then(|b| url.join(&b).ok()).unwrap_or(url.clone());
        let mut seen = HashSet::new();
        let anchors = whole.select("a[href]");
        let links = anchors.nodes().iter().filter_map(|a| {
            let link = base.join(a.attr("href")?.trim()).ok()?;
            let link = clean(&link);
            (link.scheme().starts_with("http") && seen.insert(link.clone())).then_some(link)
        });
        let links: Vec<Url> = links.collect();
        let title = whole.select("title").first().text().trim().to_string();
        whole
            .select(
                "script,style,noscript,template,svg,iframe,nav,footer,[hidden],[aria-hidden=true]",
            )
            .remove();
        // Addresses inside the text take a lot of room. Links are listed on request.
        let body = whole.select("body");
        body.strip_elements(&["a"]);
        body.select("img").remove();
        let everything = tidy(
            &body
                .nodes()
                .first()
                .map_or_else(String::new, |b| b.md(None).to_string()),
        );
        let settings = Config {
            text_mode: TextMode::Markdown,
            ..Config::default()
        };
        let stripped = whole.html();
        let article = Readability::new(stripped.to_string(), Some(url.as_str()), Some(settings))
            .and_then(|mut r| r.parse())
            .map(|a| tidy(&a.text_content))
            .unwrap_or_default();
        // Lists, shops and front pages have no main text. Then all of it counts.
        let text = match article.len() * 3 >= everything.len() && article.len() > 400 {
            true => article,
            false => everything,
        };
        Self {
            url: clean(url).to_string(),
            title,
            thin: text.chars().count() < 200,
            text,
            links,
        }
    }

    /// The part from this character on, for the model.
    pub fn part(&self, start: usize, links: bool) -> String {
        let all = self.text.chars().count();
        let mut answer = format!("Page: {}\nAddress: {}\n\n", self.title, self.url);
        if links {
            answer += "Links on this page:\n";
            for link in self.links.iter().take(250) {
                answer += &format!("{link}\n");
            }
            return answer;
        }
        answer.extend(self.text.chars().skip(start).take(PART));
        let end = start + PART;
        if start >= all && all > 0 {
            answer += &format!("[The page has only {all} characters.]");
        } else if end < all {
            answer += &format!(
                "\n[Characters {start} to {end} of {all}. Read on with web_read and start {end}. \
                 If you answer without the rest, say so.]"
            );
        }
        answer
    }
}

/// Without the part that only says where to scroll.
fn clean(url: &Url) -> Url {
    let mut url = url.clone();
    url.set_fragment(None);
    url
}

fn tidy(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if !line.is_empty() || lines.last().is_some_and(|l| !l.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_string()
}

fn same_site(one: &Url, other: &Url) -> bool {
    let host = |u: &Url| {
        let host = u.host_str().unwrap_or("").to_lowercase();
        let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
        let port = match u.port_or_known_default() {
            Some(80 | 443) => None,
            port => port,
        };
        (host, port)
    };
    host(one) == host(other)
}

struct Answer {
    url: Url,
    status: u16,
    kind: String,
    bytes: Vec<u8>,
}

/// Gets an address. The user allowed one site, so it never leads to another.
fn get(url: &Url) -> Result<Answer> {
    let mut url = clean(url);
    for _ in 0..8 {
        let mut reply = page_reader(Duration::from_secs(40))
            .get(url.as_str())
            .header(
                "User-Agent",
                format!("{NAME}/{}", env!("CARGO_PKG_VERSION")),
            )
            .header(
                "Accept",
                "text/html,application/xhtml+xml,text/*;q=0.9,*/*;q=0.5",
            )
            .header("Accept-Language", "en,*;q=0.5")
            .call()
            .with_context(|| format!("cannot open {url}"))?;
        let header = |name: &str| {
            let value = reply.headers().get(name)?;
            Some(value.to_str().ok()?.to_string())
        };
        let status = reply.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(next) = header("location")
        {
            let next = clean(&url.join(&next)?);
            if !next.scheme().starts_with("http") || !same_site(&url, &next) {
                bail!(
                    "this page moved to {next}. That is another site, so read it with a call of its own"
                );
            }
            url = next;
            continue;
        }
        let kind = header("content-type").unwrap_or_default().to_lowercase();
        let body = reply.body_mut().with_config().limit(MAX_BYTES);
        let bytes = body.read_to_vec().context("cannot read the page")?;
        return Ok(Answer {
            url,
            status,
            kind,
            bytes,
        });
    }
    bail!("the page leads in circles")
}

/// Text in the language of the page: most use UTF-8, and others say what they use.
fn decode(bytes: &[u8], kind: &str) -> String {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_lowercase();
    let named = |text: &str| {
        let rest = text.split("charset=").nth(1)?;
        let rest = rest.trim_start_matches(['"', '\'']);
        let name = rest.split(['"', '\'', ';', ' ', '>', '/']).next()?;
        encoding_rs::Encoding::for_label(name.as_bytes())
    };
    let encoding = named(kind).or_else(|| named(&start));
    let (text, ..) = encoding.unwrap_or(encoding_rs::UTF_8).decode(bytes);
    text.into_owned()
}

pub fn read(url: &str) -> Result<Page> {
    let url = Url::parse(url).context("this is not an address")?;
    let answer = get(&url)?;
    match answer.status {
        200..=299 => {}
        401 | 403 | 429 | 503 => bail!(
            "the site refuses programs that read its pages (HTTP {}). Use another source",
            answer.status
        ),
        404 | 410 => bail!("there is no such page (HTTP {})", answer.status),
        status => bail!("the site answered with HTTP {status}"),
    }
    page(answer)
}

fn page(answer: Answer) -> Result<Page> {
    let (url, kind) = (&answer.url, answer.kind.as_str());
    let name = url.path_segments().and_then(|mut s| s.next_back());
    let name = name.filter(|n| !n.is_empty()).unwrap_or(url.as_str());
    let plain = |text: String| Page {
        url: url.to_string(),
        title: name.to_string(),
        text,
        links: Vec::new(),
        thin: false,
    };
    if kind.contains("pdf") || answer.bytes.starts_with(b"%PDF-") {
        let file = std::env::temp_dir().join(format!("maax-page-{}.pdf", std::process::id()));
        std::fs::write(&file, &answer.bytes)?;
        let text = maax_documents::read(&file).map(|c| c.text);
        let _ = std::fs::remove_file(&file);
        return text.map(plain);
    }
    if kind.contains("html") || kind.is_empty() {
        return Ok(Page::from_html(url, &decode(&answer.bytes, kind)));
    }
    let readable = ["text/", "json", "xml", "javascript", "yaml"];
    if readable.iter().any(|r| kind.contains(r)) {
        return Ok(plain(decode(&answer.bytes, kind)));
    }
    bail!("this is not a page but a file ({kind})")
}

/// Reads a page and those it links to on the same site, politely.
pub struct Crawl {
    pub pages: Vec<Page>,
    /// What was left out, and why.
    pub notes: Vec<String>,
}

pub fn crawl(
    from: &str,
    most: usize,
    under: Option<&str>,
    stop: &dyn Fn() -> bool,
) -> Result<Crawl> {
    let first = clean(&Url::parse(from).context("this is not an address")?);
    let most = most.clamp(1, MOST_PAGES);
    let rules = rules(&first)?;
    if !rules.allowed(first.as_str()) {
        bail!("the site asks programs not to read this page (robots.txt)");
    }
    let pause = rules.delay.unwrap_or(0.0);
    if pause > LONGEST_PAUSE {
        bail!("the site asks programs to wait {pause} s between pages, which takes too long here");
    }
    let pause = PAUSE.max(Duration::from_secs_f32(pause.max(0.0)));
    let end = Instant::now() + TIME;
    let mut found = Crawl {
        pages: Vec::new(),
        notes: Vec::new(),
    };
    let (mut queue, mut seen) = (
        VecDeque::from([first.clone()]),
        HashSet::from([first.clone()]),
    );
    let mut refused = 0;
    while let Some(url) = queue.pop_front() {
        if found.pages.len() >= most {
            found.notes.push(format!(
                "{} more pages were found but not read",
                queue.len() + 1
            ));
            break;
        }
        if stop() || Instant::now() > end {
            found
                .notes
                .push("stopped before all pages were read".into());
            break;
        }
        if seen.len() > 1 {
            std::thread::sleep(pause);
        }
        let read = match read(url.as_str()) {
            Ok(page) => page,
            Err(error) if found.pages.is_empty() => return Err(error),
            Err(error) => {
                found.notes.push(format!("{url}: {error:#}"));
                // Do not press a site that starts to refuse.
                if error.to_string().contains("refuses programs") {
                    break;
                }
                continue;
            }
        };
        for link in &read.links {
            let wanted = same_site(&first, link)
                && under.is_none_or(|u| link.path().starts_with(u))
                && is_page(link)
                && !seen.contains(link);
            if !wanted || seen.len() > 3000 {
                continue;
            }
            seen.insert(link.clone());
            match rules.allowed(link.as_str()) {
                true => queue.push_back(link.clone()),
                false => refused += 1,
            }
        }
        found.pages.push(read);
    }
    if refused > 0 {
        found.notes.push(format!(
            "{refused} pages were left out because the site asks for that (robots.txt)"
        ));
    }
    Ok(found)
}

/// Not a picture, a film, a program or an archive.
fn is_page(url: &Url) -> bool {
    let last = url.path_segments().and_then(|mut s| s.next_back());
    let Some((_, ending)) = last.unwrap_or("").rsplit_once('.') else {
        return true;
    };
    let files = [
        "png", "jpg", "jpeg", "gif", "webp", "svg", "ico", "css", "js", "zip", "gz", "7z", "exe",
        "dmg", "deb", "msi", "apk", "mp3", "mp4", "webm", "mov", "avi", "woff", "woff2", "ttf",
    ];
    !files.contains(&ending.to_lowercase().as_str())
}

fn rules(url: &Url) -> Result<Robot> {
    let address = url.join("/robots.txt")?;
    let text = match get(&address) {
        // A site without rules allows everything.
        Ok(answer) if (400..500).contains(&answer.status) => Vec::new(),
        Ok(answer) if answer.status < 300 && !answer.kind.contains("html") => answer.bytes,
        Ok(answer) if answer.status < 300 => Vec::new(),
        Ok(answer) => bail!("the site's rules cannot be read (HTTP {})", answer.status),
        Err(error) => return Err(error.context("the site's rules cannot be read")),
    };
    Robot::new(NAME, &text).context("the site's rules cannot be understood")
}

/// What a crawl found, for the model: every page with its beginning.
pub fn overview(crawl: &Crawl) -> String {
    let mut text = format!(
        "Read {} pages. Read any of them in full with web_read: they are kept.\n",
        crawl.pages.len()
    );
    let room = (15_000 / crawl.pages.len().max(1)).min(1_200);
    for page in &crawl.pages {
        let start: String = page.text.chars().take(room).collect();
        text += &format!(
            "\n## {}\n{} ({} characters)\n{start}\n",
            page.title,
            page.url,
            page.text.chars().count()
        );
    }
    for note in crawl.notes.iter().take(10) {
        text += &format!("\n[{note}]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_text_and_drops_the_rest() {
        let story =
            "<p>The queen of the hive lays every egg, and the workers feed her all day.</p>"
                .repeat(12);
        let html = format!(
            "<html><head><title>Bees</title><script>var x=1</script></head><body>
             <nav><a href='/a'>Menu entry</a></nav>
             <article><h2>The queen</h2>{story}<p>See <a href='/wax#top'>the wax</a>.</p>
             <table><tr><th>Item</th><th>Price</th></tr><tr><td>Honey</td><td>42</td></tr></table></article>
             <footer>Cookie notice</footer></body></html>"
        );
        let page = Page::from_html(&Url::parse("https://x.org/bees#q").unwrap(), &html);
        assert_eq!(
            (page.title.as_str(), page.url.as_str()),
            ("Bees", "https://x.org/bees")
        );
        for wanted in ["The queen", "every egg", "See the wax.", "Honey", "42"] {
            assert!(page.text.contains(wanted), "{wanted}: {}", page.text);
        }
        for unwanted in ["Menu entry", "Cookie", "var x", "/wax"] {
            assert!(!page.text.contains(unwanted), "{unwanted}: {}", page.text);
        }
        assert!(page.part(0, true).contains("https://x.org/wax\n"));
        assert!(!page.thin && page.part(9999, false).contains("has only"));
        let empty = Page::from_html(&Url::parse("https://x.org").unwrap(), "<div id=app></div>");
        assert!(empty.thin);
    }

    #[test]
    fn knows_its_way() {
        let url = |u: &str| Url::parse(u).unwrap();
        assert!(same_site(&url("http://x.org"), &url("https://www.x.org/a")));
        assert!(!same_site(
            &url("https://x.org"),
            &url("https://x.org.evil.com")
        ));
        assert!(!same_site(
            &url("http://localhost:1"),
            &url("http://localhost:2")
        ));
        assert!(is_page(&url("https://x.org/v1.2/")) && !is_page(&url("https://x.org/a.PNG")));
        assert_eq!(decode(b"caf\xe9", "text/html; charset=iso-8859-1"), "café");
        assert_eq!(
            decode("<meta charset=\"utf-8\">é".as_bytes(), ""),
            "<meta charset=\"utf-8\">é"
        );
    }
}
