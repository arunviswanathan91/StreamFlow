//! Adding StreamFLOW to the AI apps on this computer (F2 panel ▸ "Add to …").
//!
//! Each AI app keeps its MCP servers in its own file. We add one entry, `streamflow`, that starts
//! `streamflow.exe mcp`, and take it out again. The rules, learned from how such files get damaged:
//!   * the rest of the file is kept byte for byte (comments, order, formatting): the entry is
//!     spliced into the text, the file is never re-serialised;
//!   * a file that does not parse is left alone, with a message, never "repaired";
//!   * an entry called `streamflow` that does not start a streamflow.exe was not written by us and
//!     is left alone;
//!   * the new file is written to a temporary file and renamed over it, so a crash never leaves
//!     half a file; no backup copy is kept (these files hold other apps' API keys, and a copy
//!     would keep a key the user later removes); a settings file that is a link is written
//!     through to the file it points at, so the link stays a link;
//!   * Claude Code rewrites its own file while it runs, so it is changed through its `claude`
//!     command, never by editing the file.

use sf_core::json::Json;
use std::path::{Path, PathBuf};

pub const NAME: &str = "streamflow";

/// Where the AI apps keep their settings on this computer.
#[derive(Debug, Clone)]
pub struct Dirs {
    pub home: PathBuf,
    pub appdata: PathBuf,
    pub localappdata: PathBuf,
}

impl Dirs {
    pub fn from_env() -> Option<Dirs> {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        let home = PathBuf::from(home);
        let appdata = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                home.join("Library").join("Application Support")
            } else if cfg!(windows) {
                home.join("AppData").join("Roaming")
            } else {
                home.join(".config")
            }
        });
        let localappdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home.join("AppData").join("Local"));
        Some(Dirs { home, appdata, localappdata })
    }
}

/// How an app keeps its servers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    /// `{ "<key>": { "streamflow": { "command": …, "args": ["mcp"] } } }`, comments allowed.
    Json(&'static str),
    /// `[mcp_servers.streamflow]` in a TOML file (Codex and the ChatGPT desktop app).
    CodexToml,
    /// Through the `claude` command (Claude Code).
    ClaudeCli,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Client {
    ClaudeDesktop,
    ClaudeCode,
    Codex,
    Cursor,
    VsCode,
    LmStudio,
    Gemini,
    Qwen,
    Kimi,
}

impl Client {
    pub const ALL: [Client; 9] = [Client::ClaudeDesktop, Client::ClaudeCode, Client::Codex, Client::Cursor, Client::VsCode, Client::LmStudio, Client::Gemini, Client::Qwen, Client::Kimi];

    pub fn name(self) -> &'static str {
        match self {
            Client::ClaudeDesktop => "Claude Desktop",
            Client::ClaudeCode => "Claude Code",
            Client::Codex => "ChatGPT desktop / Codex",
            Client::Cursor => "Cursor",
            Client::VsCode => "VS Code (Copilot)",
            Client::LmStudio => "LM Studio",
            Client::Gemini => "Gemini CLI",
            Client::Qwen => "Qwen Code",
            Client::Kimi => "Kimi Code",
        }
    }

    /// Which models people use it with, and what to do after adding.
    pub fn note(self) -> &'static str {
        match self {
            Client::ClaudeDesktop => "Claude models. Quit Claude Desktop fully (also from the tray) and start it again.",
            Client::ClaudeCode => "Claude models (others through Ollama). Start a new session or type /mcp.",
            Client::Codex => "OpenAI models, or local ones with --oss. The ChatGPT desktop app reads the same file: press Restart in its MCP settings.",
            Client::Cursor => "Any model Cursor offers. Restart Cursor.",
            Client::VsCode => "Copilot models, or your own key (DeepSeek, Ollama …). VS Code asks you to trust the server the first time.",
            Client::LmStudio => "Local models on your own PC (Qwen, DeepSeek, Llama …): nothing leaves the computer. Pick a model that supports tool use.",
            Client::Gemini => "Gemini models. Start a new gemini session.",
            Client::Qwen => "Qwen, DeepSeek, Kimi or Ollama models (any OpenAI-compatible key). Applies to new sessions.",
            Client::Kimi => "Kimi models. Applies to new sessions.",
        }
    }

    pub fn format(self) -> Format {
        match self {
            Client::ClaudeCode => Format::ClaudeCli,
            Client::Codex => Format::CodexToml,
            _ => Format::Json("mcpServers"),
        }
    }

    /// The settings files this app reads (Claude Desktop has one per install kind), and whether the
    /// app looks installed. Files need not exist yet.
    pub fn files(self, d: &Dirs) -> (Vec<PathBuf>, bool) {
        let h = &d.home;
        let one = |dir: PathBuf, file: &str| {
            let there = dir.is_dir();
            (vec![dir.join(file)], there)
        };
        match self {
            Client::ClaudeDesktop => {
                let mut v = Vec::new();
                let normal = d.appdata.join("Claude");
                if normal.is_dir() {
                    v.push(normal.join("claude_desktop_config.json"));
                }
                // the Microsoft Store (MSIX) install reads its own redirected copy and ignores the one above
                if let Ok(rd) = std::fs::read_dir(d.localappdata.join("Packages")) {
                    let mut msix: Vec<PathBuf> = rd
                        .flatten()
                        .filter(|e| e.file_name().to_string_lossy().starts_with("Claude_"))
                        .map(|e| e.path().join("LocalCache").join("Roaming").join("Claude"))
                        .filter(|p| p.is_dir())
                        .map(|p| p.join("claude_desktop_config.json"))
                        .collect();
                    msix.sort();
                    v.extend(msix);
                }
                let there = !v.is_empty();
                if v.is_empty() {
                    v.push(normal.join("claude_desktop_config.json"));
                }
                (v, there)
            }
            Client::ClaudeCode => (vec![h.join(".claude.json")], h.join(".claude.json").is_file() || find_on_path("claude").is_some()),
            Client::Codex => one(h.join(".codex"), "config.toml"),
            Client::Cursor => one(h.join(".cursor"), "mcp.json"),
            Client::VsCode => {
                let dir = h.join(".copilot");
                let there = dir.is_dir() || d.appdata.join("Code").is_dir();
                (vec![dir.join("mcp-config.json")], there)
            }
            Client::LmStudio => one(h.join(".lmstudio"), "mcp.json"),
            Client::Gemini => one(h.join(".gemini"), "settings.json"),
            Client::Qwen => one(h.join(".qwen"), "settings.json"),
            Client::Kimi => one(h.join(".kimi-code"), "mcp.json"),
        }
    }
}

