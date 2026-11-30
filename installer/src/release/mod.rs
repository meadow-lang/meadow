//! Finding and fetching a published release.
//!
//! Through `curl` and `tar` rather than an HTTP library: those ship with macOS,
//! essentially every Linux, and Windows 10 1803 and later, and a program whose
//! only job is to install another one should not carry a TLS stack to do it.

use super::ui::Progress;
use super::{Scratch, scratch_dir, valid_tag};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// A request to GitHub's API for `url`.
///
/// With the token in `GITHUB_TOKEN`, where it is set: a CI job's unnamed
/// requests share its runner's address's rate limit, which a busy provider's
/// runners use up, and then GitHub answers 403.
fn api(url: &str) -> Command {
    let mut curl = Command::new(curl());
    curl.args(["-fsSL", "-H", "Accept: application/vnd.github+json"]);
    if let Some(token) = std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty()) {
        curl.arg("-H").arg(format!("Authorization: Bearer {token}"));
    }
    curl.arg(url);
    curl
}

/// A published release, as GitHub describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Its tag: `v0.4.0`, `nightly`.
    pub tag: String,
    /// Its name: for a nightly, `nightly 2026-10-05 892808f` -- the day and
    /// the commit it was built from, which is how one nightly is told from
    /// the next. `None` where GitHub was not asked, or did not say.
    pub name: Option<String>,
    /// The files it has, by name. `None` where that is not known, which is
    /// not the same as none.
    pub assets: Option<Vec<String>>,
}

impl Release {
    /// A release known only by its tag.
    pub fn tagged(tag: &str) -> Release {
        Release {
            tag: tag.to_string(),
            name: None,
            assets: None,
        }
    }

    /// Whether it has the file `asset`; `true` where that is not known.
    pub fn may_have(&self, asset: &str) -> bool {
        self.assets
            .as_ref()
            .is_none_or(|all| all.iter().any(|a| a == asset))
    }

    /// Read out of GitHub's JSON for one release.
    pub fn from_json(json: &str) -> Option<Release> {
        let tag = field(json, "tag_name")?;
        let assets = fields(json, "browser_download_url")
            .into_iter()
            .filter_map(|url| url.rsplit('/').next().map(str::to_string))
            .collect();
        Some(Release {
            tag,
            name: field(json, "name").filter(|n| !n.is_empty()),
            assets: Some(assets),
        })
    }
}

/// Where releases come from: GitHub, or in a test, a directory.
pub trait Releases {
    /// The release `tag` of `repo`, or with `None` its newest -- the newest
    /// that is not a pre-release, which is what `/releases/latest` answers.
    fn lookup(&self, repo: &str, tag: Option<&str>) -> Result<Release, String>;

    /// Download and unpack `asset` of the release `tag` of `repo`,
    /// answering the directory it was unpacked into, removed when it is
    /// dropped.
    fn fetch(&self, repo: &str, tag: &str, asset: &str) -> Result<Scratch, String>;
}

/// Releases on GitHub, through `curl` and `tar`.
pub struct GitHub;

impl Releases for GitHub {
    fn lookup(&self, repo: &str, tag: Option<&str>) -> Result<Release, String> {
        let url = match tag {
            None => format!("https://api.github.com/repos/{repo}/releases/latest"),
            Some(tag) => {
                if !valid_tag(tag) {
                    return Err(format!("`{tag}` is not a release tag"));
                }
                format!("https://api.github.com/repos/{repo}/releases/tags/{tag}")
            }
        };
        let what = match tag {
            None => "the latest release".to_string(),
            Some(tag) => format!("the {tag} release"),
        };
        let out = api(&url)
            .output()
            .map_err(|e| format!("could not run curl: {e}"))?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            // `curl -f` says the status, and a 404 is a release that is not
            // there: none published yet, or a tag that names none.
            if said.contains("error: 404") {
                return Err(match tag {
                    None => format!("{repo} has published no release yet"),
                    Some(tag) => format!("{repo} has published no release tagged {tag}"),
                });
            }
            return Err(format!(
                "could not ask GitHub for {what} of {repo}: {}",
                said.trim()
            ));
        }
        let body = String::from_utf8_lossy(&out.stdout);
        Release::from_json(&body).ok_or_else(|| format!("GitHub named no {what} of {repo}"))
    }

    fn fetch(&self, repo: &str, tag: &str, asset: &str) -> Result<Scratch, String> {
        fetch(repo, tag, asset, "meadowup-install").map(|(dir, _)| dir)
    }
}

