//! Reads T3 Code's local database (read-only): the threads that aren't settled, and the project each is about.
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};

/// A folder holding one of these is a project of its own...
const MARKERS: &[&str] = &[
    ".git", "package.json", "pyproject.toml", "requirements.txt", "cargo.toml", "go.mod", "index.html",
    "*.sln", "*.csproj", "*.uproject",
];
/// ...and inside a folder of projects, these are enough to tell that it is one.
const WEAK_MARKERS: &[&str] = &["readme.md", "agents.md", "claude.md", "build.bat"];
const NOT_PROJECTS: &[&str] = &[
    "src", "assets", "docs", "dist", "build", "public", "node_modules", "test", "tests", "scripts", "tools",
    "lib", "bin", "out", "target", "vendor",
];
/// How long project folders and guesses are remembered.
const REMEMBER: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Needs,
    Working,
    Waiting,
    Failed,
    Stopped,
    Done,
    Idle,
}

impl State {
    /// Listed under Working, like T3 Code's own sidebar.
    pub fn busy(self) -> bool {
        matches!(self, State::Working | State::Waiting)
    }
}

pub struct Thread {
    pub id: String,
    pub project: String,
    pub title: String,
    pub state: State,
    /// Milliseconds since 1970.
    pub since: Option<i64>,
    pub detail: String,
    pub helpers: i64,
    pub helpers_done: i64,
}

pub enum Load {
    Threads(Vec<Thread>),
    NotInstalled,
    NotRunning,
    Unreadable,
}

struct Project {
    name: String,
    /// Lower-case folder name, its parent's, and the whole path with forward slashes.
    key: String,
    parent: String,
    path: String,
    in_holder: bool,
}

#[derive(Default)]
struct Cache {
    scanned: Option<Instant>,
    projects: Vec<Project>,
    guesses: HashMap<String, (Instant, Option<String>)>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default()
}

pub fn thread_link(id: &str) -> Option<String> {
    let environment = std::fs::read_to_string(t3_home().join("userdata/environment-id")).ok()?;
    let environment = environment.trim();
    for part in [environment, id] {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
            return None;
        }
    }
    Some(format!("t3code://threads/{environment}/{id}"))
}

fn t3_home() -> PathBuf {
    match std::env::var_os("T3CODE_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => home().join(".t3"),
    }
}

/// "2026-01-31T12:34:56.789Z" as milliseconds since 1970.
fn when(text: &str) -> Option<i64> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let seconds = number(11, 13)? * 3600 + number(14, 16)? * 60 + number(17, 19)?;
    // days since 1970, counting years from March so leap days come last
    let y = if month <= 2 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + day_of_year - 719_468;
    Some((days * 86_400 + seconds) * 1000 + number(20, 23).unwrap_or(0))
}

fn when_in(json: &Value, key: &str) -> Option<i64> {
    json[key].as_str().and_then(when)
}

/// Lower case, forward slashes, no slash at the end: paths that compare properly.
fn normal(path: &str) -> String {
    slashes(path).trim_end_matches('/').to_string()
}

fn slashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\\' || c == '/' {
            if !out.ends_with('/') {
                out.push('/');
            }
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn is_under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// How often a phrase appears as whole words.
fn count(text: &str, phrase: &str) -> usize {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    text.match_indices(phrase)
        .filter(|(at, _)| {
            !text[..*at].chars().next_back().is_some_and(word)
                && !text[at + phrase.len()..].chars().next().is_some_and(word)
        })
        .count()
}

/// T3 Code writes down its server's process and port while it is open.
fn is_running() -> bool {
    let Ok(text) = std::fs::read_to_string(t3_home().join("userdata").join("server-runtime.json")) else {
        return false;
    };
    let Ok(info) = serde_json::from_str::<Value>(&text) else { return false };
    if let Some(pid) = info["pid"].as_u64() {
        let alive = unsafe {
            match OpenProcess(PROCESS_SYNCHRONIZE, false, pid as u32) {
                Ok(process) => {
                    let running = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
                    let _ = CloseHandle(process);
                    running
                }
                Err(error) => error.code() == E_ACCESSDENIED, // running as administrator
            }
        };
        if !alive {
            return false;
        }
    }
    let Some(port) = info["port"].as_u64() else { return false };
    let host = info["host"].as_str().and_then(|h| h.parse::<IpAddr>().ok()).filter(|ip| !ip.is_unspecified());
    let address = SocketAddr::new(host.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)), port as u16);
    TcpStream::connect_timeout(&address, Duration::from_millis(700)).is_ok()
}