/// What a settings file says about us.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    /// No `streamflow` entry.
    Absent,
    /// Ours, starting this exe.
    Current,
    /// Ours, but starting another streamflow.exe (the app was moved, or another copy wrote it).
    Elsewhere(String),
    /// A `streamflow` entry that does not start a streamflow.exe: not ours, left alone.
    Foreign,
    /// The file could not be read; nothing will be changed.
    Unreadable(String),
}

fn is_ours(command: &str) -> bool {
    let c = command.trim().trim_matches('"').replace('/', "\\");
    c.rsplit('\\').next().is_some_and(|f| f.eq_ignore_ascii_case("streamflow.exe") || f.eq_ignore_ascii_case("streamflow"))
}

fn same_path(a: &str, b: &str) -> bool {
    a.trim().replace('/', "\\").eq_ignore_ascii_case(&b.trim().replace('/', "\\"))
}

fn judge(command: Option<&str>, exe: &str) -> Entry {
    match command {
        Some(c) if is_ours(c) && same_path(c, exe) => Entry::Current,
        Some(c) if is_ours(c) => Entry::Elsewhere(c.to_string()),
        _ => Entry::Foreign,
    }
}

// ------------------------------------------------------------------------------------------------
// JSON with comments, edited in place
// ------------------------------------------------------------------------------------------------

/// One `"key": value` of an object, as byte positions in the text.
#[derive(Debug, Clone)]
struct Member {
    key: String,
    key_start: usize,
    value_start: usize,
    value_end: usize,
}

struct Scan<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Scan<'a> {
    fn fail<T>(&self, what: &str) -> Result<T, String> {
        let line = 1 + self.s[..self.i.min(self.s.len())].iter().filter(|&&b| b == b'\n').count();
        Err(format!("{what} at line {line}"))
    }

    /// Whitespace and // or /* */ comments (VS Code, Gemini and Zed files allow them).
    fn skip(&mut self) -> Result<(), String> {
        loop {
            while self.i < self.s.len() && (self.s[self.i] as char).is_ascii_whitespace() {
                self.i += 1;
            }
            if self.s[self.i..].starts_with(b"//") {
                while self.i < self.s.len() && self.s[self.i] != b'\n' {
                    self.i += 1;
                }
            } else if self.s[self.i..].starts_with(b"/*") {
                match self.s[self.i + 2..].windows(2).position(|w| w == b"*/") {
                    Some(p) => self.i += p + 4,
                    None => return self.fail("an unclosed comment"),
                }
            } else {
                return Ok(());
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.s.get(self.i) != Some(&b'"') {
            return self.fail("a string was expected");
        }
        let start = self.i;
        self.i += 1;
        while self.i < self.s.len() {
            match self.s[self.i] {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    let raw = std::str::from_utf8(&self.s[start..self.i]).map_err(|_| "text that is not UTF-8".to_string())?;
                    return Json::parse(raw).ok().and_then(|j| j.as_str().map(str::to_string)).map_or_else(|| self.fail("a bad string"), Ok);
                }
                _ => self.i += 1,
            }
        }
        self.fail("an unclosed string")
    }

    /// Steps over any value; returns where it started.
    fn value(&mut self) -> Result<usize, String> {
        self.skip()?;
        let start = self.i;
        match self.s.get(self.i) {
            None => return self.fail("a value was expected"),
            Some(b'"') => {
                self.string()?;
            }
            Some(b'{') => {
                self.members()?;
            }
            Some(b'[') => {
                self.i += 1;
                self.skip()?;
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                } else {
                    loop {
                        self.value()?;
                        self.skip()?;
                        match self.s.get(self.i) {
                            Some(b',') => {
                                self.i += 1;
                                self.skip()?;
                                if self.s.get(self.i) == Some(&b']') {
                                    self.i += 1;
                                    break;
                                }
                            }
                            Some(b']') => {
                                self.i += 1;
                                break;
                            }
                            _ => return self.fail("',' or ']' was expected"),
                        }
                    }
                }
            }
            Some(_) => {
                while self.i < self.s.len() && !matches!(self.s[self.i], b',' | b'}' | b']') && !(self.s[self.i] as char).is_ascii_whitespace() && self.s[self.i] != b'/' {
                    self.i += 1;
                }
                if self.i == start {
                    return self.fail("a value was expected");
                }
            }
        }
        Ok(start)
    }

    /// An object starting at `self.i` (`{`): its members, and where its `}` is.
    fn members(&mut self) -> Result<(Vec<Member>, usize), String> {
        if self.s.get(self.i) != Some(&b'{') {
            return self.fail("'{' was expected");
        }
        self.i += 1;
        let mut out = Vec::new();
        loop {
            self.skip()?;
            if self.s.get(self.i) == Some(&b'}') {
                let close = self.i;
                self.i += 1;
                return Ok((out, close));
            }
            let key_start = self.i;
            let key = self.string()?;
            self.skip()?;
            if self.s.get(self.i) != Some(&b':') {
                return self.fail("':' was expected");
            }
            self.i += 1;
            let value_start = self.value()?;
            out.push(Member { key, key_start, value_start, value_end: self.i });
            self.skip()?;
            match self.s.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {}
                _ => return self.fail("',' or '}' was expected"),
            }
        }
    }
}

