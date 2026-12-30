//! Runs every case in `benchmark/cases` offline and prints the score table.
//! The format and the scoring rules are in `benchmark/README.md`.
//!
//! `cargo test --locked --test benchmark` fails when the cases with a wrong
//! edit differ from `benchmark/known-wrong.txt`, or those with a false alarm
//! from `benchmark/known-false-alarms.txt`. With `-- --gate` it fails on any.

use provenfix::{Options, Verdict, extract, fix, run};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::ops::{AddAssign, Range};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use url::Url;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

type Fail = Box<dyn std::error::Error + Send + Sync>;

const KINDS: [&str; 7] = [
    "relative",
    "web",
    "heading",
    "reference",
    "image",
    "html",
    "address",
];

/// The right answer for one link.
enum Answer {
    Fine,
    /// The proven replacement, and whether the old link still works.
    Repair(String, bool),
    Broken,
    Unknown,
}

struct Expected {
    file: String,
    kind: String,
    range: Range<usize>,
    answer: Answer,
}

#[derive(Clone, Copy, Default)]
struct Score {
    links: usize,
    wrong: usize,
    repairs: [usize; 2],
    broken: [usize; 2],
    false_alarms: usize,
    cannot_tell: usize,
}

impl AddAssign for Score {
    fn add_assign(&mut self, other: Self) {
        self.links += other.links;
        self.wrong += other.wrong;
        self.false_alarms += other.false_alarms;
        self.cannot_tell += other.cannot_tell;
        for i in 0..2 {
            self.repairs[i] += other.repairs[i];
            self.broken[i] += other.broken[i];
        }
    }
}

impl Score {
    fn row(&self, name: &str) -> String {
        let [repaired, repairable] = self.repairs;
        let [reported, broken] = self.broken;
        format!(
            "| {name} | {} | {} | {repaired}/{repairable} | {reported}/{broken} | {} | {} |",
            self.links, self.wrong, self.false_alarms, self.cannot_tell
        )
    }
}

/// Every web origin of a case, served by its own local server.
struct Web {
    servers: Vec<(String, MockServer)>,
}

impl Web {
    /// Starts one server per origin found in the documents and the replies.
    async fn start(texts: &[&str], replies: &serde_json::Map<String, Value>) -> Result<Self, Fail> {
        let mut origins = BTreeSet::from([
            "https://github.com".to_owned(),
            "https://api.github.com".to_owned(),
        ]);
        let recorded = Value::Object(replies.clone()).to_string();
        for text in texts.iter().copied().chain([recorded.as_str()]) {
            origins.extend(origins_in(text).map(|r| text[r].to_owned()));
        }
        let mut servers = Vec::new();
        for origin in origins {
            servers.push((origin, MockServer::start().await));
        }
        let web = Self { servers };
        for (origin, server) in &web.servers {
            let mut pages = HashMap::new();
            for (address, reply) in replies {
                let first = origins_in(address).next().filter(|r| r.start == 0);
                if first.is_some_and(|r| address[r] == **origin) {
                    let url = Url::parse(address)?;
                    let path = url[url::Position::BeforePath..].to_owned();
                    pages.insert(path, web.reply(reply)?);
                }
            }
            Mock::given(any())
                .respond_with(move |request: &Request| {
                    // An address that was not recorded does not exist.
                    pages
                        .get(&request.url[url::Position::BeforePath..])
                        .cloned()
                        .unwrap_or_else(|| ResponseTemplate::new(404))
                })
                .mount(server)
                .await;
        }
        Ok(web)
    }

    fn reply(&self, reply: &Value) -> Result<ResponseTemplate, Fail> {
        known_keys(reply, &["status", "location", "body", "type"])?;
        let status = u16::try_from(reply["status"].as_u64().ok_or("a reply needs a status")?)?;
        let mut response = ResponseTemplate::new(status);
        if let Some(to) = reply["location"].as_str() {
            if to.starts_with("//") {
                return Err("write a location with its scheme".into());
            }
            response = response.insert_header("location", self.local(to));
        }
        let body = match &reply["body"] {
            Value::Null => String::new(),
            Value::String(text) => self.local(text),
            json => json.to_string(),
        };
        Ok(response.set_body_raw(body, reply["type"].as_str().unwrap_or("text/html")))
    }