fn file_names(folder: &Path) -> Vec<String> {
    std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect())
        .unwrap_or_default()
}

fn has(names: &[String], markers: &[&str]) -> bool {
    markers.iter().any(|m| match m.strip_prefix('*') {
        Some(ending) => names.iter().any(|n| n.ends_with(ending)),
        None => names.iter().any(|n| n == m),
    })
}

fn project(name: String, path: &Path, in_holder: bool) -> Option<Project> {
    let lower = |p: Option<&std::ffi::OsStr>| p.map(|n| n.to_string_lossy().to_lowercase());
    Some(Project {
        name,
        key: lower(path.file_name())?,
        parent: lower(path.parent().and_then(|p| p.file_name())).unwrap_or_default(),
        path: normal(&path.to_string_lossy()),
        in_holder,
    })
}

/// Every project on this PC, learnt from the folders added to T3 Code.
///
/// Usually each T3 project is one project. A folder that only holds others (say "Games") stands for
/// each folder inside it instead.
fn find_projects(db: &Connection) -> rusqlite::Result<Vec<Project>> {
    let mut query = db.prepare("select title, workspace_root from projection_projects where deleted_at is null")?;
    let added: Vec<(String, PathBuf)> = query
        .query_map([], |r| Ok((r.get::<_, String>(0)?, PathBuf::from(r.get::<_, String>(1)?))))?
        .collect::<rusqlite::Result<_>>()?;
    let roots: Vec<String> = added.iter().map(|(_, root)| normal(&root.to_string_lossy())).collect();
    let (home, t3) = (normal(&home().to_string_lossy()), normal(&t3_home().to_string_lossy()));

    let mut own = Vec::new();
    let mut inside = Vec::new();
    let mut holders = HashSet::new();
    for ((title, root), path) in added.into_iter().zip(&roots) {
        // the home folder, a whole drive and T3's own scratch folders aren't projects
        if *path == home || is_under(path, &t3) || root.parent().is_none() || !root.is_dir() {
            continue;
        }
        let names = file_names(&root);
        let marked = has(&names, MARKERS);
        let folders: Vec<PathBuf> = if marked {
            Vec::new()
        } else {
            std::fs::read_dir(&root)
                .map(|entries| entries.flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect())
                .unwrap_or_default()
        };
        let folders: Vec<PathBuf> = folders
            .into_iter()
            .filter(|f| {
                let name = f.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                !name.starts_with(['_', '.']) && !NOT_PROJECTS.contains(&name.as_str())
            })
            .collect();
        let holds_projects = folders.iter().any(|f| {
            let names = file_names(f);
            has(&names, MARKERS) || has(&names, WEAK_MARKERS)
        });
        if holds_projects {
            holders.insert(path.clone());
            for folder in folders {
                let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
                inside.extend(project(name, &folder, true));
            }
        } else if marked || !roots.iter().any(|other| other != path && is_under(other, path)) {
            // (a bare folder with other T3 projects somewhere below it is not one itself)
            own.extend(project(title, &root, false));
        }
    }
    let mut seen = HashSet::new();
    let mut projects: Vec<Project> = own
        .into_iter()
        .chain(inside)
        .filter(|p| !holders.contains(&p.path) && seen.insert(p.key.clone()))
        .collect();
    projects.sort_by_key(|p| std::cmp::Reverse(p.key.len())); // "Shop V2" is tried before "Shop"
    Ok(projects)
}

fn mentioned(text: &str, projects: &[Project]) -> Option<String> {
    let text = text.to_lowercase();
    projects.iter().find(|p| count(&text, &p.key) > 0).map(|p| p.name.clone())
}