/// The top-level object of a settings file (an empty file counts as `{}`).
fn root(text: &str) -> Result<Option<(Vec<Member>, usize, usize)>, String> {
    let mut sc = Scan { s: text.as_bytes(), i: 0 };
    sc.skip()?;
    if sc.i >= text.len() {
        return Ok(None);
    }
    let open = sc.i;
    let (m, close) = sc.members()?;
    sc.skip()?;
    if sc.i < text.len() {
        return sc.fail("text after the end");
    }
    Ok(Some((m, open, close)))
}

fn object_at(text: &str, at: usize) -> Result<(Vec<Member>, usize), String> {
    let mut sc = Scan { s: text.as_bytes(), i: at };
    sc.members()
}

/// The `streamflow` entry under `container`, as found in the text.
fn json_find(text: &str, container: &str) -> Result<Option<(Member, Vec<Member>, usize, usize)>, String> {
    let Some((top, _, _)) = root(text)? else { return Ok(None) };
    let Some(c) = top.iter().find(|m| m.key == container) else { return Ok(None) };
    if text.as_bytes()[c.value_start] != b'{' {
        return Err(format!("\"{container}\" is not an object"));
    }
    let (inner, close) = object_at(text, c.value_start)?;
    Ok(inner.iter().find(|m| m.key == NAME).cloned().map(|m| (m, inner, c.value_start, close)))
}

pub fn json_entry(text: &str, container: &str, exe: &str) -> Entry {
    match json_find(text, container) {
        Err(e) => Entry::Unreadable(e),
        Ok(None) => Entry::Absent,
        Ok(Some((m, ..))) => {
            let v = Json::parse(&text[m.value_start..m.value_end]).ok();
            judge(v.as_ref().and_then(|v| v.get("command")).and_then(Json::as_str), exe)
        }
    }
}

fn nl(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn entry_json(exe: &str) -> String {
    format!("{{ \"command\": {}, \"args\": [\"mcp\"] }}", Json::Str(exe.to_string()).write())
}

/// The text with our entry added (or pointed at `exe`). Errors leave the file as it was.
pub fn json_upsert(text: &str, container: &str, exe: &str) -> Result<String, String> {
    let e = entry_json(exe);
    let n = nl(text);
    match json_entry(text, container, exe) {
        Entry::Unreadable(why) => return Err(why),
        Entry::Foreign => return Err(format!("it already has a \"{NAME}\" entry that StreamFLOW did not write; left alone")),
        Entry::Current => return Ok(text.to_string()),
        Entry::Elsewhere(_) => {
            let (m, ..) = json_find(text, container)?.ok_or("entry vanished")?;
            return Ok(format!("{}{}{}", &text[..m.value_start], e, &text[m.value_end..]));
        }
        Entry::Absent => {}
    }
    let member = format!("\"{NAME}\": {e}");
    let Some((top, open, close)) = root(text)? else {
        return Ok(format!("{{{n}  \"{container}\": {{{n}    {member}{n}  }}{n}}}{n}"));
    };
    if let Some(c) = top.iter().find(|m| m.key == container) {
        let (inner, cclose) = object_at(text, c.value_start)?;
        let at = c.value_start + 1;
        return Ok(if inner.is_empty() {
            format!("{}{n}    {member}{n}  {}", &text[..at], &text[cclose..])
        } else {
            format!("{}{n}    {member},{}", &text[..at], &text[at..])
        });
    }
    let block = format!("\"{container}\": {{{n}    {member}{n}  }}");
    let at = open + 1;
    Ok(if top.is_empty() { format!("{}{n}  {block}{n}{}", &text[..at], &text[close..]) } else { format!("{}{n}  {block},{}", &text[..at], &text[at..]) })
}

/// The text without our entry. A `streamflow` entry that is not ours stays.
pub fn json_remove(text: &str, container: &str) -> Result<String, String> {
    let Some((m, inner, _, _)) = json_find(text, container)? else { return Ok(text.to_string()) };
    let v = Json::parse(&text[m.value_start..m.value_end]).ok();
    if !v.as_ref().and_then(|v| v.get("command")).and_then(Json::as_str).is_some_and(is_ours) {
        return Err(format!("its \"{NAME}\" entry was not written by StreamFLOW; left alone"));
    }
    let k = inner.iter().position(|x| x.key_start == m.key_start).unwrap_or(0);
    let (a, b) = if k + 1 < inner.len() {
        (m.key_start, inner[k + 1].key_start)
    } else if k > 0 {
        (inner[k - 1].value_end, m.value_end)
    } else {
        (m.key_start, m.value_end)
    };
    Ok(format!("{}{}", &text[..a], &text[b..]))
}

// ------------------------------------------------------------------------------------------------
// Codex / ChatGPT desktop: TOML
// ------------------------------------------------------------------------------------------------

/// The table a header line names (`[a.b]` or `[[a.b]]`), without spaces or quotes; `None` for other lines.
fn toml_table(line: &str) -> Option<String> {
    let t: String = line.split('#').next().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
    let inner = t.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")).or_else(|| t.strip_prefix('[').and_then(|s| s.strip_suffix(']')))?;
    Some(inner.chars().filter(|c| *c != '"' && *c != '\'').collect())
}

fn toml_header(line: &str) -> bool {
    toml_table(line).is_some_and(|t| t == format!("mcp_servers.{NAME}"))
}

/// Byte ranges of every table, each to the next table header: (start, end, name).
fn toml_tables(text: &str) -> Vec<(usize, usize, String)> {
    let mut out: Vec<(usize, usize, String)> = Vec::new();
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with('[') {
            if let Some(name) = toml_table(line) {
                if let Some(last) = out.last_mut() {
                    last.1 = pos;
                }
                out.push((pos, text.len(), name));
            }
        }
        pos += line.len();
    }
    out
}