    fn base(&self, origin: &str) -> Option<String> {
        let (_, server) = self.servers.iter().find(|(o, _)| o == origin)?;
        Some(server.uri())
    }

    /// The text with every origin replaced by the server that stands for it.
    fn local(&self, text: &str) -> String {
        let mut out = String::new();
        let mut done = 0;
        for range in origins_in(text) {
            out.push_str(&text[done..range.start]);
            let origin = &text[range.clone()];
            out.push_str(&self.base(origin).unwrap_or_else(|| origin.to_owned()));
            done = range.end;
        }
        out + &text[done..]
    }

    /// The text with the original addresses, for messages.
    fn original(&self, text: &str) -> String {
        self.servers.iter().fold(text.to_owned(), |t, (origin, s)| {
            t.replace(&s.uri(), origin)
        })
    }

    /// Refuses a case with an address that would leave this machine.
    fn assert_offline(&self, name: &str, text: &str) -> Result<(), Fail> {
        let links = if name.ends_with(".rst") {
            extract::rst(text)
        } else {
            extract::markdown(text)
        };
        for link in links {
            let web = ["http:", "https:"].iter().any(|scheme| {
                link.url
                    .get(..scheme.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
            });
            let ours = self.servers.iter().any(|(_, s)| {
                link.url
                    .strip_prefix(&s.uri())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
            });
            if web && !ours {
                return Err(format!("{name}: {} is not a recorded address", link.url).into());
            }
        }
        Ok(())
    }
}

/// Ranges of `http://host` and `https://host` in a text.
fn origins_in(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    text.match_indices("http").filter_map(move |(start, _)| {
        let rest = &text[start..];
        let host = rest
            .strip_prefix("https://")
            .or_else(|| rest.strip_prefix("http://"))?;
        let len = host
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '.')
            .unwrap_or(host.len());
        let len = host[..len].trim_end_matches('.').len();
        (len > 0).then(|| start..start + rest.len() - host.len() + len)
    })
}

fn known_keys(value: &Value, known: &[&str]) -> Result<(), Fail> {
    let object = value.as_object().ok_or("expected a JSON object")?;
    match object.keys().find(|k| !known.contains(&k.as_str())) {
        Some(key) => Err(format!("unknown key {key}").into()),
        None => Ok(()),
    }
}

/// All files below a folder, by relative path with `/` and without `.txt`.
/// The ending keeps link checkers from reading the examples as documentation.
fn texts(root: &Path) -> Result<BTreeMap<String, String>, Fail> {
    let mut found = BTreeMap::new();
    for file in names(root)? {
        let name = file
            .strip_suffix(".txt")
            .ok_or_else(|| format!("{file} must end in .txt"))?;
        found.insert(name.to_owned(), fs::read_to_string(root.join(&file))?);
    }
    Ok(found)
}

/// The relative paths, with `/`, of all files below a folder.
fn names(root: &Path) -> Result<Vec<String>, Fail> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(root)?.to_string_lossy();
                found.push(name.replace('\\', "/"));
            }
        }
    }
    Ok(found)
}

fn write_all(root: &Path, files: &BTreeMap<String, String>) -> Result<(), Fail> {
    for (name, text) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().ok_or("a file needs a folder")?)?;
        fs::write(path, text)?;
    }
    Ok(())
}