/// Which project a thread is about: its folder, then its title, then the files it touches.
fn guess_project(
    db: &Connection, thread: &str, title: &str, workspace: &str, projects: &[Project],
) -> rusqlite::Result<Option<String>> {
    let folder = normal(workspace);
    let home = projects.iter().find(|p| p.path == folder || (p.in_holder && is_under(&folder, &p.path)));
    if let Some(p) = home {
        return Ok(Some(p.name.clone()));
    }
    if let Some(name) = mentioned(title, projects) {
        return Ok(Some(name));
    }
    let mut counts = vec![0; projects.len()];
    let mut query = db.prepare(
        "select type, substr(payload_json, 1, 6000) from orchestration_v2_projection_turn_items
         where thread_id = ? and type in ('file_change', 'command_execution', 'dynamic_tool')
         order by ordinal desc limit 150",
    )?;
    let mut rows = query.query([thread])?;
    while let Some(row) = rows.next()? {
        // edits say far more about what is being worked on than things merely read
        let weight = if row.get_ref(0)?.as_str()? == "file_change" { 5 } else { 1 };
        let text = slashes(row.get_ref(1)?.as_str()?);
        for (p, total) in projects.iter().zip(&mut counts) {
            // "parent/folder" also matches the full path; "../folder" is how neighbours refer to it
            let found = count(&text, &format!("{}/{}", p.parent, p.key)) + count(&text, &format!("../{}", p.key));
            *total += weight * found;
        }
    }
    if let Some((best, total)) = counts.iter().enumerate().max_by_key(|(_, total)| **total) {
        if *total > 0 {
            return Ok(Some(projects[best].name.clone()));
        }
    }
    let first: Option<String> = db
        .query_row(
            "select payload_json from orchestration_v2_projection_turn_items
             where thread_id = ? and type = 'user_message' order by ordinal limit 1",
            [thread],
            |r| r.get(0),
        )
        .optional()?;
    let message = first.and_then(|json| serde_json::from_str::<Value>(&json).ok());
    Ok(message.and_then(|m| {
        let text: String = m["text"].as_str().unwrap_or_default().chars().take(2000).collect();
        mentioned(&text, projects)
    }))
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Drops the "cd somewhere" in front of a command, which says nothing.
fn without_cd(command: &str) -> &str {
    let text = command.trim_start();
    let Some(rest) = text.strip_prefix("cd ").map(str::trim_start) else { return text };
    let end = match rest.chars().next() {
        Some(quote @ ('"' | '\'')) => rest[1..].find(quote).map(|i| i + 2),
        _ => rest.find([' ', ';', '\n']),
    };
    end.map_or("", |i| rest[i..].trim_start_matches([' ', ';', '&', '\r', '\n']))
}

/// One line about the latest step of a run.
fn doing(db: &Connection, run: &str) -> rusqlite::Result<String> {
    let row: Option<(String, String)> = db
        .query_row(
            "select type, payload_json from orchestration_v2_projection_turn_items
             where run_id = ? order by ordinal desc limit 1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((kind, json)) = row else { return Ok("Starting".into()) };
    let item: Value = serde_json::from_str(&json).unwrap_or_default();
    let title = item["title"].as_str().filter(|t| !t.is_empty());
    Ok(match kind.as_str() {
        "assistant_message" => {
            let line = item["text"].as_str().unwrap_or_default().trim().lines().next().unwrap_or_default();
            if line.is_empty() { "Writing a reply".into() } else { line.into() }
        }
        "file_change" => format!("Editing {}", file_name(item["fileName"].as_str().unwrap_or("a file"))),
        "command_execution" => match (title, without_cd(item["input"].as_str().unwrap_or_default())) {
            (Some(title), _) => title.into(),
            (None, "") => "Running a command".into(),
            (None, command) => format!("Running {command}"),
        },
        "dynamic_tool" => {
            let tool = item["toolName"].as_str().unwrap_or("a tool");
            let tool = tool.rsplit("__").next().unwrap_or(tool);
            let tool = tool.rsplit('.').next().unwrap_or(tool);
            let input = &item["input"];
            match (input["file_path"].as_str().or(input["path"].as_str()), title) {
                (Some(path), _) if tool == "Read" => format!("Reading {}", file_name(path)),
                (Some(path), _) => format!("{tool} {}", file_name(path)),
                (None, Some(title)) => title.into(),
                (None, None) => format!("Using {}", tool.replace('_', " ")),
            }
        }
        "reasoning" => "Thinking".into(),
        "web_search" => "Searching the web".into(),
        "subagent" => "Waiting on a helper".into(),
        "compaction" => "Tidying its memory".into(),
        "user_message" => "Reading your message".into(),
        _ => "Working".into(),
    })
}

/// What a thread is up to, since when, and a line about it.
fn state_of(db: &Connection, thread: &str, info: &Value) -> rusqlite::Result<(State, Option<i64>, String)> {
    let run: Option<(String, String, Option<String>, Option<String>)> = db
        .query_row(
            // a message queued then cancelled never ran, so it says nothing about the thread
            "select run_id, status, requested_at, completed_at from orchestration_v2_projection_runs
             where thread_id = ?
               and not (status = 'cancelled' and json_extract(payload_json, '$.startedAt') is null)
             order by status in ('preparing', 'starting', 'running', 'waiting') desc,
                      status = 'queued' desc, ordinal desc
             limit 1",
            [thread],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((run, status, requested, completed)) = run else {
        return Ok((State::Idle, when_in(info, "updatedAt"), "Not started".into()));
    };
    let requested = requested.as_deref().and_then(when);
    let ended = completed.as_deref().and_then(when).or(requested);
    let asking = db
        .prepare("select 1 from orchestration_v2_projection_runtime_requests where thread_id = ? and status = 'pending'")?
        .exists([thread])?;
    if asking {
        return Ok((State::Needs, requested, "Waiting for your answer".into()));
    }
    if matches!(status.as_str(), "preparing" | "starting" | "queued" | "running" | "waiting") {
        return Ok((State::Working, requested, doing(db, &run)?));
    }
    let background = db
        .prepare(
            "select 1 from orchestration_v2_projection_turn_items where thread_id = ? and run_id = ?
             and type in ('command_execution', 'dynamic_tool', 'subagent')
             and status in ('pending', 'running', 'waiting')",
        )?
        .exists([thread, &run])?;
    if background {
        return Ok((State::Waiting, requested, "Waiting on a background task".into()));
    }
    Ok(match status.as_str() {
        "failed" => (State::Failed, ended, "Stopped with an error".into()),
        "interrupted" | "cancelled" => (State::Stopped, ended, "Stopped before finishing".into()),
        _ => {
            let unread = when_in(info, "lastVisitedAt").zip(ended).is_some_and(|(seen, ended)| seen < ended);
            (State::Done, ended, if unread { "Finished, not read yet" } else { "Finished" }.into())
        }
    })
}

/// Every open thread (not settled, archived or snoozed).
fn read(file: &Path) -> rusqlite::Result<Vec<Thread>> {
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.busy_timeout(Duration::from_secs(2))?;

    let mut lock = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = lock.get_or_insert_with(Cache::default);
    if cache.scanned.is_none_or(|at| at.elapsed() > REMEMBER) {
        cache.projects = find_projects(&db)?;
        cache.scanned = Some(Instant::now());
        cache.guesses.retain(|_, (at, _)| at.elapsed() < REMEMBER);
    }

    let scratch = normal(&t3_home().join("scratch").to_string_lossy());
    let mut threads = Vec::new();
    let mut query = db.prepare(
        "select t.thread_id, t.title, t.payload_json, p.title, p.workspace_root
         from orchestration_v2_projection_threads t left join projection_projects p using (project_id)
         where t.deleted_at is null and t.archived_at is null",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let info: Value = serde_json::from_str(row.get_ref(2)?.as_str()?).unwrap_or_default();
        // helpers are counted on the thread that started them
        if info["lineage"]["relationshipToParent"] == "subagent"
            || info["settledOverride"] == "settled"
            || when_in(&info, "snoozedUntil").is_some_and(|until| until > now())
        {
            continue;
        }
        let title: String = row.get(1)?;
        let workspace = row.get::<_, Option<String>>(4)?.unwrap_or_default();
        let (state, since, detail) = state_of(&db, &id, &info)?;

        let known = cache.guesses.get(&id).filter(|(at, _)| at.elapsed() < REMEMBER).map(|(_, name)| name.clone());
        let guess = match known {
            Some(name) => name,
            None => {
                let name = guess_project(&db, &id, &title, &workspace, &cache.projects)?;
                cache.guesses.insert(id.clone(), (Instant::now(), name.clone()));
                name
            }
        };
        let project = guess
            .or(row.get::<_, Option<String>>(3)?.filter(|_| !is_under(&normal(&workspace), &scratch)))
            .unwrap_or_else(|| "Quick chats".into());

        let (helpers, unfinished): (i64, i64) = db.query_row(
            "select count(*), coalesce(sum(status in ('pending', 'running', 'waiting')), 0)
             from orchestration_v2_projection_subagents where thread_id = ?",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        threads.push(Thread { id, project, title, state, since, detail, helpers, helpers_done: helpers - unfinished });
    }
    Ok(threads)
}

pub fn sort_threads(threads: &mut [Thread], display: crate::settings::Display) {
    let recent = now() - 60 * 60 * 1000;
    threads.sort_by_key(|t| {
        let priority = !display.chronological && t.state == State::Done && t.since.is_some_and(|end| end >= recent);
        let time = if display.longest_first && t.state.busy() { t.since.map(i64::saturating_neg) } else { t.since };
        (t.state.busy() == display.bottom, !priority, std::cmp::Reverse(time))
    });
}

pub fn load() -> Load {
    let file = t3_home().join("userdata").join("statev2.sqlite");
    if !t3_home().join("userdata").is_dir() {
        Load::NotInstalled
    } else if !is_running() {
        Load::NotRunning
    } else {
        read(&file).map_or(Load::Unreadable, Load::Threads)
    }
}

/// Made-up threads for `--demo` and the README picture, so no real ones are ever shown.
pub fn demo() -> Load {
    let thread = |project: &str, title: &str, state, minutes: i64, detail: &str, helpers, helpers_done| Thread {
        id: String::new(),
        project: project.into(),
        title: title.into(),
        state,
        since: Some(now() - minutes * 60_000),
        detail: detail.into(),
        helpers,
        helpers_done,
    };
    Load::Threads(vec![
        thread("Recipe Box", "Choose a colour theme", State::Needs, 3, "Waiting for your answer", 0, 0),
        thread("Weather Widget", "Add a five day forecast", State::Done, 12, "Finished, not read yet", 3, 3),
        thread("Todo App", "Fix the date picker", State::Failed, 47, "Stopped with an error", 0, 0),
        thread("Garden Planner", "Draw the planting calendar", State::Idle, 90, "Not started", 0, 0),
        thread("Space Miner", "Make asteroids explode", State::Working, 4, "Editing asteroid.ts", 2, 1),
        thread("Recipe Box", "Import recipes from a file", State::Working, 11, "Running the tests", 0, 0),
        thread("Todo App", "Sync between devices", State::Waiting, 6, "Waiting on a background task", 0, 0),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_times() {
        assert_eq!(when("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(when("2024-02-29T12:00:00.500Z"), Some(1_709_208_000_500));
        assert_eq!(when("2026-01-01T00:00:00Z"), Some(1_767_225_600_000));
        assert_eq!(when("nonsense"), None);
    }

    #[test]
    fn finds_projects_in_text() {
        let make = |name: &str| project(name.into(), Path::new(&format!("C:\\Code\\Games\\{name}")), true).unwrap();
        let projects = [make("Shop V2"), make("Shop")];
        assert_eq!(mentioned("fix the shop v2 menu", &projects).as_deref(), Some("Shop V2"));
        assert_eq!(mentioned("Shop: new icons", &projects).as_deref(), Some("Shop"));
        assert_eq!(mentioned("workshop shop-backup", &projects), None);
        assert_eq!(count(&slashes(r"cd C:\\Code\\Games\\Shop && ls /c/code/games/shop/x"), "games/shop"), 2);
        assert!(is_under("c:/a/b", "c:/a") && !is_under("c:/ab", "c:/a"));
    }

    #[test]
    fn tidies_commands() {
        assert_eq!(without_cd("cd \"/c/My App\" && npm test"), "npm test");
        assert_eq!(without_cd("cd app; ls"), "ls");
        assert_eq!(without_cd("cargo build"), "cargo build");
        assert_eq!(without_cd("cd app"), "");
    }

    /// Prints this PC's own threads: cargo test -- --ignored --nocapture
    #[test]
    #[ignore]
    fn print_mine() {
        let start = Instant::now();
        let Load::Threads(threads) = load() else { panic!("T3 Code is not running, or can't be read") };
        for t in &threads {
            println!("{:8} {:20} {:44} {:.50}", format!("{:?}", t.state), t.project, t.title, t.detail);
        }
        let first = start.elapsed();
        load();
        println!("first read {first:?}, then {:?}", start.elapsed() - first);
    }
}