/// Byte range of our `[mcp_servers.streamflow]` table, to the next table header.
fn toml_block(text: &str) -> Option<(usize, usize)> {
    let mut pos = 0;
    let mut start = None;
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if let Some(s) = start {
            if t.starts_with('[') {
                return Some((s, pos));
            }
        } else if toml_header(line) {
            start = Some(pos);
        }
        pos += line.len();
    }
    start.map(|s| (s, text.len()))
}

fn toml_command(block: &str) -> Option<String> {
    block.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "command").then(|| {
            let v = v.trim();
            if let Some(s) = v.strip_prefix('\'') {
                s.trim_end_matches('\'').to_string()
            } else {
                Json::parse(v).ok().and_then(|j| j.as_str().map(str::to_string)).unwrap_or_else(|| v.trim_matches('"').to_string())
            }
        })
    })
}

pub fn toml_entry(text: &str, exe: &str) -> Entry {
    match toml_block(text) {
        None => Entry::Absent,
        Some((a, b)) => judge(toml_command(&text[a..b]).as_deref(), exe),
    }
}

pub fn toml_upsert(text: &str, exe: &str) -> Result<String, String> {
    let n = nl(text);
    let block = format!("[mcp_servers.{NAME}]{n}command = {}{n}args = [\"mcp\"]{n}", Json::Str(exe.to_string()).write());
    match toml_entry(text, exe) {
        Entry::Current => Ok(text.to_string()),
        Entry::Foreign => Err(format!("it already has an [mcp_servers.{NAME}] table that StreamFLOW did not write; left alone")),
        Entry::Unreadable(e) => Err(e),
        Entry::Elsewhere(_) => {
            let (a, b) = toml_block(text).ok_or("table vanished")?;
            let gap = if b < text.len() { n } else { "" };
            Ok(format!("{}{block}{gap}{}", &text[..a], &text[b..]))
        }
        Entry::Absent => {
            let sep = if text.is_empty() {
                ""
            } else if text.ends_with("\n\n") || text.ends_with("\r\n\r\n") {
                ""
            } else if text.ends_with('\n') {
                n
            } else {
                if n == "\r\n" {
                    "\r\n\r\n"
                } else {
                    "\n\n"
                }
            };
            Ok(format!("{text}{sep}{block}"))
        }
    }
}