/// Download and unpack `asset` of the release `repo` published as `tag`,
/// answering the directory it was unpacked into -- removed when it is
/// dropped, so a failed download takes its partial archive with it -- and
/// how many bytes were fetched.
///
/// The download is drawn as a progress bar. `curl` does the fetching and this
/// watches the file grow -- which is all a bar needs, and keeps an HTTP library
/// out of a program whose only job is installing another one.
pub fn fetch(repo: &str, tag: &str, asset: &str, into: &str) -> Result<(Scratch, u64), String> {
    if !valid_tag(tag) {
        return Err(format!("`{tag}` is not a release tag"));
    }
    if !valid_tag(asset) {
        return Err(format!("`{asset}` is not a release file"));
    }
    // As the release workflows name them: the tag is in the URL, not in the
    // file.
    let url = format!("https://github.com/{repo}/releases/download/{tag}/{asset}");
    let dir = scratch_dir(into)?;
    let archive = dir.join(asset);

    let total = content_length(&url);
    let mut child = Command::new(curl())
        .args(["-fsSL", "-o"])
        .arg(&archive)
        .arg(&url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run curl: {e}"))?;

    let mut bar = Progress::new(total);
    let grown = || std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                bar.update(grown());
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                bar.abandon();
                return Err(format!("could not wait for curl: {e}"));
            }
        }
    };
    if !status.success() {
        bar.abandon();
        let mut said = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut said);
        }
        return Err(format!(
            "no build of {tag} for this machine in {repo}.\n\
             Looked for {asset}{}",
            match said.trim() {
                "" => String::new(),
                s => format!(" ({s})"),
            }
        ));
    }
    let fetched = grown();
    bar.finish(fetched);
    unpack(&archive, &dir)?;
    // What is installed is looked for by name under `dir`; the archive
    // itself is not part of what it holds.
    let _ = std::fs::remove_file(&archive);
    contained(&dir)?;
    Ok((dir, fetched))
}

/// How long the file at `url` is, when the server says.
///
/// A release asset redirects to storage elsewhere, so the length that counts is
/// the last response's -- the first is the redirect's own, which is nothing.
fn content_length(url: &str) -> Option<u64> {
    let out = Command::new(curl())
        .args(["-sIL", url])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    lengths(&String::from_utf8_lossy(&out.stdout))
}

/// The last non-zero `Content-Length` among a run of response headers.
fn lengths(headers: &str) -> Option<u64> {
    headers
        .lines()
        .rev()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<u64>().ok())
                .flatten()
        })
        .find(|&n| n > 0)
}

/// Unpack `archive` into `dir`.
///
/// `tar` itself keeps an archive's files inside `dir`: GNU tar and bsdtar
/// both refuse a member named with `..` or an absolute path unless told
/// otherwise, and nothing here tells them. [`contained`] then checks what
/// they made.
fn unpack(archive: &Path, dir: &Path) -> Result<(), String> {
    // `tar` reads zip files on Windows, where it is bsdtar.
    let out = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dir)
        .output()
        .map_err(|e| format!("could not run tar: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "could not unpack {}: {}",
            archive.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// Refuse what was unpacked into `dir` if any of it is a link.
///
/// An archive is a download, and what is installed from it is copied by
/// following paths: a link in one could point anywhere on the machine, and
/// the copy would take what it points to. No release has one, so any link
/// is refused rather than followed or judged.
pub fn contained(dir: &Path) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("could not read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("could not read {}: {e}", dir.display()))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "the archive holds a link, {}, which is not installed: \
                 a release has none",
                path.display()
            ));
        }
        if meta.is_dir() {
            contained(&path)?;
        }
    }
    Ok(())
}

/// The file called `name` somewhere under `dir`.
///
/// A release archive may hold the binaries at its root or inside one directory
/// named after the release; looking rather than assuming survives either.
pub fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir()
            && let Some(found) = find(&path, name)
        {
            return Some(found);
        }
    }
    None
}

/// `curl` on this system.
fn curl() -> &'static str {
    if cfg!(windows) { "curl.exe" } else { "curl" }
}

/// Every string value of the field `name`, in order: the assets' URLs, which
/// are each in an object of their own in a release's list of them.
fn fields(json: &str, name: &str) -> Vec<String> {
    let key = format!("\"{name}\"");
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(at) = rest.find(&key) {
        if let Some(value) = field(rest, name) {
            out.push(value);
        }
        rest = &rest[at + key.len()..];
    }
    out
}