/// Reads one expected link and finds its bytes without the tool's help.
fn expected(link: &Value, docs: &BTreeMap<String, String>, web: &Web) -> Result<Expected, Fail> {
    known_keys(
        link,
        &[
            "file", "line", "url", "nth", "kind", "answer", "to", "works",
        ],
    )?;
    let field = |key: &str| {
        link[key]
            .as_str()
            .ok_or_else(|| format!("a link needs {key}"))
    };
    let (file, kind) = (field("file")?.to_owned(), field("kind")?.to_owned());
    if !KINDS.contains(&kind.as_str()) {
        return Err(format!("unknown kind {kind}").into());
    }
    let url = web.local(field("url")?);
    let line = usize::try_from(link["line"].as_u64().ok_or("a link needs a line")?)?;
    let text = docs.get(&file).ok_or_else(|| format!("no file {file}"))?;
    let mut lines = text.split_inclusive('\n');
    let before: usize = lines
        .by_ref()
        .take(line.checked_sub(1).ok_or("lines start at 1")?)
        .map(str::len)
        .sum();
    let on_line: Vec<usize> = lines
        .next()
        .ok_or_else(|| format!("{file} has no line {line}"))?
        .match_indices(&url)
        .map(|(at, _)| at)
        .collect();
    let nth = match (link["nth"].as_u64(), on_line.len()) {
        (Some(nth), _) => usize::try_from(nth)?
            .checked_sub(1)
            .ok_or("nth starts at 1")?,
        (None, 1) => 0,
        (None, n) => return Err(format!("{file}:{line}: {n} matches; set nth").into()),
    };
    let at = on_line
        .get(nth)
        .ok_or_else(|| format!("{file}:{line}: nth is too large"))?;
    let start = before + at;
    let answer = match field("answer")? {
        "fine" => Answer::Fine,
        "repair" => Answer::Repair(
            web.local(field("to")?),
            link["works"].as_bool().unwrap_or(false),
        ),
        "broken" => Answer::Broken,
        "unknown" => Answer::Unknown,
        other => return Err(format!("unknown answer {other}").into()),
    };
    if !matches!(answer, Answer::Repair(..)) && (!link["to"].is_null() || !link["works"].is_null())
    {
        return Err("only a repair has `to` and `works`".into());
    }
    Ok(Expected {
        file,
        kind,
        range: start..start + url.len(),
        answer,
    })
}

struct Outcome {
    held_out: bool,
    scores: Vec<(String, Score)>,
    /// What went wrong, one line each.
    notes: Vec<String>,
}