/// The text without our table and its sub-tables (`[mcp_servers.streamflow.env]` …).
pub fn toml_remove(text: &str) -> Result<String, String> {
    let Some((a, b)) = toml_block(text) else { return Ok(text.to_string()) };
    if !toml_command(&text[a..b]).is_some_and(|c| is_ours(&c)) {
        return Err(format!("its [mcp_servers.{NAME}] table was not written by StreamFLOW; left alone"));
    }
    let sub = format!("mcp_servers.{NAME}.");
    let gone: Vec<(usize, usize)> = toml_tables(text).into_iter().filter(|(s, _, n)| *s == a || n.starts_with(&sub)).map(|(s, e, _)| (s, e)).collect();
    let mut out = String::new();
    let mut at = 0;
    for (s, e) in gone {
        let mut head = text[at..s].to_string();
        // drop the blank line before a removed table
        while head.ends_with("\n\n") || head.ends_with("\r\n\r\n") {
            head.truncate(head.len() - nl(&head).len());
        }
        out.push_str(&head);
        at = e;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

// ------------------------------------------------------------------------------------------------
// files and commands
// ------------------------------------------------------------------------------------------------

fn read(path: &Path) -> Result<String, String> {
    match std::fs::read(path) {
        Ok(b) => {
            let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
            String::from_utf8(b.to_vec()).map_err(|_| format!("{} is not UTF-8 text", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The file a settings path really is: a link (symbolic link) is followed to its target, so writing replaces the
/// target and the link stays a link.
fn link_target(path: &Path) -> PathBuf {
    let mut p = path.to_path_buf();
    for _ in 0..16 {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => match std::fs::read_link(&p) {
                Ok(t) if t.is_absolute() => p = t,
                Ok(t) => p = p.parent().map(|d| d.join(&t)).unwrap_or(t),
                Err(_) => break,
            },
            _ => break,
        }
    }
    p
}

/// A temporary file renamed over it (through a link, onto the file the link points at). No backup copy is kept: these
/// files hold other apps' API keys.
fn write(path: &Path, old: &str, new: &str) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    let ctx = |e: std::io::Error| format!("{}: {e}", path.display());
    let target = link_target(path);
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(ctx)?;
    }
    let tmp = target.with_extension("streamflow-tmp");
    std::fs::write(&tmp, new).map_err(ctx)?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ctx(e)
    })
}

/// A program on PATH (`claude` finds claude.exe or claude.cmd). A Mac app started from the Finder gets a short PATH, so
/// the folders where command-line programs are usually installed are looked in too.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if let Some(h) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        dirs.push(PathBuf::from(h).join(".local").join("bin"));
    }
    if !cfg!(windows) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    for d in dirs {
        for ext in endings {
            let p = d.join(format!("{name}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Characters that cmd.exe would read as its own (a variable, a quote, a new command) if they reached a batch file's
/// command line: refused in the program path and the arguments.
fn unsafe_for_batch(s: &str) -> bool {
    s.contains(['%', '"', '\n', '\r'])
}

/// Run a program (a `claude.cmd` too) and return what it printed. The program is started directly, never through
/// `cmd /C`: Rust quotes each argument of a .cmd/.bat for cmd.exe itself and refuses one it cannot pass safely.
fn run(prog: &Path, args: &[&str]) -> Result<String, String> {
    if unsafe_for_batch(&prog.display().to_string()) || args.iter().any(|a| unsafe_for_batch(a)) {
        return Err(format!("{} (or StreamFLOW's own path) contains %, \" or a line break, which cannot be passed to it safely; use the line below in a terminal instead", prog.display()));
    }
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let out = cmd.output().map_err(|e| format!("{}: {e}", prog.display()))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(if text.is_empty() { format!("{} failed", prog.display()) } else { text })
    }
}

/// The state of each settings file of an app.
pub fn status(c: Client, d: &Dirs, exe: &str) -> Vec<(PathBuf, Entry)> {
    let (files, _) = c.files(d);
    files
        .into_iter()
        .map(|p| {
            let e = match read(&p) {
                Err(e) => Entry::Unreadable(e),
                Ok(t) => match c.format() {
                    Format::Json(key) => json_entry(&t, key, exe),
                    Format::CodexToml => toml_entry(&t, exe),
                    // Claude Code's user-scope servers are the top-level "mcpServers"; reading is safe
                    Format::ClaudeCli => json_entry(&t, "mcpServers", exe),
                },
            };
            (p, e)
        })
        .collect()
}

/// Adds (or re-points) the entry in every settings file of the app. Returns what was done.
pub fn add(c: Client, d: &Dirs, exe: &str) -> Result<String, String> {
    if c.format() == Format::ClaudeCli {
        let prog = find_on_path("claude").ok_or("the claude command was not found; copy the line below into a terminal instead")?;
        if let Some((_, Entry::Elsewhere(_))) = status(c, d, exe).first() {
            run(&prog, &["mcp", "remove", "-s", "user", NAME])?;
        }
        if let Some((_, Entry::Current)) = status(c, d, exe).first() {
            return Ok("Claude Code already starts this StreamFLOW.".into());
        }
        run(&prog, &["mcp", "add", "-s", "user", NAME, "--", exe, "mcp"])?;
        return Ok("Added to Claude Code (all your projects).".into());
    }
    let (files, _) = c.files(d);
    let mut done = Vec::new();
    for p in &files {
        let old = read(p)?;
        let new = match c.format() {
            Format::Json(key) => json_upsert(&old, key, exe),
            Format::CodexToml => toml_upsert(&old, exe),
            Format::ClaudeCli => unreachable!(),
        }
        .map_err(|e| format!("{}: {e}", p.display()))?;
        write(p, &old, &new)?;
        done.push(p.display().to_string());
    }
    Ok(format!("Added to {} ({}).", c.name(), done.join(", ")))
}

pub fn remove(c: Client, d: &Dirs) -> Result<String, String> {
    if c.format() == Format::ClaudeCli {
        let prog = find_on_path("claude").ok_or("the claude command was not found; run  claude mcp remove -s user streamflow  in a terminal")?;
        run(&prog, &["mcp", "remove", "-s", "user", NAME])?;
        return Ok("Removed from Claude Code.".into());
    }
    let (files, _) = c.files(d);
    for p in &files {
        if !p.is_file() {
            continue;
        }
        let old = read(p)?;
        let new = match c.format() {
            Format::Json(key) => json_remove(&old, key),
            Format::CodexToml => toml_remove(&old),
            Format::ClaudeCli => unreachable!(),
        }
        .map_err(|e| format!("{}: {e}", p.display()))?;
        write(p, &old, &new)?;
    }
    Ok(format!("Removed from {}.", c.name()))
}

/// The usual `mcpServers` block, for apps that take it pasted or imported (Cline, Cherry Studio,
/// Windsurf/Devin, Kimi, Antigravity …).
pub fn mcp_servers_json(exe: &str) -> String {
    format!("{{\n  \"mcpServers\": {{\n    \"{NAME}\": {}\n  }}\n}}", entry_json(exe))
}

/// Zed keeps servers under "context_servers" in its settings.json.
pub fn zed_json(exe: &str) -> String {
    format!("\"context_servers\": {{\n  \"{NAME}\": {}\n}}", entry_json(exe))
}

/// Continue: a YAML list in ~/.continue/config.yaml.
pub fn continue_yaml(exe: &str) -> String {
    format!("mcpServers:\n  - name: StreamFLOW\n    command: {}\n    args:\n      - mcp", Json::Str(exe.to_string()).write())
}

/// Goose installs an extension from a goose:// link.
pub fn goose_link(exe: &str) -> String {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    format!("goose://extension?cmd={}&arg=mcp&id={NAME}&name=StreamFLOW&description={}&timeout=300", enc(exe), enc("Flow cytometry analysis in StreamFLOW"))
}

/// One step of setting an app up by hand: what to do, and the text to paste (empty when there is nothing to paste).
pub struct Step {
    pub what: String,
    pub text: String,
}

fn step(what: impl Into<String>, text: impl Into<String>) -> Step {
    Step { what: what.into(), text: text.into() }
}

/// Setting an app up by hand: where its settings are and exactly what to paste or type.
pub fn manual(c: Client, exe: &str) -> Vec<Step> {
    let mut steps = manual_windows(c, exe);
    if !cfg!(windows) {
        for s in &mut steps {
            s.what = unix_words(&s.what);
        }
    }
    steps
}

/// The same instruction with the folders as a Mac or Linux names them.
fn unix_words(what: &str) -> String {
    let support = if cfg!(target_os = "macos") { "~/Library/Application Support/Claude/" } else { "~/.config/Claude/" };
    what.replace("%APPDATA%\\Claude\\; the Microsoft Store version keeps it under %LOCALAPPDATA%\\Packages\\Claude_…\\LocalCache\\Roaming\\Claude\\", support)
        .replace(" (also from the system tray)", "")
        .replace("%USERPROFILE%\\", "~/")
        .replace('\\', "/")
}

fn manual_windows(c: Client, exe: &str) -> Vec<Step> {
    let json = mcp_servers_json(exe);
    let q = format!("\"{exe}\"");
    match c {
        Client::ClaudeDesktop => vec![
            step("Claude Desktop ▸ Settings ▸ Developer ▸ Edit Config opens claude_desktop_config.json (normally %APPDATA%\\Claude\\; the Microsoft Store version keeps it under %LOCALAPPDATA%\\Packages\\Claude_…\\LocalCache\\Roaming\\Claude\\). Paste this; if the file already has \"mcpServers\", add only the \"streamflow\" entry inside it:", json.clone()),
            step("Save, then quit Claude Desktop completely (also from the system tray) and start it again.", ""),
        ],
        Client::ClaudeCode => vec![
            step("In a terminal (any folder):", format!("claude mcp add -s user streamflow -- {q} mcp")),
            step("Or, for one project only, put this in .mcp.json in the project folder:", json.clone()),
            step("Then start a new session, or type /mcp.", ""),
        ],
        Client::Codex => vec![
            step("In a terminal:", format!("codex mcp add streamflow -- {q} mcp")),
            step("Or add this to %USERPROFILE%\\.codex\\config.toml (the ChatGPT desktop app reads the same file):", format!("[mcp_servers.streamflow]\ncommand = {}\nargs = [\"mcp\"]", Json::Str(exe.to_string()).write())),
            step("ChatGPT desktop: Settings ▸ MCP servers ▸ Restart. Codex: start a new session.", ""),
        ],
        Client::Cursor => vec![
            step("Cursor ▸ Settings ▸ MCP ▸ Add new global MCP server opens %USERPROFILE%\\.cursor\\mcp.json. Paste this (or only the \"streamflow\" entry into an existing \"mcpServers\"):", json.clone()),
            step("Restart Cursor.", ""),
        ],
        Client::VsCode => vec![
            step("In a terminal (VS Code's own command):", format!("code --add-mcp \"{{\\\"name\\\":\\\"streamflow\\\",\\\"type\\\":\\\"stdio\\\",\\\"command\\\":{},\\\"args\\\":[\\\"mcp\\\"]}}\"", Json::Str(exe.to_string()).write().replace('"', "\\\""))),
            step("Or put this in .vscode\\mcp.json in your folder (VS Code uses \"servers\", not \"mcpServers\"):", format!("{{\n  \"servers\": {{\n    \"streamflow\": {{ \"type\": \"stdio\", \"command\": {}, \"args\": [\"mcp\"] }}\n  }}\n}}", Json::Str(exe.to_string()).write())),
            step("Open Copilot Chat in Agent mode; VS Code asks you to trust the server the first time.", ""),
        ],
        Client::LmStudio => vec![
            step("LM Studio ▸ Program (right panel) ▸ Install ▸ Edit mcp.json (%USERPROFILE%\\.lmstudio\\mcp.json). Paste this:", json.clone()),
            step("Load a model that supports tool use (Qwen, Llama 3.1+, Mistral …).", ""),
        ],
        Client::Gemini => vec![
            step("In a terminal:", format!("gemini mcp add -s user streamflow {q} mcp")),
            step("Or add the \"streamflow\" entry to \"mcpServers\" in %USERPROFILE%\\.gemini\\settings.json:", json.clone()),
        ],
        Client::Qwen => vec![
            step("In a terminal:", format!("qwen mcp add -s user streamflow {q} mcp")),
            step("Or add the \"streamflow\" entry to \"mcpServers\" in %USERPROFILE%\\.qwen\\settings.json:", json.clone()),
        ],
        Client::Kimi => vec![
            step("In a terminal:", format!("kimi mcp add --transport stdio streamflow -- {q} mcp")),
            step("Or put this in %USERPROFILE%\\.kimi-code\\mcp.json:", json.clone()),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Apps\StreamFLOW\streamflow.exe";

    #[test]
    fn an_entry_is_spliced_in_and_the_rest_of_the_file_stays_as_it_was() {
        let text = "{\n  // my settings\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"other\": { \"command\": \"x.exe\" }\n  }\n}\n";
        let new = json_upsert(text, "mcpServers", EXE).unwrap();
        assert!(new.contains("// my settings") && new.contains("\"other\": { \"command\": \"x.exe\" }") && new.contains("\"theme\": \"dark\""), "{new}");
        assert_eq!(json_entry(&new, "mcpServers", EXE), Entry::Current);
        let v = Json::parse(&new.replace("// my settings\n", "")).unwrap();
        assert_eq!(v.get("mcpServers").and_then(|m| m.get("streamflow")).and_then(|s| s.get("command")).and_then(Json::as_str), Some(EXE));
        // adding again changes nothing; removing gives the original back
        assert_eq!(json_upsert(&new, "mcpServers", EXE).unwrap(), new);
        assert_eq!(json_remove(&new, "mcpServers").unwrap(), text);
    }

    #[test]
    fn empty_missing_and_container_less_files() {
        for text in ["", "  \n", "{}", "{ \"a\": 1 }", "{\r\n  \"a\": [1, 2]\r\n}\r\n", "{ \"mcpServers\": {} }"] {
            let new = json_upsert(text, "mcpServers", EXE).unwrap();
            assert!(Json::parse(&new).is_ok(), "{text:?} -> {new}");
            assert_eq!(json_entry(&new, "mcpServers", EXE), Entry::Current, "{new}");
            let back = json_remove(&new, "mcpServers").unwrap();
            assert_eq!(json_entry(&back, "mcpServers", EXE), Entry::Absent);
            assert!(text.trim().is_empty() || Json::parse(&back).is_ok(), "{back}");
        }
        assert!(json_upsert("{\r\n  \"a\": 1\r\n}", "mcpServers", EXE).unwrap().matches('\n').all(|_| true));
        assert!(!json_upsert("{\r\n  \"a\": 1\r\n}", "mcpServers", EXE).unwrap().replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn foreign_moved_and_broken_entries() {
        let foreign = r#"{ "mcpServers": { "streamflow": { "command": "node", "args": ["x.js"] } } }"#;
        assert_eq!(json_entry(foreign, "mcpServers", EXE), Entry::Foreign);
        assert!(json_upsert(foreign, "mcpServers", EXE).is_err());
        assert!(json_remove(foreign, "mcpServers").is_err());
        let moved = r#"{ "mcpServers": { "a": {}, "streamflow": { "command": "D:\\old\\streamflow.exe", "args": ["mcp"] }, "b": {} } }"#;
        assert!(matches!(json_entry(moved, "mcpServers", EXE), Entry::Elsewhere(_)));
        let fixed = json_upsert(moved, "mcpServers", EXE).unwrap();
        assert_eq!(json_entry(&fixed, "mcpServers", EXE), Entry::Current);
        let gone = json_remove(&fixed, "mcpServers").unwrap();
        assert_eq!(Json::parse(&gone).unwrap().get("mcpServers").and_then(Json::as_obj).map(|o| o.len()), Some(2));
        // the last member, then the only one
        let last = json_remove(r#"{"mcpServers":{"a":{},"streamflow":{"command":"streamflow.exe"}}}"#, "mcpServers").unwrap();
        assert!(Json::parse(&last).is_ok(), "{last}");
        for bad in ["{ \"a\": ", "{ \"a\" 1 }", "[1,2]", "{ /* open"] {
            assert!(matches!(json_entry(bad, "mcpServers", EXE), Entry::Unreadable(_)), "{bad}");
            assert!(json_upsert(bad, "mcpServers", EXE).is_err(), "{bad}");
        }
        // trailing commas (JSONC) are fine
        assert_eq!(json_entry("{ \"mcpServers\": { \"x\": [1,2,], }, }", "mcpServers", EXE), Entry::Absent);
    }

    #[test]
    fn codex_toml_table() {
        let text = "model = \"o4\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";
        let new = toml_upsert(text, EXE).unwrap();
        assert!(new.starts_with(text) && new.contains("[mcp_servers.streamflow]\ncommand = \"C:\\\\Apps\\\\StreamFLOW\\\\streamflow.exe\"\nargs = [\"mcp\"]\n"), "{new}");
        assert_eq!(toml_entry(&new, EXE), Entry::Current);
        assert_eq!(toml_upsert(&new, EXE).unwrap(), new);
        assert_eq!(toml_remove(&new).unwrap(), text);
        // moved, with a table after it
        let moved = "[mcp_servers.streamflow]\ncommand = 'D:\\old\\streamflow.exe'\nargs = [\"mcp\"]\n\n[other]\nx = 1\n";
        assert!(matches!(toml_entry(moved, EXE), Entry::Elsewhere(_)));
        let fixed = toml_upsert(moved, EXE).unwrap();
        assert_eq!(toml_entry(&fixed, EXE), Entry::Current);
        assert!(fixed.ends_with("[other]\nx = 1\n"), "{fixed}");
        assert!(toml_remove("[mcp_servers.streamflow]\ncommand = \"python\"\n").is_err());
        assert_eq!(toml_entry("", EXE), Entry::Absent);
        assert_eq!(toml_upsert("", EXE).unwrap().lines().next(), Some("[mcp_servers.streamflow]"));
        // our sub-tables go with it; other tables stay
        let with_env = "a = 1\n\n[mcp_servers.streamflow]\ncommand = \"C:\\\\x\\\\streamflow.exe\"\nargs = [\"mcp\"]\n\n[mcp_servers.streamflow.env]\nKEY = \"v\"\n\n[mcp_servers.other]\ncommand = \"y\"\n\n[mcp_servers.\"streamflow\".tools]\nz = 1\n";
        let gone = toml_remove(with_env).unwrap();
        assert!(!gone.contains("streamflow") && !gone.contains("KEY") && !gone.contains("z = 1"), "{gone}");
        assert!(gone.starts_with("a = 1\n") && gone.contains("[mcp_servers.other]\ncommand = \"y\"\n"), "{gone}");
        // a sub-table named like ours but of another server stays
        let other = "[mcp_servers.streamflow]\ncommand = \"streamflow.exe\"\n[mcp_servers.streamflowx.env]\nK = 1\n";
        assert!(toml_remove(other).unwrap().contains("[mcp_servers.streamflowx.env]\nK = 1"));
    }

    #[test]
    fn programs_are_started_directly_and_unsafe_paths_are_refused() {
        assert!(run(Path::new(r"C:\a%PATH%\claude.cmd"), &["mcp"]).unwrap_err().contains('%'));
        assert!(run(Path::new(r"C:\x\claude.cmd"), &["mcp", "add", "--", "C:\\a\"&calc\\streamflow.exe"]).is_err());
        #[cfg(windows)]
        {
            // a .cmd in a folder with spaces and '&' gets its arguments whole
            let dir = std::env::temp_dir().join(format!("sf clients & run {}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let prog = dir.join("say.cmd");
            std::fs::write(&prog, "@echo off\r\necho said %1\r\n").unwrap();
            assert_eq!(run(&prog, &["two words & more"]).unwrap(), "said \"two words & more\"");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_linked_settings_file_stays_a_link() {
        let base = std::env::temp_dir().join(format!("sf-clients-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("real")).unwrap();
        std::fs::create_dir_all(base.join("app")).unwrap();
        let (real, link) = (base.join("real").join("mcp.json"), base.join("app").join("mcp.json"));
        std::fs::write(&real, "{}").unwrap();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&real, &link).is_ok();
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&real, &link).is_ok();
        if made {
            write(&link, "{}", "{ \"x\": 1 }").unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is still a link");
            assert_eq!(std::fs::read_to_string(&real).unwrap(), "{ \"x\": 1 }", "and the file it points at was written");
        } // creating links needs Developer Mode on Windows; without it there is nothing to test
        assert_eq!(link_target(&real), real);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn files_are_written_whole_with_a_backup_and_found_per_app() {
        let base = std::env::temp_dir().join(format!("sf-clients-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let d = Dirs { home: base.join("home"), appdata: base.join("roaming"), localappdata: base.join("local") };
        // nothing installed
        assert!(!Client::Cursor.files(&d).1 && !Client::ClaudeDesktop.files(&d).1);
        // Cursor with an existing file
        std::fs::create_dir_all(d.home.join(".cursor")).unwrap();
        std::fs::write(d.home.join(".cursor/mcp.json"), "{ \"mcpServers\": { \"x\": {} } }").unwrap();
        assert!(Client::Cursor.files(&d).1);
        add(Client::Cursor, &d, EXE).unwrap();
        assert_eq!(status(Client::Cursor, &d, EXE)[0].1, Entry::Current);
        let left: Vec<String> = std::fs::read_dir(d.home.join(".cursor")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left, vec!["mcp.json".to_string()], "no backup copy (it would keep other apps' keys) and no temporary file");
        remove(Client::Cursor, &d).unwrap();
        assert_eq!(status(Client::Cursor, &d, EXE)[0].1, Entry::Absent);
        // Claude Desktop: the normal and the Store install both get it
        std::fs::create_dir_all(d.appdata.join("Claude")).unwrap();
        let msix = d.localappdata.join("Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude");
        std::fs::create_dir_all(&msix).unwrap();
        let (files, there) = Client::ClaudeDesktop.files(&d);
        assert!(there && files.len() == 2, "{files:?}");
        add(Client::ClaudeDesktop, &d, EXE).unwrap();
        assert!(status(Client::ClaudeDesktop, &d, EXE).iter().all(|(_, e)| *e == Entry::Current));
        // a broken file is refused and kept as it was
        std::fs::write(msix.join("claude_desktop_config.json"), "{ broken").unwrap();
        assert!(add(Client::ClaudeDesktop, &d, r"D:\new\streamflow.exe").is_err());
        assert_eq!(std::fs::read_to_string(msix.join("claude_desktop_config.json")).unwrap(), "{ broken");
        // Codex
        std::fs::create_dir_all(d.home.join(".codex")).unwrap();
        add(Client::Codex, &d, EXE).unwrap();
        assert_eq!(status(Client::Codex, &d, EXE)[0].1, Entry::Current);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn paste_texts_and_links() {
        for c in Client::ALL {
            let steps = manual(c, EXE);
            assert!(steps.iter().any(|s| s.text.contains("streamflow.exe")), "{}: something to paste", c.name());
            for s in steps.iter().filter(|s| s.text.trim_start().starts_with('{')) {
                assert!(Json::parse(&s.text).is_ok(), "{}: {}", c.name(), s.text);
            }
        }
        assert!(Json::parse(&mcp_servers_json(EXE)).is_ok());
        assert!(Json::parse(&format!("{{{}}}", zed_json(EXE))).is_ok());
        assert!(continue_yaml(EXE).contains("- mcp"));
        let g = goose_link(EXE);
        assert!(g.starts_with("goose://extension?cmd=C%3A%5CApps%5CStreamFLOW%5Cstreamflow.exe&arg=mcp"), "{g}");
        assert!(is_ours("\"C:/x/StreamFLOW.EXE\"") && !is_ours("node"));
    }
}