/// One string field of a flat JSON object.
///
/// Enough for the one field wanted out of GitHub's release JSON, and small
/// enough not to want a parser: a release payload has no nested `tag_name`.
fn field(json: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\"");
    let at = json.find(&key)? + key.len();
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start();
    let body = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => out.push(chars.next()?),
            c => out.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_read_out_of_the_release_json() {
        let json = r#"{"url":"x","tag_name":"v0.2.0","name":"Meadow"}"#;
        assert_eq!(field(json, "tag_name").as_deref(), Some("v0.2.0"));
    }

    #[test]
    fn an_escape_in_a_field_is_read_rather_than_ending_it() {
        let json = r#"{"name":"a \"quoted\" thing","tag_name":"v1"}"#;
        assert_eq!(field(json, "name").as_deref(), Some("a \"quoted\" thing"));
        assert_eq!(field(json, "tag_name").as_deref(), Some("v1"));
    }

    #[test]
    fn the_length_that_counts_is_the_one_after_the_redirects() {
        let headers = "HTTP/2 302\r\nlocation: https://objects.example/x\r\ncontent-length: 0\r\n\r\n\
                       HTTP/2 200\r\nContent-Length: 13043907\r\ncontent-type: application/octet-stream\r\n";
        assert_eq!(lengths(headers), Some(13_043_907));
    }

    #[test]
    fn no_length_is_none_rather_than_zero() {
        assert_eq!(
            lengths("HTTP/2 200\r\ntransfer-encoding: chunked\r\n"),
            None
        );
    }

    #[test]
    fn a_release_is_read_with_its_name_and_its_files() {
        let json = r#"{"url":"x","author":{"login":"bot"},"tag_name":"nightly","name":"nightly 2026-11-28 84c9bd8","assets":[{"name":"idyll-x86_64-unknown-linux-gnu.tar.gz","browser_download_url":"https://github.com/meadow-lang/idyll/releases/download/nightly/idyll-x86_64-unknown-linux-gnu.tar.gz"},{"name":"idyll.vsix","browser_download_url":"https://github.com/meadow-lang/idyll/releases/download/nightly/idyll.vsix"}]}"#;
        let r = Release::from_json(json).unwrap();
        assert_eq!(r.tag, "nightly");
        assert_eq!(r.name.as_deref(), Some("nightly 2026-11-28 84c9bd8"));
        assert_eq!(
            r.assets.as_deref().unwrap(),
            ["idyll-x86_64-unknown-linux-gnu.tar.gz", "idyll.vsix"]
        );
        assert!(r.may_have("idyll-x86_64-unknown-linux-gnu.tar.gz"));
        assert!(!r.may_have("idyll-aarch64-unknown-linux-gnu.tar.gz"));
        assert!(Release::tagged("v1").may_have("anything"));
    }

    #[test]
    fn an_archive_laid_out_as_idylls_unpacks_to_what_is_looked_for() {
        // Flat, as Idyll's release workflow makes it: the executable and
        // `requires`, and nothing else.
        let src = crate::scratch_dir("meadowup-archive-src").unwrap();
        let exe = crate::lang::exe("idyll");
        std::fs::write(src.join(&exe), "idyll").unwrap();
        std::fs::write(src.join("requires"), "meadow nightly 2026-11-27\n").unwrap();
        let out = crate::scratch_dir("meadowup-archive").unwrap();
        let archive = out.join("idyll-x86_64-unknown-linux-gnu.tar.gz");
        let made = Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&*src)
            .arg(&exe)
            .arg("requires")
            .status()
            .unwrap();
        assert!(made.success());
        let into = crate::scratch_dir("meadowup-archive-into").unwrap();
        unpack(&archive, &into).unwrap();
        contained(&into).unwrap();
        assert_eq!(find(&into, &exe), Some(into.join(&exe)));
        assert_eq!(
            std::fs::read_to_string(find(&into, "requires").unwrap()).unwrap(),
            "meadow nightly 2026-11-27\n"
        );
    }

    #[test]
    fn an_unpacked_archive_with_a_link_in_it_is_refused() {
        let dir = crate::scratch_dir("meadowup-contained").unwrap();
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/idyll"), "x").unwrap();
        assert!(contained(&dir).is_ok());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", dir.join("a/escape")).unwrap();
            let err = contained(&dir).unwrap_err();
            assert!(err.contains("link"), "{err}");
        }
    }

    #[test]
    fn a_field_that_is_not_there_is_none() {
        assert_eq!(field(r#"{"a":"b"}"#, "tag_name"), None);
    }

    #[test]
    fn a_tag_that_could_reach_elsewhere_is_refused() {
        assert!(valid_tag("v0.2.0"));
        assert!(valid_tag("v1.2.3"));
        assert!(!valid_tag("../../etc/passwd"));
        assert!(!valid_tag("v1/../v2"));
        assert!(!valid_tag(""));
        assert!(!valid_tag("v1 v2"));
    }
}