async fn score(folder: &Path) -> Result<Outcome, Fail> {
    let case: Value = serde_json::from_str(&fs::read_to_string(folder.join("expected.json"))?)?;
    known_keys(
        &case,
        &["about", "issues", "source", "held_out", "root", "links"],
    )?;
    case["about"].as_str().ok_or("a case needs `about`")?;
    if folder.parent().is_some_and(|p| p.ends_with("real")) {
        known_keys(&case["source"], &["pull_request", "commit", "licence"])?;
        for key in ["pull_request", "commit", "licence"] {
            case["source"][key]
                .as_str()
                .ok_or_else(|| format!("a real case needs source.{key}"))?;
        }
    }
    let replies = match fs::read_to_string(folder.join("web.json")) {
        Ok(text) => serde_json::from_str(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(e) => return Err(e.into()),
    };
    let docs = texts(&folder.join("docs"))?;
    let overlay = folder.join("before_write");
    let late = if overlay.is_dir() {
        texts(&overlay)?
    } else {
        BTreeMap::new()
    };
    let all: Vec<&str> = docs
        .values()
        .chain(late.values())
        .map(String::as_str)
        .collect();
    let web = Web::start(&all, &replies).await?;
    let localize = |files: BTreeMap<String, String>| -> BTreeMap<String, String> {
        files.into_iter().map(|(n, t)| (n, web.local(&t))).collect()
    };
    let (docs, late) = (localize(docs), localize(late));
    for (name, text) in docs.iter().filter(|(n, _)| is_document(n)) {
        web.assert_offline(name, text)?;
    }
    let links: Vec<Expected> = case["links"]
        .as_array()
        .ok_or("a case needs `links`")?
        .iter()
        .map(|link| expected(link, &docs, &web))
        .collect::<Result<_, _>>()?;

    let dir = tempfile::tempdir()?;
    write_all(dir.path(), &docs)?;
    let options = Options {
        allow_loopback_for_tests: true,
        backoff: Duration::from_millis(1),
        host_interval: Duration::ZERO,
        timeout: Duration::from_secs(5),
        github_web: Url::parse(&web.base("https://github.com").ok_or("no github.com")?)?,
        github_api: Url::parse(&web.base("https://api.github.com").ok_or("no GitHub API")?)?,
        ..Options::default()
    };
    // Only this folder is scanned, as with `provenfix fix docs`.
    let scanned = case["root"].as_str().unwrap_or("");
    let root = dir.path().join(scanned);
    let report = run(&root, options).await?;
    // The documents may change between the check and the write.
    write_all(dir.path(), &late)?;
    let written = fix::write(&root, &fix::changes(&report));
    // Only a document that changed in between is a reason not to write.
    if late.is_empty() {
        written.as_ref().map_err(|e| format!("write failed: {e}"))?;
    }
    let applied = written.is_ok();
    if let Some((file, why)) = report.skipped.first() {
        return Err(format!("{} was skipped: {why}", file.display()).into());
    }

    let mut scores: Vec<(String, Score)> = links
        .iter()
        .map(|link| {
            let repairable = matches!(link.answer, Answer::Repair(..));
            let broken = matches!(link.answer, Answer::Broken | Answer::Repair(_, false));
            let score = Score {
                links: 1,
                repairs: [0, usize::from(repairable)],
                broken: [0, usize::from(broken)],
                ..Score::default()
            };
            (link.kind.clone(), score)
        })
        .collect();
    let mut notes = Vec::new();
    let mut refused = BTreeSet::new();
    let mut edits: BTreeMap<String, Vec<(Range<usize>, String)>> = BTreeMap::new();
    for finding in &report.findings {
        let file = Path::new(scanned).join(&finding.file);
        let file = file.to_string_lossy().replace('\\', "/");
        let place = links
            .iter()
            .position(|l| l.file == file && l.range.start == finding.range.start);
        let slot = place.unwrap_or_else(|| {
            scores.push(("not a link".into(), Score::default()));
            scores.len() - 1
        });
        let score = &mut scores[slot].1;
        let link = place.map(|i| &links[i]);
        let at = format!("{file}:{} {}", finding.line, web.original(&finding.url));
        let reported = match &finding.verdict {
            Verdict::Fix { new, .. } => {
                // A repair that changes nothing is a report, not an edit.
                if applied && *new != docs[&file][finding.range.clone()] {
                    edits
                        .entry(file.clone())
                        .or_default()
                        .push((finding.range.clone(), new.clone()));
                    let right = link.is_some_and(|l| {
                        l.range == finding.range
                            && matches!(&l.answer, Answer::Repair(to, _) if to == new)
                    });
                    if right {
                        score.repairs[0] = 1;
                    } else {
                        score.wrong = 1;
                        notes.push(format!("wrong edit: {at} -> {}", web.original(new)));
                    }
                }
                true
            }
            Verdict::Broken(_) => true,
            Verdict::Unverified(_) | Verdict::Uncertain(_) | Verdict::Blocked(_) => {
                score.cannot_tell = 1;
                if matches!(finding.verdict, Verdict::Uncertain(_)) {
                    refused.insert(slot);
                }
                false
            }
            Verdict::Notice(_) | Verdict::Ok => false,
        };
        if reported {
            match link.map(|l| &l.answer) {
                Some(Answer::Broken | Answer::Repair(_, false)) => score.broken[0] = 1,
                Some(Answer::Repair(_, true)) if matches!(finding.verdict, Verdict::Fix { .. }) => {
                }
                // A wrong edit is counted once, as the worse of the two.
                _ if score.wrong == 0 => {
                    score.false_alarms = 1;
                    notes.push(format!("false alarm: {at}"));
                }
                _ => {}
            }
        }
    }

    // Nothing but the counted edits may differ on disk.
    let mut disk = docs.clone();
    disk.extend(late);
    if let Some(name) = names(dir.path())?.iter().find(|n| !disk.contains_key(*n)) {
        return Err(format!("{name} was created").into());
    }
    for (name, mut want) in disk {
        let mut done = edits.remove(&name).unwrap_or_default();
        done.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        for (range, new) in done {
            if want.get(range.clone()).is_some() {
                want.replace_range(range, &new);
            }
        }
        if fs::read(dir.path().join(&name))? != want.as_bytes() {
            let score = Score {
                wrong: 1,
                ..Score::default()
            };
            scores.push(("not a link".into(), score));
            notes.push(format!("wrong edit: {name} changed outside its links"));
        }
    }
    for (slot, (link, (_, score))) in links.iter().zip(&scores).enumerate() {
        let text = web.original(&docs[&link.file][link.range.clone()]);
        if refused.contains(&slot) && score.broken[1] + score.repairs[1] > 0 {
            notes.push(format!("refused on purpose: {} {text}", link.file));
        } else if score.broken[0] < score.broken[1] {
            notes.push(format!("missed broken link: {} {text}", link.file));
        } else if score.repairs[0] < score.repairs[1] && score.wrong == 0 {
            notes.push(format!("missed repair: {} {text}", link.file));
        }
    }
    Ok(Outcome {
        held_out: case["held_out"].as_bool().unwrap_or(false),
        scores,
        notes,
    })
}

fn is_document(name: &str) -> bool {
    [".md", ".mdx", ".markdown", ".rst"]
        .iter()
        .any(|e| name.ends_with(e))
}

async fn benchmark(gate: bool) -> Result<bool, Fail> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("benchmark");
    let mut folders: Vec<(&str, PathBuf)> = Vec::new();
    for group in ["synthetic", "real"] {
        let folder = root.join("cases").join(group);
        if folder.is_dir() {
            for entry in fs::read_dir(folder)? {
                folders.push((group, entry?.path()));
            }
        }
    }
    folders.sort();
    if folders.is_empty() {
        return Err("no cases found".into());
    }
    let mut total = Score::default();
    let mut groups: BTreeMap<String, Score> = BTreeMap::new();
    let mut kinds: BTreeMap<String, Score> = BTreeMap::new();
    let mut wrong: BTreeMap<String, usize> = BTreeMap::new();
    let mut alarms: BTreeMap<String, usize> = BTreeMap::new();
    // Most of the time goes into starting a client per case.
    let slots = Arc::new(Semaphore::new(4));
    let mut tasks = Vec::new();
    for (_, folder) in &folders {
        let (slots, folder) = (slots.clone(), folder.clone());
        tasks.push(tokio::spawn(async move {
            let _slot = slots.acquire().await?;
            score(&folder).await
        }));
    }
    for ((group, folder), task) in folders.iter().zip(tasks) {
        let name = folder.strip_prefix(root.join("cases"))?;
        let name = name.to_string_lossy().replace('\\', "/");
        let outcome = task.await?.map_err(|e| format!("{name}: {e}"))?;
        let group = if outcome.held_out {
            format!("{group}, held out")
        } else {
            (*group).to_owned()
        };
        for (kind, score) in outcome.scores {
            total += score;
            *groups.entry(group.clone()).or_default() += score;
            *kinds.entry(kind).or_default() += score;
            for (list, count) in [(&mut wrong, score.wrong), (&mut alarms, score.false_alarms)] {
                if count > 0 {
                    *list.entry(name.clone()).or_default() += count;
                }
            }
        }
        // Held-out cases must not guide new rules, so only their score shows.
        if !outcome.held_out && !outcome.notes.is_empty() {
            println!("{name}");
            for note in outcome.notes {
                println!("  {note}");
            }
        }
    }

    println!("\n{} cases\n", folders.len());
    println!(
        "| Group | Links | Wrong edits | Repairs found | Broken links found | False alarms | Cannot tell |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|");
    println!("{}", total.row("**All**"));
    for (name, score) in groups.iter().chain(&kinds) {
        println!("{}", score.row(name));
    }

    if gate {
        println!("\nCases with a wrong edit: {}", wrong.len());
        println!("Cases with a false alarm: {}", alarms.len());
        if !wrong.is_empty() || !alarms.is_empty() {
            return Ok(false);
        }
        // A clean run must still match both lists, so neither can have stale entries.
    }
    let mut same = true;
    for (file, what, found) in [
        ("known-wrong.txt", "WRONG EDIT", &wrong),
        ("known-false-alarms.txt", "FALSE ALARM", &alarms),
    ] {
        let mut known = BTreeMap::new();
        for line in fs::read_to_string(root.join(file))?.lines() {
            if !line.is_empty() && !line.starts_with('#') {
                let (name, count) = line
                    .split_once(' ')
                    .ok_or_else(|| format!("{file} needs a count"))?;
                known.insert(name.to_owned(), count.trim().parse()?);
            }
        }
        let names: BTreeSet<&String> = found.keys().chain(known.keys()).collect();
        for name in names {
            let count = |list: &BTreeMap<String, usize>| list.get(name).copied().unwrap_or(0);
            let (now, listed) = (count(found), count(&known));
            if now > listed {
                println!("\nNEW {what}: {name} has {now}, {file} says {listed}");
            } else if now < listed {
                println!("\nFEWER, update {file}: {name} {now}");
            }
        }
        same &= *found == known;
    }
    Ok(same)
}

#[tokio::main]
async fn main() -> ExitCode {
    match benchmark(std::env::args().any(|a| a == "--gate")).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("benchmark: {error}");
            ExitCode::from(2)
        }
    }
}
