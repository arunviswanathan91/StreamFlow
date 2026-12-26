//! Search the web for an antibody: antigen, fluorochrome and species, in the user's default browser with its
//! default search engine, so the user can check whether a conjugate is sold when the product list does not have it.
//!
//! On Windows the default browser is read from the registry (the `https` association's ProgId and its open
//! command), then given the query the way that browser takes a search: Chromium browsers (Edge, Chrome, Brave,
//! Vivaldi, Opera) a `"? terms"` argument, Firefox `-search "terms"`. Either way the browser's own default search
//! engine runs it. When the browser is unknown, or not on Windows, a search page is opened as a link instead
//! ([`FALLBACK`]). The query goes to the browser as one argument, never through a shell.

use std::process::Command;

/// Opened when the default browser cannot be asked to search itself: a search page that needs no account.
pub const FALLBACK: &str = "https://duckduckgo.com/?q=";

/// `anti-human PD-1 (CD279) Brilliant Violet 421 antibody`: the antigen with its CD name when the table knows
/// one, the fluorochrome, and the species the cells come from. Several antigens (a dump channel) are listed in turn.
pub fn query(antigens: &[&str], dye: &str, species: &str) -> String {
    let mut parts = vec![format!("anti-{}", if species.trim().is_empty() { "human" } else { species.trim() })];
    let is_cd = |n: &str| n.len() > 2 && n.is_char_boundary(2) && n[..2].eq_ignore_ascii_case("cd") && n[2..].starts_with(|c: char| c.is_ascii_digit());
    for a in antigens {
        // the CD name only for an antigen named otherwise (PD-1 is CD279; CD3 needs nothing more)
        let cd = if is_cd(a) { None } else { sf_core::antigens::names(a).into_iter().find(|n| is_cd(n)) };
        parts.push(match cd {
            Some(cd) => format!("{a} ({cd})"),
            None => a.to_string(),
        });
    }
    if !dye.trim().is_empty() {
        parts.push(dye.trim().to_string());
    }
    parts.push("antibody".into());
    parts.join(" ")
}

/// The search page link for `q`.
pub fn fallback_url(q: &str) -> String {
    let mut out = String::from(FALLBACK);
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What `reg query ... /v ProgId` prints: the ProgId value.
fn parse_prog_id(reg: &str) -> Option<String> {
    reg.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        (it.next()? == "ProgId" && it.next()? == "REG_SZ").then(|| it.collect::<Vec<_>>().join(" ")).filter(|v| !v.is_empty())
    })
}

/// What `reg query ...\shell\open\command /ve` prints: the program's path (quoted or not) at the start of the
/// default value.
fn parse_command_exe(reg: &str) -> Option<String> {
    let line = reg.lines().find(|l| l.contains("REG_SZ") || l.contains("REG_EXPAND_SZ"))?;
    let value = line.split_once("REG_EXPAND_SZ").or_else(|| line.split_once("REG_SZ"))?.1.trim();
    let exe = if let Some(rest) = value.strip_prefix('"') { rest.split('"').next()? } else { value.split(".exe").next().map(|p| &value[..p.len() + 4])? };
    (exe.to_ascii_lowercase().ends_with(".exe")).then(|| exe.to_string())
}

/// The arguments that make `exe` search for `q` with its default engine, when it is a browser that takes them.
fn search_args(exe: &str, q: &str) -> Option<Vec<String>> {
    let name = std::path::Path::new(exe).file_name()?.to_string_lossy().to_ascii_lowercase();
    if ["msedge.exe", "chrome.exe", "brave.exe", "vivaldi.exe", "opera.exe", "launcher.exe", "chromium.exe"].contains(&name.as_str()) {
        Some(vec![format!("? {q}")])
    } else if name == "firefox.exe" {
        Some(vec!["-search".into(), q.to_string()])
    } else {
        None
    }
}

#[cfg(windows)]
fn default_browser() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let reg = |args: &[&str]| -> Option<String> {
        let out = Command::new("reg.exe").args(args).creation_flags(NO_WINDOW).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let prog = parse_prog_id(&reg(&["query", r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice", "/v", "ProgId"])?)?;
    parse_command_exe(&reg(&["query", &format!(r"HKCR\{prog}\shell\open\command"), "/ve"])?)
}

#[cfg(not(windows))]
fn default_browser() -> Option<String> {
    None
}

fn open_link(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    let r = Command::new("explorer.exe").arg(url).spawn();
    #[cfg(target_os = "macos")]
    let r = Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = Command::new("xdg-open").arg(url).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// Search for `q` in the default browser. Returns what was done, for the status line.
pub fn open(q: &str) -> Result<String, String> {
    if let Some(exe) = default_browser() {
        if let Some(args) = search_args(&exe, q) {
            if Command::new(&exe).args(&args).spawn().is_ok() {
                return Ok(format!("Searching the web for: {q}"));
            }
        }
    }
    open_link(&fallback_url(q)).map(|_| format!("Searching the web for: {q}")).map_err(|e| format!("Could not open the browser: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_names_the_antigen_its_cd_name_the_dye_and_the_species() {
        assert_eq!(query(&["PD-1"], "Brilliant Violet 421", "human"), "anti-human PD-1 (CD279) Brilliant Violet 421 antibody");
        assert_eq!(query(&["CD4"], "PE", "mouse"), "anti-mouse CD4 PE antibody");
        assert_eq!(query(&["CD14", "CD19"], "BV510", ""), "anti-human CD14 CD19 BV510 antibody");
        assert_eq!(query(&["Mystery-1"], "", "human"), "anti-human Mystery-1 antibody");
        assert_eq!(query(&["CD3"], "PE", "human"), "anti-human CD3 PE antibody", "a CD name gets no second one");
        assert_eq!(query(&["CD279"], "PE", "human"), "anti-human CD279 PE antibody");
    }

    #[test]
    fn the_link_is_encoded() {
        assert_eq!(fallback_url("anti-human PD-1 (CD279) PE"), "https://duckduckgo.com/?q=anti-human+PD-1+%28CD279%29+PE");
        assert_eq!(fallback_url("IFN-γ & \"x\""), "https://duckduckgo.com/?q=IFN-%CE%B3+%26+%22x%22");
    }

    #[cfg(windows)]
    #[test]
    fn the_default_browser_is_read_from_the_registry_output() {
        let prog = "\r\nHKEY_CURRENT_USER\\Software\\...\\UserChoice\r\n    ProgId    REG_SZ    MSEdgeHTM\r\n\r\n";
        assert_eq!(parse_prog_id(prog).as_deref(), Some("MSEdgeHTM"));
        let cmd = "\r\nHKEY_CLASSES_ROOT\\MSEdgeHTM\\shell\\open\\command\r\n    (Default)    REG_SZ    \"C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe\" --single-argument %1\r\n";
        assert_eq!(parse_command_exe(cmd).as_deref(), Some("C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"));
        let unquoted = "    (Default)    REG_EXPAND_SZ    C:\\Apps\\firefox.exe -osint -url %1\r\n";
        assert_eq!(parse_command_exe(unquoted).as_deref(), Some("C:\\Apps\\firefox.exe"));
        assert_eq!(parse_prog_id("nothing here"), None);
        assert_eq!(search_args("C:\\x\\msedge.exe", "anti-human CD3 PE antibody"), Some(vec!["? anti-human CD3 PE antibody".to_string()]));
        assert_eq!(search_args("C:\\x\\firefox.exe", "q"), Some(vec!["-search".to_string(), "q".to_string()]));
        assert_eq!(search_args("C:\\x\\unknown.exe", "q"), None);
    }
}
