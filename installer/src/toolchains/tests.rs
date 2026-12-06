//! Toolchains side by side, against releases faked from directories: a
//! scratch home each, and no network.

use super::*;
use crate::release::Release;
use crate::toolchain::{boot_name, host_name, meadow_name, rust_name};
use crate::{Scratch, bin_dir, scratch_dir};
use std::cell::RefCell;

pub(crate) const TARGET: &str = "x86_64-unknown-linux-gnu";

/// What a fake meadowup prints as its version follows the last of these in
/// its own file.
const SAYS: &str = "\n#MEADOWUP-FAKE-SAYS#";

/// A program that runs here and answers `--version` with the line after the
/// last [`SAYS`] in its own file, compiled once for every test: a copy with
/// `SAYS` and a version written on its end is a meadowup that runs and says
/// that version, as a release's would. Executables run with bytes added to
/// their end, on every system. Its bytes are kept, and the directory it was
/// built in taken away.
fn runnable() -> &'static [u8] {
    static EXE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let dir = scratch_dir("meadowup-runnable").unwrap();
        let source = dir.join("says.rs");
        let program = [
            "fn main() {",
            "    let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();",
            "    let says: &[u8] = &[10, 35, 77, 69, 65, 68, 79, 87, 85, 80, 45, 70, 65, 75, 69,",
            "        45, 83, 65, 89, 83, 35];",
            "    if std::env::args().nth(1).as_deref() != Some(\"--version\") { return; }",
            "    let at = (0..me.len().saturating_sub(says.len()))",
            "        .rev()",
            "        .find(|&i| &me[i..i + says.len()] == says);",
            "    let Some(at) = at else { std::process::exit(1) };",
            "    let rest = &me[at + says.len()..];",
            "    let line = rest.split(|b| *b == 10).next().unwrap_or(&[]);",
            "    println!(\"{}\", String::from_utf8_lossy(line));",
            "}",
        ]
        .join("\n");
        assert_eq!(
            SAYS.as_bytes(),
            [
                10, 35, 77, 69, 65, 68, 79, 87, 85, 80, 45, 70, 65, 75, 69, 45, 83, 65, 89, 83, 35
            ]
        );
        std::fs::write(&source, program).unwrap();
        let exe = dir.join(exe("says"));
        let out = std::process::Command::new(std::env::var("RUSTC").unwrap_or("rustc".into()))
            .arg("--edition=2021")
            .arg("-Cdebuginfo=0")
            .arg("-o")
            .arg(&exe)
            .arg(&source)
            .output()
            .expect("rustc runs, to build a fake meadowup");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::read(&exe).unwrap()
    })
}

/// A meadowup that runs and says `said` of its version, at `path`; `build`
/// makes its bytes its own, as two nightlies of one version differ.
pub(crate) fn fake_meadowup(path: &Path, said: &str, build: &str) {
    let mut bytes = runnable().to_vec();
    bytes.extend_from_slice(format!("{SAYS}{said}\n{build}").as_bytes());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    toolchain::make_runnable(path);
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Releases that are directories, as a release's archive would unpack.
#[derive(Default)]
pub(crate) struct Fake {
    dir: Option<Scratch>,
    /// (repo, release, whether it is `/releases/latest`, its files)
    releases: RefCell<Vec<(String, Release, bool, PathBuf)>>,
    fetched: RefCell<Vec<String>>,
    /// Files a release holds beside its language's archive: (repo, tag,
    /// asset, its files), the asset a tool's archive or a file on its own.
    attached: RefCell<Vec<(String, String, String, PathBuf)>>,
    /// What every lookup of a tag answers instead, while it is set: GitHub
    /// refusing, or a release that is not there.
    failing: RefCell<Option<LookupError>>,
}

impl Fake {
    pub(crate) fn new() -> Fake {
        Fake {
            dir: Some(scratch_dir("meadowup-fake").unwrap()),
            ..Fake::default()
        }
    }

    /// Publish a release of `lang`, replacing one with the same tag, as a
    /// moving tag is: its files are made by `make` in a directory of their
    /// own.
    fn publish(
        &self,
        lang: Lang,
        tag: &str,
        name: Option<&str>,
        latest: bool,
        make: impl FnOnce(&Path),
    ) {
        let n = self.releases.borrow().len();
        let files = self.dir.as_ref().unwrap().join(format!("r{n}"));
        std::fs::create_dir_all(&files).unwrap();
        make(&files);
        let mut all = self.releases.borrow_mut();
        all.retain(|(repo, r, _, _)| !(repo == lang.repo() && r.tag == tag));
        self.attached
            .borrow_mut()
            .retain(|(repo, t, _, _)| !(repo == lang.repo() && t == tag));
        if latest {
            for r in all.iter_mut().filter(|r| r.0 == lang.repo()) {
                r.2 = false;
            }
        }
        all.push((
            lang.repo().to_string(),
            Release {
                tag: tag.to_string(),
                name: name.map(str::to_string),
                assets: Some(vec![lang.asset(TARGET)]),
            },
            latest,
            files,
        ));
    }

    pub(crate) fn meadow(&self, tag: &str, name: Option<&str>, latest: bool) {
        let said = name.unwrap_or(tag).to_string();
        self.publish(Lang::Meadow, tag, name, latest, |d| {
            meadow_archive(d, &said)
        });
    }

    /// Give the release `tag` of `lang`'s repository `lang`'s asset too,
    /// its files made by `make`: a tool published beside its language.
    pub(crate) fn attach(&self, lang: Lang, tag: &str, make: impl FnOnce(&Path)) {
        self.attach_as(lang, tag, &lang.asset(TARGET), make);
    }

    /// Give the release `tag` of `lang`'s repository the file `asset`, its
    /// files made by `make`: a build for another machine, say.
    pub(crate) fn attach_as(&self, lang: Lang, tag: &str, asset: &str, make: impl FnOnce(&Path)) {
        let n = self.attached.borrow().len();
        let files = self.dir.as_ref().unwrap().join(format!("a{n}"));
        std::fs::create_dir_all(&files).unwrap();
        make(&files);
        let asset = asset.to_string();
        let mut all = self.releases.borrow_mut();
        let (_, release, _, _) = all
            .iter_mut()
            .find(|(repo, r, _, _)| repo == lang.repo() && r.tag == tag)
            .expect("a tool is attached to a release published already");
        release
            .assets
            .get_or_insert_with(Vec::new)
            .push(asset.clone());
        self.attached
            .borrow_mut()
            .push((lang.repo().to_string(), tag.to_string(), asset, files));
    }

    /// The release `tag` of meadow holds meadow-fmt, saying `said`.
    pub(crate) fn meadow_fmt(&self, tag: &str, said: &str) {
        let said = said.to_string();
        self.attach(Lang::MeadowFmt, tag, |d| {
            write(&d.join(exe("meadow-fmt")), &format!("meadow-fmt {said}"))
        });
    }

    /// The release `tag` of meadow holds meadowup on its own: one that runs
    /// and says it is `meadowup <version>`, its bytes its release's own.
    pub(crate) fn meadowup(&self, tag: &str, version: &str) {
        let n = self.attached.borrow().len();
        self.meadowup_saying(tag, &format!("meadowup {version}"), &format!("{tag} {n}"));
    }

    /// The release `tag` of meadow holds, as its meadowup on its own, a
    /// program that says `said` of its version, its bytes made its own by
    /// `build`.
    pub(crate) fn meadowup_saying(&self, tag: &str, said: &str, build: &str) {
        self.attach(Lang::Meadowup, tag, |d| {
            fake_meadowup(&d.join("meadowup"), said, build)
        });
    }

    /// What was fetched or downloaded, as `<repo> <tag>`.
    pub(crate) fn fetched(&self) -> Vec<String> {
        self.fetched.borrow().clone()
    }

    pub(crate) fn idyll(&self, tag: &str, name: &str, requires: Option<&str>) {
        let said = name.to_string();
        let requires = requires.map(str::to_string);
        self.publish(Lang::Idyll, tag, Some(name), tag != NIGHTLY_TAG, |d| {
            write(&d.join(exe("idyll")), &format!("idyll {said}"));
            if let Some(r) = requires {
                write(&d.join("requires"), &r);
            }
        });
    }
}

impl Releases for Fake {
    fn lookup(&self, repo: &str, tag: Option<&str>) -> Result<Release, LookupError> {
        if let Some(e) = self.failing.borrow().clone() {
            return Err(e);
        }
        self.releases
            .borrow()
            .iter()
            .find(|(r, rel, latest, _)| {
                r == repo
                    && match tag {
                        Some(t) => rel.tag == t,
                        None => *latest,
                    }
            })
            .map(|(_, rel, _, _)| rel.clone())
            .ok_or_else(|| LookupError::Missing(format!("no release {tag:?} of {repo}")))
    }

    fn fetch(
        &self,
        repo: &str,
        tag: &str,
        asset: &str,
        progress: &mut dyn FnMut(Download),
    ) -> Result<Scratch, String> {
        let all = self.releases.borrow();
        let (_, release, _, files) = all
            .iter()
            .find(|(r, rel, _, _)| r == repo && rel.tag == tag)
            .ok_or_else(|| format!("no release {tag} of {repo}"))?;
        // The language's own archive, or a tool's attached beside it.
        let attached = self.attached.borrow();
        let files = if asset
            == Lang::all()
                .find(|l| l.repo() == repo)
                .unwrap()
                .asset(TARGET)
        {
            files
        } else {
            &attached
                .iter()
                .find(|(r, t, a, _)| r == repo && t == tag && a == asset)
                .ok_or_else(|| format!("the {tag} release of {repo} holds no {asset}"))?
                .3
        };
        assert!(release.may_have(asset), "{asset} fetched, not listed");
        self.fetched.borrow_mut().push(format!("{repo} {tag}"));
        progress(Download::Started(Some(100)));
        progress(Download::Got(50));
        let into = scratch_dir("meadowup-fetched").unwrap();
        toolchain::copy_dir(files, &into)?;
        progress(Download::Finished(100));
        Ok(into)
    }

    fn download(
        &self,
        repo: &str,
        tag: &str,
        asset: &str,
        progress: &mut dyn FnMut(Download),
    ) -> Result<(Scratch, PathBuf), String> {
        self.download_attached(repo, tag, asset, progress)
    }
}

impl Fake {
    /// A file on its own attached to a release, as `Releases::download`
    /// answers it.
    fn download_attached(
        &self,
        repo: &str,
        tag: &str,
        asset: &str,
        progress: &mut dyn FnMut(Download),
    ) -> Result<(Scratch, PathBuf), String> {
        let attached = self.attached.borrow();
        let (_, _, _, files) = attached
            .iter()
            .find(|(r, t, a, _)| r == repo && t == tag && a == asset)
            .ok_or_else(|| format!("the {tag} release of {repo} holds no {asset}"))?;
        self.fetched.borrow_mut().push(format!("{repo} {tag}"));
        progress(Download::Started(Some(10)));
        let into = scratch_dir("meadowup-downloaded").unwrap();
        let file = into.join(asset);
        let only = std::fs::read_dir(files).unwrap().next().unwrap().unwrap();
        std::fs::copy(only.path(), &file).unwrap();
        progress(Download::Finished(10));
        Ok((into, file))
    }
}

/// A MeadowBoot release's archive, its files saying which release it is.
fn meadow_archive(dir: &Path, said: &str) {
    let root = dir.join("meadow-bundle");
    write(&root.join(boot_name()), &format!("boot {said}"));
    write(&root.join(meadow_name()), &format!("rust {said}"));
    write(&root.join(host_name()), &format!("host {said}"));
    write(&root.join(crate::up_name()), "meadowup");
    write(&root.join("lib/Std/src/Prelude.mw"), said);
}

/// A home, and a manager of it whose notes are kept.
struct Home {
    home: Scratch,
    notes: Vec<Note>,
}

impl Home {
    fn new(which: &str) -> Home {
        Home {
            home: scratch_dir(&format!("meadowup-home-{which}")).unwrap(),
            notes: Vec::new(),
        }
    }

    fn run<T>(&mut self, fake: &Fake, f: impl FnOnce(&mut Manager) -> T) -> T {
        let home = self.home.to_path_buf();
        let notes = &mut self.notes;
        let mut say = |n: Note| notes.push(n);
        let mut m = Manager::new(home, TARGET, fake, &mut say);
        f(&mut m)
    }

    fn install(
        &mut self,
        fake: &Fake,
        lang: Lang,
        wanted: Option<&str>,
    ) -> Result<Outcome, String> {
        let req = Request {
            wanted: wanted.map(str::to_string),
            ..Request::new(lang)
        };
        self.run(fake, |m| m.install(&req))
    }

    fn update(&mut self, fake: &Fake, lang: Lang) -> Result<Outcome, String> {
        let req = Request {
            updating: true,
            ..Request::new(lang)
        };
        self.run(fake, |m| m.install(&req))
    }

    fn bin(&self) -> PathBuf {
        bin_dir(&self.home)
    }

    fn names(&self, lang: Lang) -> Vec<String> {
        installed(&self.home, lang)
            .into_iter()
            .map(|b| b.name)
            .collect()
    }

    fn default_name(&self, lang: Lang) -> Option<String> {
        default_build(&self.home, lang).map(|b| b.name)
    }

    fn said(&self) -> String {
        self.notes
            .iter()
            .filter_map(|n| match n {
                Note::Info(s) | Note::Warn(s) => Some(s.as_str()),
                Note::Download(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

const NIGHTLY_A: &str = "nightly 2026-11-28 84c9bd8";
const NIGHTLY_B: &str = "nightly 2026-11-29 0adc4ed";

#[test]
fn toolchains_are_named_for_what_they_were_built_from() {
    assert_eq!(toolchain_name("v0.4.0", Some("v0.4.0")), "stable-0.4.0");
    assert_eq!(toolchain_name("v0.4.0", None), "stable-0.4.0");
    assert_eq!(
        toolchain_name("nightly", Some(NIGHTLY_A)),
        "nightly-2026-11-28-84c9bd8"
    );
    assert_eq!(
        toolchain_name(
            "v0.1.0-alpha",
            Some("stable 0.1.0-alpha 2026-11-30 0adc4ed")
        ),
        "stable-0.1.0-alpha-2026-11-30-0adc4ed"
    );
    assert_eq!(
        toolchain_name("meadowboot-v0.1.0-pre.4", Some("MeadowBoot 0.1.0-pre.4")),
        "meadowboot-v0.1.0-pre.4"
    );
    let d = dated("stable 0.1.0-alpha 2026-11-30 0adc4ed").unwrap();
    assert_eq!(
        (d.channel, d.version, d.date, d.commit),
        ("stable", Some("0.1.0-alpha"), "2026-11-30", "0adc4ed")
    );
    assert_eq!(dated("Meadow 0.4.0"), None);
    assert_eq!(dated("nightly someday 84c9bd8"), None);
    for bad in ["", "..", "a/b", ".hidden", "default", "channel", "a b"] {
        assert!(!valid_name(bad), "{bad:?}");
    }
}

#[test]
fn a_meadow_is_installed_under_toolchains_and_copied_into_bin_as_before() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("layout");
    let out = h.install(&fake, Lang::Meadow, None).unwrap();
    assert!(out.changed && out.build.default && out.meadowup);
    assert_eq!(out.build.name, "stable-0.4.0");

    let kept = toolchain_dir(&h.home, Lang::Meadow, "stable-0.4.0");
    let bin = h.bin();
    // bin is laid out as it always was: MeadowBoot as `meadow`, the rest
    // beside it, and meadowup.
    assert_eq!(read(&bin.join(meadow_name())), "boot v0.4.0");
    assert_eq!(read(&bin.join(rust_name())), "rust v0.4.0");
    assert_eq!(read(&bin.join(host_name())), "host v0.4.0");
    assert_eq!(read(&bin.join("lib/Std/src/Prelude.mw")), "v0.4.0");
    assert_eq!(read(&bin.join(crate::up_name())), "meadowup");
    // And it is a copy, never a link, of what is kept.
    let meta = std::fs::symlink_metadata(bin.join(meadow_name())).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(read(&kept.join(meadow_name())), "boot v0.4.0");
    assert!(
        !kept.join(crate::up_name()).exists(),
        "meadowup is bin's alone"
    );
    // The record in home is the toolchain's.
    assert_eq!(
        read(&crate::provenance_file(&h.home)),
        read(&kept.join(crate::RECORD))
    );
    assert_eq!(
        crate::provenance(&h.home),
        Some(Provenance::Release("v0.4.0".into()))
    );
    assert!(crate::recorded_whole(&h.home));
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Stable);
    // Nothing else of bin's is new.
    let mut in_bin: Vec<String> = std::fs::read_dir(&bin)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    in_bin.sort();
    let mut expected = vec![
        meadow_name(),
        rust_name(),
        host_name().to_string(),
        "lib".to_string(),
        crate::up_name().to_string(),
    ];
    expected.sort();
    assert_eq!(in_bin, expected);
}

#[test]
fn installing_another_keeps_the_first_beside_it_and_default_goes_back() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    let mut h = Home::new("side");
    h.install(&fake, Lang::Meadow, None).unwrap();
    let out = h.install(&fake, Lang::Meadow, Some("nightly")).unwrap();
    assert_eq!(out.build.name, "nightly-2026-11-28-84c9bd8");
    assert_eq!(
        h.names(Lang::Meadow),
        ["nightly-2026-11-28-84c9bd8", "stable-0.4.0"]
    );
    assert_eq!(
        h.default_name(Lang::Meadow).unwrap(),
        "nightly-2026-11-28-84c9bd8"
    );
    assert_eq!(
        read(&h.bin().join(meadow_name())),
        format!("boot {NIGHTLY_A}")
    );
    // As before, installing a channel follows it.
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Nightly);

    // A channel as the default: the newest of it installed, with nothing
    // downloaded.
    let before = fake.fetched.borrow().len();
    let made = h
        .run(&fake, |m| m.set_default(Lang::Meadow, "stable"))
        .unwrap();
    assert_eq!(made.unwrap().name, "stable-0.4.0");
    assert_eq!(fake.fetched.borrow().len(), before);
    assert_eq!(read(&h.bin().join(meadow_name())), "boot v0.4.0");
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Stable);

    // And by name.
    h.run(&fake, |m| {
        m.set_default(Lang::Meadow, "nightly-2026-11-28-84c9bd8")
    })
    .unwrap();
    assert_eq!(
        read(&h.bin().join(meadow_name())),
        format!("boot {NIGHTLY_A}")
    );
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Nightly);
    let err = h
        .run(&fake, |m| m.set_default(Lang::Meadow, "stable-9.9.9"))
        .unwrap_err();
    assert!(
        err.contains("there are nightly-2026-11-28-84c9bd8, stable-0.4.0"),
        "{err}"
    );
}

#[test]
fn a_channel_with_nothing_installed_is_followed_as_before() {
    let fake = Fake::new();
    let mut h = Home::new("follow");
    let made = h
        .run(&fake, |m| m.set_default(Lang::Meadow, "nightly"))
        .unwrap();
    assert_eq!(made, None);
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Nightly);
    assert_eq!(crate::channel(&h.home), Channel::Nightly);
    assert!(
        h.said()
            .contains("`meadowup update` installs its newest build")
    );
}

#[test]
fn a_nightly_is_unchanged_by_its_commit_and_an_update_replaces_it() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    let mut h = Home::new("nightly");
    h.install(&fake, Lang::Meadow, Some("nightly")).unwrap();

    let again = h.update(&fake, Lang::Meadow).unwrap();
    assert!(!again.changed, "the same commit was installed again");
    assert_eq!(fake.fetched.borrow().len(), 1);

    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_B), false);
    let out = h.update(&fake, Lang::Meadow).unwrap();
    assert!(out.changed);
    assert_eq!(out.removed, ["nightly-2026-11-28-84c9bd8"]);
    assert_eq!(h.names(Lang::Meadow), ["nightly-2026-11-29-0adc4ed"]);
    assert_eq!(
        read(&h.bin().join(meadow_name())),
        format!("boot {NIGHTLY_B}")
    );
}

#[test]
fn an_install_from_before_is_the_default_and_is_kept_when_another_replaces_it() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    let mut h = Home::new("legacy");
    // What a meadowup before toolchains side by side leaves.
    let bin = h.bin();
    write(&bin.join(meadow_name()), "boot old");
    write(&bin.join(rust_name()), "rust old");
    write(&bin.join(host_name()), "host old");
    write(&bin.join("lib/Std/src/Prelude.mw"), "old");
    crate::record(&h.home, &Provenance::Release("v0.3.0".into())).unwrap();

    let all = installed(&h.home, Lang::Meadow);
    assert_eq!(all.len(), 1);
    assert!(all[0].default && all[0].legacy());
    assert_eq!(all[0].name, "stable-0.3.0");
    assert_eq!(all[0].version().as_deref(), Some("0.3.0"));
    assert_eq!(all[0].channel(), Some(Channel::Stable));
    assert!(
        !toolchains_dir(&h.home).exists(),
        "listing changed the home"
    );

    h.install(&fake, Lang::Meadow, Some("nightly")).unwrap();
    assert_eq!(
        h.names(Lang::Meadow),
        ["nightly-2026-11-28-84c9bd8", "stable-0.3.0"]
    );
    let kept = toolchain_dir(&h.home, Lang::Meadow, "stable-0.3.0");
    assert_eq!(read(&kept.join(meadow_name())), "boot old");
    assert_eq!(read(&kept.join("lib/Std/src/Prelude.mw")), "old");
    h.run(&fake, |m| m.set_default(Lang::Meadow, "stable-0.3.0"))
        .unwrap();
    assert_eq!(read(&h.bin().join(meadow_name())), "boot old");
    assert_eq!(read(&h.bin().join(rust_name())), "rust old");
}

#[test]
fn an_update_of_an_install_from_before_replaces_it_as_it_always_did() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("legacy-update");
    write(&h.bin().join(meadow_name()), "rust old");
    crate::record(&h.home, &Provenance::Release("v0.3.0".into())).unwrap();
    let out = h.update(&fake, Lang::Meadow).unwrap();
    assert!(out.changed);
    assert_eq!(h.names(Lang::Meadow), ["stable-0.4.0"]);
    assert_eq!(read(&h.bin().join(meadow_name())), "boot v0.4.0");
}

#[test]
fn an_install_from_before_that_is_this_release_is_unchanged() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("legacy-same");
    write(&h.bin().join(meadow_name()), "boot v0.4.0");
    crate::record(&h.home, &Provenance::Release("v0.4.0".into())).unwrap();
    let out = h.update(&fake, Lang::Meadow).unwrap();
    assert!(!out.changed);
    assert!(fake.fetched.borrow().is_empty());

    // But one an older meadowup installed, the Rust compiler alone, is not.
    let mut h = Home::new("legacy-partial");
    write(&h.bin().join(meadow_name()), "rust v0.4.0");
    std::fs::write(
        crate::provenance_file(&h.home),
        "release v0.4.0\n# Written by meadowup: where the installed toolchain came from.\n",
    )
    .unwrap();
    assert!(h.update(&fake, Lang::Meadow).unwrap().changed);
}

#[test]
fn a_bin_an_older_meadowup_replaced_is_not_taken_for_the_toolchain_it_was() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("stale");
    h.install(&fake, Lang::Meadow, None).unwrap();
    // An older meadowup installs 0.3.0 over it, knowing nothing of
    // toolchains/.
    write(&h.bin().join(meadow_name()), "rust v0.3.0");
    crate::record(&h.home, &Provenance::Release("v0.3.0".into())).unwrap();
    let all = installed(&h.home, Lang::Meadow);
    let default: Vec<_> = all.iter().filter(|b| b.default).collect();
    assert_eq!(default.len(), 1);
    assert!(default[0].legacy());
    assert_eq!(default[0].name, "stable-0.3.0");
}

#[test]
fn idyll_with_no_meadow_at_all_brings_a_nightly_one_as_the_default() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27\n"),
    );
    let mut h = Home::new("idyll-bare");
    let out = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    assert_eq!(out.build.name, "nightly-2026-11-30-1234abc");
    assert_eq!(out.also.len(), 1);
    assert_eq!(out.also[0].name, "nightly-2026-11-28-84c9bd8");
    assert_eq!(
        h.default_name(Lang::Meadow).unwrap(),
        "nightly-2026-11-28-84c9bd8"
    );
    // There was no meadow, so this one follows the channel that met it.
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Nightly);
    assert_eq!(channel(&h.home, Lang::Idyll), Channel::Nightly);

    let bin = h.bin();
    assert_eq!(
        read(&bin.join(exe("idyll"))),
        "idyll nightly 2026-11-30 1234abc"
    );
    let link = read(&bin.join("idyll.meadow"));
    let first = link.lines().next().unwrap();
    assert_eq!(Path::new(first), absolute(&bin.join(meadow_name())));
    assert!(Path::new(first).is_absolute());
    assert!(link.lines().nth(1).unwrap().starts_with('#'), "{link}");
    let kept = toolchain_dir(&h.home, Lang::Idyll, "nightly-2026-11-30-1234abc");
    assert_eq!(read(&kept.join("idyll.meadow")), link);
    assert_eq!(read(&kept.join("requires")), "meadow nightly 2026-11-27\n");
    assert!(!bin.join("requires").exists());
}

#[test]
fn idyll_does_not_take_the_place_of_the_meadow_a_person_chose() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        Some("meadow 0.5.0\nmeadow nightly 2026-11-27\n"),
    );
    let mut h = Home::new("idyll-beside");
    h.install(&fake, Lang::Meadow, None).unwrap();
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();

    // The stable 0.4.0 the person had stays the default, and on stable.
    assert_eq!(h.default_name(Lang::Meadow).unwrap(), "stable-0.4.0");
    assert_eq!(read(&h.bin().join(meadow_name())), "boot v0.4.0");
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Stable);
    assert!(h.said().contains("which stays the default"), "{}", h.said());
    // And Idyll is pointed at the nightly installed for it.
    let nightly = toolchain_dir(&h.home, Lang::Meadow, "nightly-2026-11-28-84c9bd8");
    assert_eq!(
        linked_meadow(&h.bin(), Lang::Idyll).unwrap(),
        absolute(&nightly.join(meadow_name()))
    );

    // Until the default meets it: then the one in bin.
    h.run(&fake, |m| m.set_default(Lang::Meadow, "nightly"))
        .unwrap();
    assert_eq!(
        linked_meadow(&h.bin(), Lang::Idyll).unwrap(),
        absolute(&h.bin().join(meadow_name()))
    );

    // A second idyll install finds the meadow it needs already here.
    let fetched = fake.fetched.borrow().len();
    let out = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    assert!(!out.changed);
    assert_eq!(fake.fetched.borrow().len(), fetched);
}

#[test]
fn idyll_that_no_meadow_release_meets_installs_nothing() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-11-30 1234abc",
        Some("meadow 0.5.0\n"),
    );
    let mut h = Home::new("idyll-unmet");
    let err = h.install(&fake, Lang::Idyll, None).unwrap_err();
    assert!(err.contains("needs meadow 0.5.0"), "{err}");
    assert!(err.contains("the newest stable meadow is 0.4.0"), "{err}");
    assert!(h.names(Lang::Idyll).is_empty());
    assert!(h.names(Lang::Meadow).is_empty());
    let left: Vec<_> = std::fs::read_dir(lang_dir(&h.home, Lang::Idyll))
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "left behind: {left:?}");
    assert!(!h.bin().join(exe("idyll")).exists());
}

#[test]
fn idyll_stable_is_unchanged_by_its_commit_not_its_version() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27"),
    );
    let mut h = Home::new("idyll-stable");
    h.install(&fake, Lang::Idyll, None).unwrap();
    assert!(!h.update(&fake, Lang::Idyll).unwrap().changed);
    // The tag moves to another commit, the version the same.
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-12-02 5678def",
        Some("meadow nightly 2026-11-27"),
    );
    let out = h.update(&fake, Lang::Idyll).unwrap();
    assert!(out.changed);
    assert_eq!(out.build.name, "stable-0.1.0-alpha-2026-12-02-5678def");
    assert_eq!(out.removed, ["stable-0.1.0-alpha-2026-11-30-1234abc"]);
}

#[test]
fn idyll_is_not_built_for_arm_windows_or_android_and_an_experimental_gap_is_explained() {
    let fake = Fake::new();
    let home = scratch_dir("meadowup-home-targets").unwrap();
    let mut say = |_: Note| {};
    let mut m = Manager::new(
        home.to_path_buf(),
        "aarch64-pc-windows-msvc",
        &fake,
        &mut say,
    );
    let err = m.install(&Request::new(Lang::Idyll)).unwrap_err();
    assert!(err.contains("ARM Windows"), "{err}");

    // A release without the experimental build.
    fake.publish(
        Lang::Idyll,
        NIGHTLY_TAG,
        Some("nightly 2026-11-30 1234abc"),
        false,
        |_| {},
    );
    let mut say = |_: Note| {};
    let mut m = Manager::new(home.to_path_buf(), "x86_64-apple-darwin", &fake, &mut say);
    let err = m
        .install(&Request {
            wanted: Some("nightly".into()),
            ..Request::new(Lang::Idyll)
        })
        .unwrap_err();
    assert!(
        err.contains("has no build for x86_64-apple-darwin"),
        "{err}"
    );
    assert!(err.contains("experimental"), "{err}");
}

#[test]
fn remove_takes_away_what_is_not_needed_and_refuses_what_is() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27"),
    );
    let mut h = Home::new("remove");
    h.install(&fake, Lang::Meadow, None).unwrap();
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();

    let err = h
        .run(&fake, |m| m.remove(Lang::Meadow, "stable-0.4.0", false))
        .unwrap_err();
    assert!(err.contains("is the default"), "{err}");
    let err = h
        .run(&fake, |m| {
            m.remove(Lang::Meadow, "nightly-2026-11-28-84c9bd8", false)
        })
        .unwrap_err();
    assert!(
        err.contains("idyll nightly-2026-11-30-1234abc needs"),
        "{err}"
    );
    let err = h
        .run(&fake, |m| m.remove(Lang::Meadow, "../bin", false))
        .unwrap_err();
    assert!(err.contains("no meadow toolchain called"), "{err}");
    assert!(h.bin().join(meadow_name()).exists());

    // Forced, Idyll is told there is no meadow for it.
    h.run(&fake, |m| {
        m.remove(Lang::Meadow, "nightly-2026-11-28-84c9bd8", true)
    })
    .unwrap();
    assert_eq!(h.names(Lang::Meadow), ["stable-0.4.0"]);
    assert!(
        h.said().contains("which no installed meadow is"),
        "{}",
        h.said()
    );

    // Idyll's default goes, and out of bin with it.
    h.run(&fake, |m| {
        m.remove(Lang::Idyll, "nightly-2026-11-30-1234abc", false)
    })
    .unwrap();
    assert!(h.names(Lang::Idyll).is_empty());
    assert!(!h.bin().join(exe("idyll")).exists());
    assert!(!h.bin().join("idyll.meadow").exists());
    assert!(h.bin().join(meadow_name()).exists());
}

#[test]
fn a_local_install_is_local_and_the_default() {
    let fake = Fake::new();
    let mut h = Home::new("local");
    let from = scratch_dir("meadowup-from").unwrap();
    write(&from.join(meadow_name()), "rust local");
    write(&from.join(crate::up_name()), "meadowup local");
    let req = Request {
        from: Some(from.to_path_buf()),
        ..Request::new(Lang::Meadow)
    };
    let out = h.run(&fake, |m| m.install(&req)).unwrap();
    assert_eq!(out.build.name, "local");
    assert!(out.meadowup);
    assert_eq!(crate::provenance(&h.home), Some(Provenance::Local));
    assert_eq!(read(&h.bin().join(meadow_name())), "rust local");
    assert_eq!(read(&h.bin().join(crate::up_name())), "meadowup local");
    assert!(fake.fetched.borrow().is_empty());
    // The caller's directory is left as it was.
    assert!(from.join(meadow_name()).is_file());
}

#[test]
fn a_meadow_nightly_from_before_is_named_by_what_it_says_of_itself() {
    assert_eq!(
        nightly_of_version("meadow 0.5.0-nightly (2026-11-28 84c9bd8)"),
        Some(("2026-11-28".into(), "84c9bd8".into()))
    );
    assert_eq!(nightly_of_version("meadow 0.4.0"), None);
}

#[test]
fn a_name_a_file_system_takes_for_something_else_is_no_toolchains() {
    for good in [
        "stable-0.4.0",
        "nightly-2026-11-28-84c9bd8",
        "local",
        "legacy-nightly",
        "console",
        "com10",
        "auxiliary-1",
    ] {
        assert!(valid_name(good), "{good:?}");
    }
    for bad in [
        "CON",
        "con",
        "nul.txt",
        "Aux.tar.gz",
        "PRN",
        "COM1",
        "com9.x",
        "LPT3",
        "lpt1.old",
        "trailing.",
        "Default",
        "CHANNEL",
        "Toolchain",
        "nightly",
        "Stable",
        "stable-0.4.0.old",
        ".stable-0.4.0.old-0123",
        ".hidden",
    ] {
        assert!(!valid_name(bad), "{bad:?}");
    }
}

#[test]
fn a_legacy_nightly_with_no_name_is_not_a_toolchain_called_nightly() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("legacy-nightly");
    // A file that says nothing of its version, as a nightly from before
    // records named their builds.
    write(&h.bin().join(meadow_name()), "rust old nightly");
    crate::record(&h.home, &Provenance::Release(NIGHTLY_TAG.into())).unwrap();
    let all = installed(&h.home, Lang::Meadow);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "legacy-nightly");
    assert!(valid_name(&all[0].name));

    // And it is kept under that name when another takes its place.
    h.install(&fake, Lang::Meadow, Some("0.4.0")).unwrap();
    assert_eq!(h.names(Lang::Meadow), ["legacy-nightly", "stable-0.4.0"]);
    assert_eq!(
        read(&toolchain_dir(&h.home, Lang::Meadow, "legacy-nightly").join(meadow_name())),
        "rust old nightly"
    );
}

#[test]
fn what_was_put_aside_to_be_removed_is_never_a_toolchain_and_goes_later() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("aside");
    h.install(&fake, Lang::Meadow, None).unwrap();
    let dir = lang_dir(&h.home, Lang::Meadow);
    // What a delete that failed leaves: a meadowup before this one's
    // `<name>.old`, and this one's hidden name.
    let hidden = ".stable-0.3.0.old-0123456789abcdef0123456789abcdef";
    for left in ["stable-0.4.0.old", hidden] {
        write(&dir.join(left).join(meadow_name()), "boot left");
        write(&dir.join(left).join(crate::RECORD), "release v0.4.0\n");
    }
    // And what is only like it, which is not meadowup's to take.
    for mine in [".stable-0.3.0.old-mine", ".notes.old", "CON.old"] {
        write(&dir.join(mine).join("data"), "mine");
    }
    assert_eq!(h.names(Lang::Meadow), ["stable-0.4.0"]);
    // Nor picked as a channel's newest.
    let made = h
        .run(&fake, |m| m.set_default(Lang::Meadow, "stable"))
        .unwrap();
    assert_eq!(made.unwrap().name, "stable-0.4.0");
    // The next run that changes anything removes them, as nothing holds
    // them now.
    assert!(!dir.join("stable-0.4.0.old").exists());
    assert!(!dir.join(hidden).exists());
    for mine in [".stable-0.3.0.old-mine", ".notes.old", "CON.old"] {
        assert!(dir.join(mine).join("data").is_file(), "{mine} was taken");
    }

    // Taking a toolchain away leaves nothing of it that could be taken for
    // a toolchain.
    let mut h = Home::new("aside-remove");
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    h.install(&fake, Lang::Meadow, Some("nightly")).unwrap();
    h.install(&fake, Lang::Meadow, Some("0.4.0")).unwrap();
    h.run(&fake, |m| {
        m.remove(Lang::Meadow, "nightly-2026-11-28-84c9bd8", false)
    })
    .unwrap();
    let left: Vec<String> = std::fs::read_dir(lang_dir(&h.home, Lang::Meadow))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        left.iter().all(|n| n == "stable-0.4.0" || n == "default"),
        "{left:?}"
    );
}

#[test]
fn the_newest_of_builds_alike_is_the_same_whatever_order_they_come_in() {
    let build = |name: &str| Build {
        lang: Lang::Meadow,
        name: name.to_string(),
        record: Some(Record {
            provenance: Provenance::Release("v0.4.0".into()),
            name: None,
            whole: true,
        }),
        dir: None,
        default: false,
    };
    let a = build("stable-0.4.0");
    let b = build("stable-0.4.0-copy");
    assert_eq!(newest([&a, &b].into_iter()).unwrap().name, b.name);
    assert_eq!(newest([&b, &a].into_iter()).unwrap().name, b.name);
}

#[cfg(unix)]
#[test]
fn a_toolchain_whose_files_cannot_all_be_deleted_is_said_to_be_left() {
    use std::os::unix::fs::PermissionsExt;
    let fake = Fake::new();
    fake.idyll(NIGHTLY_TAG, "nightly 2026-11-30 1234abc", None);
    let mut h = Home::new("busy");
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    // A directory whose entries cannot be deleted stands for a program that
    // is running on Windows.
    let dir = toolchain_dir(&h.home, Lang::Idyll, "nightly-2026-11-30-1234abc");
    write(&dir.join("held/file"), "x");
    std::fs::set_permissions(dir.join("held"), std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::remove_file(dir.join("held/file")).is_ok() {
        crate::skipped("no permission stops what runs as root");
        return;
    }
    h.run(&fake, |m| {
        m.remove(Lang::Idyll, "nightly-2026-11-30-1234abc", false)
    })
    .unwrap();
    assert!(h.names(Lang::Idyll).is_empty());
    assert!(h.said().contains("still running"), "{}", h.said());
    assert!(!h.said().contains("removed idyll"), "{}", h.said());
    // What is left is hidden, and goes once it can.
    let lang = lang_dir(&h.home, Lang::Idyll);
    let aside: Vec<PathBuf> = std::fs::read_dir(&lang)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with('.'))
        .collect();
    assert_eq!(aside.len(), 1, "{aside:?}");
    std::fs::set_permissions(
        aside[0].join("held"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    h.run(&fake, |m| m.set_default(Lang::Idyll, "nightly"))
        .unwrap();
    assert!(!aside[0].exists());
}

#[test]
fn making_an_installed_meadow_the_default_writes_idylls_link_again() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27\n"),
    );
    let mut h = Home::new("relink-installed");
    h.install(&fake, Lang::Meadow, None).unwrap();
    h.install(&fake, Lang::Meadow, Some("nightly")).unwrap();
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    // The default is the nightly, which meets Idyll: the one in bin.
    assert_eq!(
        linked_meadow(&h.bin(), Lang::Idyll).unwrap(),
        absolute(&h.bin().join(meadow_name()))
    );
    // `install 0.4.0` finds it installed already, and makes it the
    // default -- which does not meet Idyll, so Idyll is pointed at the
    // nightly kept under toolchains/.
    let out = h.install(&fake, Lang::Meadow, Some("0.4.0")).unwrap();
    assert!(out.changed && out.build.default);
    assert_eq!(read(&h.bin().join(meadow_name())), "boot v0.4.0");
    let nightly = toolchain_dir(&h.home, Lang::Meadow, "nightly-2026-11-28-84c9bd8");
    let want = absolute(&nightly.join(meadow_name()));
    assert_eq!(linked_meadow(&h.bin(), Lang::Idyll).unwrap(), want);
    let kept = toolchain_dir(&h.home, Lang::Idyll, "nightly-2026-11-30-1234abc");
    assert_eq!(linked_meadow(&kept, Lang::Idyll).unwrap(), want);
}

#[test]
fn an_update_keeps_a_meadow_only_in_bin_that_an_idyll_needs() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.idyll(
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27\n"),
    );
    let mut h = Home::new("legacy-needed");
    // A nightly meadow from before toolchains side by side, in bin only.
    write(&h.bin().join(meadow_name()), "rust old nightly");
    crate::write_record(
        &crate::provenance_file(&h.home),
        &Record {
            provenance: Provenance::Release(NIGHTLY_TAG.into()),
            name: Some(NIGHTLY_A.into()),
            whole: true,
        },
    )
    .unwrap();
    // Idyll finds it will do, and installs no other.
    let out = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    assert!(out.also.is_empty());
    assert_eq!(h.names(Lang::Meadow), ["nightly-2026-11-28-84c9bd8"]);

    // An update to stable 0.4.0, which Idyll cannot run, keeps it.
    let out = h.update(&fake, Lang::Meadow).unwrap();
    assert_eq!(out.build.name, "stable-0.4.0");
    assert!(out.removed.is_empty(), "{:?}", out.removed);
    assert_eq!(
        h.names(Lang::Meadow),
        ["nightly-2026-11-28-84c9bd8", "stable-0.4.0"]
    );
    let kept = toolchain_dir(&h.home, Lang::Meadow, "nightly-2026-11-28-84c9bd8");
    assert_eq!(read(&kept.join(meadow_name())), "rust old nightly");
    assert_eq!(
        linked_meadow(&h.bin(), Lang::Idyll).unwrap(),
        absolute(&kept.join(meadow_name()))
    );
    assert!(h.said().contains("still needs it"), "{}", h.said());
}

#[test]
fn an_update_still_replaces_a_meadow_only_in_bin_that_nothing_needs() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("legacy-unneeded");
    write(&h.bin().join(meadow_name()), "rust old");
    crate::record(&h.home, &Provenance::Release("v0.3.0".into())).unwrap();
    h.update(&fake, Lang::Meadow).unwrap();
    assert_eq!(h.names(Lang::Meadow), ["stable-0.4.0"]);
}

#[test]
fn a_moving_tag_github_will_not_say_is_not_unchanged() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27"),
    );
    let mut h = Home::new("lookup-failed");
    h.install(&fake, Lang::Idyll, Some("0.1.0-alpha")).unwrap();
    h.install(&fake, Lang::Meadow, Some("0.4.0")).unwrap();
    let fetched = fake.fetched.borrow().len();

    // GitHub's rate limit: whether the tag moved is not known.
    let limit = "GitHub refused to say (403): most likely its rate limit; set GITHUB_TOKEN";
    *fake.failing.borrow_mut() = Some(LookupError::Failed(limit.into()));
    let err = h
        .install(&fake, Lang::Idyll, Some("0.1.0-alpha"))
        .unwrap_err();
    assert!(err.contains("could not tell whether"), "{err}");
    assert!(err.contains(limit), "{err}");
    assert_eq!(fake.fetched.borrow().len(), fetched);
    // A tag that does not move is the same build all the same.
    let out = h.install(&fake, Lang::Meadow, Some("0.4.0")).unwrap();
    assert!(!out.changed);

    // A tag GitHub says is not there is said to be not there.
    *fake.failing.borrow_mut() = Some(LookupError::Missing(
        "meadow-lang/idyll has published no release tagged v9.9.9".into(),
    ));
    let err = h.install(&fake, Lang::Idyll, Some("9.9.9")).unwrap_err();
    assert!(
        err.contains("has published no release tagged v9.9.9"),
        "{err}"
    );
    assert_eq!(fake.fetched.borrow().len(), fetched);

    // A lookup stopped part way (`meadowup tui`) stops the install: it is
    // not a reason to go on and download the tag regardless.
    *fake.failing.borrow_mut() = Some(LookupError::Stopped);
    let err = h.install(&fake, Lang::Meadow, Some("0.3.0")).unwrap_err();
    assert_eq!(err, "stopped");
    assert_eq!(fake.fetched.borrow().len(), fetched);
}

#[test]
fn a_release_with_no_name_is_not_the_same_as_a_build_installed_by_its_commit() {
    let have = Build::of_release(
        Lang::Idyll,
        &Release {
            tag: "v0.1.0-alpha".into(),
            name: Some("stable 0.1.0-alpha 2026-11-30 1234abc".into()),
            assets: None,
        },
    );
    assert!(!have.is(&Release::tagged("v0.1.0-alpha")));
    let nightly = Build::of_release(Lang::Idyll, &Release::tagged(NIGHTLY_TAG));
    assert!(!nightly.is(&Release::tagged(NIGHTLY_TAG)));
    let fixed = Build::of_release(Lang::Idyll, &Release::tagged("v0.1.0"));
    assert!(fixed.is(&Release::tagged("v0.1.0")));
}

#[test]
fn a_requires_file_in_utf16_is_refused_and_one_with_a_mark_read() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    let utf16: Vec<u8> = "\u{feff}meadow nightly 2026-11-27\r\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    fake.publish(
        Lang::Idyll,
        NIGHTLY_TAG,
        Some("nightly 2026-11-30 1234abc"),
        false,
        |d| {
            write(&d.join(exe("idyll")), "idyll");
            std::fs::write(d.join("requires"), &utf16).unwrap();
        },
    );
    let mut h = Home::new("requires-utf16");
    let err = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap_err();
    assert!(err.contains("UTF-16"), "{err}");
    assert!(h.names(Lang::Idyll).is_empty());
    assert!(!h.bin().join(exe("idyll")).exists());

    // With a UTF-8 mark, and the language in capitals, it is read.
    fake.publish(
        Lang::Idyll,
        NIGHTLY_TAG,
        Some("nightly 2026-11-30 1234abc"),
        false,
        |d| {
            write(&d.join(exe("idyll")), "idyll");
            write(&d.join("requires"), "\u{feff}Meadow nightly 2026-11-27\r\n");
        },
    );
    let out = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    assert_eq!(
        out.also.len(),
        1,
        "the meadow it asks for was not installed"
    );
    assert!(!h.said().contains("not understood"), "{}", h.said());
}

#[test]
fn a_requires_file_not_one_line_of_which_is_understood_is_refused() {
    let fake = Fake::new();
    fake.idyll(
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        Some("meadow >= 0.6\nmeadow nightly 2026-13-01\n"),
    );
    let mut h = Home::new("requires-ignored");
    let err = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap_err();
    assert!(err.contains("not one line"), "{err}");
    assert!(err.contains("`meadow nightly 2026-13-01`"), "{err}");
    assert!(h.names(Lang::Idyll).is_empty());
    assert!(!h.bin().join(exe("idyll")).exists());
}

#[test]
fn a_requires_file_in_latin1_is_read_for_its_ascii() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.publish(
        Lang::Idyll,
        NIGHTLY_TAG,
        Some("nightly 2026-11-30 1234abc"),
        false,
        |d| {
            write(&d.join(exe("idyll")), "idyll");
            std::fs::write(
                d.join("requires"),
                b"# Id\xe9e: what idyll needs\nmeadow nightly 2026-11-27 # caf\xe9\n",
            )
            .unwrap();
        },
    );
    let mut h = Home::new("requires-latin1");
    let out = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    assert_eq!(out.also.len(), 1, "what it asks was not read");
    assert!(!h.said().contains("not understood"), "{}", h.said());
}

#[test]
fn installing_idyll_with_a_meadow_says_the_meadows_meadowup_was_placed() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27\n"),
    );
    let mut h = Home::new("idyll-meadowup");
    let out = h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    assert_eq!(out.also.len(), 1);
    assert!(out.meadowup, "the meadow's meadowup would be overwritten");
    assert_eq!(read(&h.bin().join(crate::up_name())), "meadowup");
}

/// Releases that are archives made here, unpacked as a downloaded one is.
struct Archived {
    dir: Scratch,
    /// (repo, release, archive)
    releases: Vec<(String, Release, PathBuf)>,
}

impl Archived {
    fn new() -> Archived {
        Archived {
            dir: scratch_dir("meadowup-archived").unwrap(),
            releases: Vec::new(),
        }
    }

    /// Make the archive of a release of `lang` from what `make` puts in a
    /// directory, with the `tar` that will unpack it.
    fn publish(&mut self, lang: Lang, tag: &str, name: &str, make: impl FnOnce(&Path)) {
        let n = self.releases.len();
        let src = self.dir.join(format!("src{n}"));
        std::fs::create_dir_all(&src).unwrap();
        make(&src);
        let archive = self.dir.join(format!("r{n}.tar.gz"));
        let made = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&src)
            .arg(".")
            .status()
            .unwrap();
        assert!(made.success());
        self.releases.push((
            lang.repo().to_string(),
            Release {
                tag: tag.to_string(),
                name: Some(name.to_string()),
                assets: None,
            },
            archive,
        ));
    }
}

impl Releases for Archived {
    fn lookup(&self, repo: &str, tag: Option<&str>) -> Result<Release, LookupError> {
        self.releases
            .iter()
            .find(|(r, rel, _)| r == repo && Some(rel.tag.as_str()) == tag)
            .map(|(_, rel, _)| rel.clone())
            .ok_or_else(|| LookupError::Missing(format!("no release {tag:?} of {repo}")))
    }

    fn fetch(
        &self,
        repo: &str,
        tag: &str,
        _asset: &str,
        _progress: &mut dyn FnMut(Download),
    ) -> Result<Scratch, String> {
        let (_, _, archive) = self
            .releases
            .iter()
            .find(|(r, rel, _)| r == repo && rel.tag == tag)
            .ok_or_else(|| format!("no release {tag} of {repo}"))?;
        let into = scratch_dir("meadowup-unpacked")?;
        crate::release::open(archive, &into)?;
        Ok(into)
    }
}

#[test]
fn an_idyll_and_its_meadow_are_installed_from_real_archives() {
    let mut rel = Archived::new();
    rel.publish(Lang::Meadow, NIGHTLY_TAG, NIGHTLY_A, |d| {
        meadow_archive(d, NIGHTLY_A)
    });
    rel.publish(
        Lang::Idyll,
        NIGHTLY_TAG,
        "nightly 2026-11-30 1234abc",
        |d| {
            write(&d.join(exe("idyll")), "idyll from an archive");
            write(&d.join("requires"), "meadow nightly 2026-11-27\n");
        },
    );
    let home = scratch_dir("meadowup-home-archived").unwrap();
    let mut say = |_: Note| {};
    let mut m = Manager::new(home.to_path_buf(), TARGET, &rel, &mut say);
    let out = m
        .install(&Request {
            wanted: Some("nightly".into()),
            ..Request::new(Lang::Idyll)
        })
        .unwrap();
    assert_eq!(out.also.len(), 1);
    let bin = bin_dir(&home);
    assert_eq!(read(&bin.join(exe("idyll"))), "idyll from an archive");
    assert_eq!(read(&bin.join(meadow_name())), format!("boot {NIGHTLY_A}"));
    assert_eq!(read(&bin.join("lib/Std/src/Prelude.mw")), NIGHTLY_A);
}

#[cfg(unix)]
#[test]
fn a_real_archive_with_a_link_or_a_pipe_in_it_installs_nothing() {
    for (what, make) in [
        ("a link", "link"),
        ("neither a file nor a directory", "fifo"),
    ] {
        let mut rel = Archived::new();
        rel.publish(
            Lang::Idyll,
            NIGHTLY_TAG,
            "nightly 2026-11-30 1234abc",
            |d| {
                write(&d.join(exe("idyll")), "idyll");
                let at = d.join("requires");
                if make == "link" {
                    std::os::unix::fs::symlink("/etc/passwd", &at).unwrap();
                } else {
                    let made = std::process::Command::new("mkfifo")
                        .arg(&at)
                        .status()
                        .unwrap();
                    assert!(made.success());
                }
            },
        );
        let home = scratch_dir("meadowup-home-archived-bad").unwrap();
        let mut say = |_: Note| {};
        let mut m = Manager::new(home.to_path_buf(), TARGET, &rel, &mut say);
        let err = m
            .install(&Request {
                wanted: Some("nightly".into()),
                ..Request::new(Lang::Idyll)
            })
            .unwrap_err();
        assert!(err.contains(what), "{err}");
        assert!(!bin_dir(&home).join(exe("idyll")).exists());
    }
}

#[test]
fn a_toolchain_an_earlier_meadowup_called_nightly_is_renamed_and_kept() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("orphan-nightly");
    h.install(&fake, Lang::Meadow, None).unwrap();
    // What #117 made of a nightly whose release's name said no day: a
    // toolchain called `nightly`, which no name may be now.
    let lang = lang_dir(&h.home, Lang::Meadow);
    write(
        &lang.join("nightly").join(meadow_name()),
        "boot old nightly",
    );
    write(
        &lang.join("nightly").join(crate::RECORD),
        "release nightly\nwhole\n",
    );
    assert_eq!(h.names(Lang::Meadow), ["stable-0.4.0"]);
    h.run(&fake, |m| m.set_default(Lang::Meadow, "stable"))
        .unwrap();
    assert_eq!(h.names(Lang::Meadow), ["legacy-nightly", "stable-0.4.0"]);
    assert!(!lang.join("nightly").exists());
    assert!(
        h.said()
            .contains("renamed meadow toolchain `nightly` legacy-nightly"),
        "{}",
        h.said()
    );
    // And it can be taken away now.
    h.run(&fake, |m| m.remove(Lang::Meadow, "legacy-nightly", false))
        .unwrap();
    assert_eq!(h.names(Lang::Meadow), ["stable-0.4.0"]);

    // One that is the default is renamed in the default file too.
    let mut h = Home::new("orphan-default");
    h.install(&fake, Lang::Meadow, None).unwrap();
    let lang = lang_dir(&h.home, Lang::Meadow);
    std::fs::rename(lang.join("stable-0.4.0"), lang.join("nightly")).unwrap();
    std::fs::write(lang.join("default"), "nightly\n").unwrap();
    h.run(&fake, |m| m.set_default(Lang::Meadow, "stable"))
        .unwrap();
    assert!(lang.join("stable-0.4.0").is_dir(), "renamed by its record");
    assert_eq!(h.default_name(Lang::Meadow).unwrap(), "stable-0.4.0");
}

#[test]
fn a_build_recorded_without_its_name_is_not_unchanged_when_github_will_not_say() {
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-11-30 1234abc",
        Some("meadow nightly 2026-11-27"),
    );
    let mut h = Home::new("lookup-failed-unnamed");
    // Installed during an earlier 403: by its tag alone, with no name.
    let limit = "GitHub refused to say (403): most likely its rate limit";
    *fake.failing.borrow_mut() = Some(LookupError::Failed(limit.into()));
    h.install(&fake, Lang::Idyll, Some("0.1.0-alpha"))
        .unwrap_err();
    *fake.failing.borrow_mut() = None;
    h.install(&fake, Lang::Meadow, Some("nightly")).unwrap();
    *fake.failing.borrow_mut() = Some(LookupError::Failed(limit.into()));
    let out = h.install(&fake, Lang::Idyll, Some("0.1.0-alpha"));
    assert!(out.is_ok(), "{out:?}");
    let have = default_build(&h.home, Lang::Idyll).unwrap();
    assert_eq!(have.record.as_ref().unwrap().name, None);
    // Asked for again, still during the 403.
    let err = h
        .install(&fake, Lang::Idyll, Some("0.1.0-alpha"))
        .unwrap_err();
    assert!(err.contains("could not tell whether"), "{err}");
    // A meadow version tag never moves, and is the same build all the same.
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    *fake.failing.borrow_mut() = None;
    h.install(&fake, Lang::Meadow, Some("0.4.0")).unwrap();
    let record = toolchain_dir(&h.home, Lang::Meadow, "stable-0.4.0").join(crate::RECORD);
    // As an install from before named releases recorded it.
    std::fs::write(&record, "release v0.4.0\nwhole\n").unwrap();
    std::fs::write(crate::provenance_file(&h.home), "release v0.4.0\nwhole\n").unwrap();
    *fake.failing.borrow_mut() = Some(LookupError::Failed(limit.into()));
    assert!(
        !h.install(&fake, Lang::Meadow, Some("0.4.0"))
            .unwrap()
            .changed
    );
}

#[test]
fn the_sweep_takes_only_what_meadowup_put_aside() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("sweep-bin");
    let bin = h.bin();
    // A home shared with other programs, whose own `.old` directories are
    // in bin.
    write(&bin.join("project.old/data"), "mine");
    write(&bin.join(".cache.old-mine/data"), "mine");
    write(&bin.join("lib.old/Std/Meadow.toml"), "x");
    write(
        &bin.join(".lib.old-0123456789abcdef0123456789abcdef/Std/Meadow.toml"),
        "x",
    );
    h.install(&fake, Lang::Meadow, None).unwrap();
    assert!(bin.join("project.old/data").is_file());
    assert!(bin.join(".cache.old-mine/data").is_file());
    assert!(!bin.join("lib.old").exists());
    assert!(
        !bin.join(".lib.old-0123456789abcdef0123456789abcdef")
            .exists()
    );
}

#[cfg(unix)]
#[test]
fn a_bin_that_is_a_link_is_not_swept() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("sweep-linked-bin");
    let elsewhere = scratch_dir("meadowup-sweep-elsewhere").unwrap();
    write(&elsewhere.join("lib.old/data"), "mine");
    write(
        &elsewhere.join(".x.old-0123456789abcdef0123456789abcdef/data"),
        "mine",
    );
    std::os::unix::fs::symlink(&*elsewhere, h.bin()).unwrap();
    h.install(&fake, Lang::Meadow, None).unwrap();
    assert!(elsewhere.join("lib.old/data").is_file());
    assert!(
        elsewhere
            .join(".x.old-0123456789abcdef0123456789abcdef/data")
            .is_file()
    );
}

#[test]
fn com0_and_lpt0_are_devices_too() {
    for bad in ["COM0", "lpt0", "com0.txt"] {
        assert!(!valid_name(bad), "{bad}");
    }
}

#[cfg(windows)]
#[test]
fn an_install_that_cannot_replace_a_toolchain_in_use_leaves_no_staging_behind() {
    use std::os::windows::fs::OpenOptionsExt;
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("staging-leak");
    h.install(&fake, Lang::Meadow, None).unwrap();
    // A file of it held open, sharing nothing: the directory cannot be
    // moved aside, as a toolchain whose program is running may not be.
    let dir = toolchain_dir(&h.home, Lang::Meadow, "stable-0.4.0");
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.join(meadow_name()))
        .unwrap();
    let req = Request {
        wanted: Some("0.4.0".into()),
        force: true,
        ..Request::new(Lang::Meadow)
    };
    let err = h.run(&fake, |m| m.install(&req)).unwrap_err();
    drop(held);
    assert!(err.contains("could not move"), "{err}");
    let left: Vec<String> = std::fs::read_dir(lang_dir(&h.home, Lang::Meadow))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        left.iter()
            .all(|n| !n.ends_with(".new") && !n.contains(".new.old-")),
        "{left:?}"
    );
    assert!(dir.join(meadow_name()).is_file());
}

#[test]
fn an_install_marks_its_home_as_meadows() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("marked");
    assert!(!h.home.join(crate::uninstall::MARKER).exists());
    h.install(&fake, Lang::Meadow, None).unwrap();
    assert!(h.home.join(crate::uninstall::MARKER).is_file());
    assert!(crate::uninstall::is_meadow_home(&h.home));
}

#[test]
fn a_lib_old_in_bin_that_is_not_a_toolchains_library_is_not_swept() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("sweep-own-lib-old");
    // A home shared with other programs: someone's own `lib.old` in bin.
    write(&h.bin().join("lib.old/python/mod.py"), "mine");
    h.install(&fake, Lang::Meadow, None).unwrap();
    assert!(h.bin().join("lib.old/python/mod.py").is_file());
}

#[test]
fn a_download_an_interrupted_run_left_is_removed_by_the_next_install() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("stale-scratch");
    let scratch = h.home.join(crate::SCRATCH);
    let stale = scratch.join("meadowup-install-0123456789abcdef0123456789abcdef");
    write(&stale.join("meadow.tar.gz"), "half a download");
    for mine in [
        "meadowup-install-mine",
        "notes",
        "meadowup-x-0123456789ABCDEF0123456789ABCDEF",
    ] {
        write(&scratch.join(mine).join("data"), "mine");
    }
    h.install(&fake, Lang::Meadow, None).unwrap();
    assert!(!stale.exists(), "the interrupted download was left");
    for mine in [
        "meadowup-install-mine",
        "notes",
        "meadowup-x-0123456789ABCDEF0123456789ABCDEF",
    ] {
        assert!(
            scratch.join(mine).join("data").is_file(),
            "{mine} was taken"
        );
    }
}

#[cfg(unix)]
#[test]
fn stale_downloads_are_not_looked_for_through_a_link() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    let mut h = Home::new("stale-scratch-link");
    let elsewhere = scratch_dir("meadowup-stale-elsewhere").unwrap();
    let theirs = elsewhere.join("meadowup-install-0123456789abcdef0123456789abcdef");
    write(&theirs.join("data"), "mine");
    std::os::unix::fs::symlink(&*elsewhere, h.home.join(crate::SCRATCH)).unwrap();
    // The scratch directory is refused, being a link; and nothing through
    // it is touched.
    let _ = h.install(&fake, Lang::Meadow, None);
    assert!(theirs.join("data").is_file());
}

#[test]
fn removing_the_default_idyll_makes_the_newest_of_its_channel_the_default() {
    let fake = Fake::new();
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-12-03 1234abc",
        None,
    );
    fake.idyll(NIGHTLY_TAG, "nightly 2026-12-01 5678def", None);
    let mut h = Home::new("idyll-successor");
    h.install(&fake, Lang::Idyll, None).unwrap();
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    fake.idyll(NIGHTLY_TAG, "nightly 2026-12-02 9abcdef", None);
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    let in_bin = |h: &Home| read(&h.bin().join(exe("idyll")));
    assert_eq!(in_bin(&h), "idyll nightly 2026-12-02 9abcdef");
    assert_eq!(channel(&h.home, Lang::Idyll), Channel::Nightly);

    // The newest other nightly, as nightly is followed -- not the stable,
    // which is newer still.
    h.run(&fake, |m| {
        m.remove(Lang::Idyll, "nightly-2026-12-02-9abcdef", false)
    })
    .unwrap();
    assert_eq!(
        h.default_name(Lang::Idyll).as_deref(),
        Some("nightly-2026-12-01-5678def")
    );
    assert_eq!(in_bin(&h), "idyll nightly 2026-12-01 5678def");
    assert!(
        h.said()
            .contains("the default idyll is nightly-2026-12-01-5678def now"),
        "{}",
        h.said()
    );
    assert!(!h.said().contains("following the"), "{}", h.said());

    // With no nightly left, the stable, which is followed from then on.
    h.run(&fake, |m| {
        m.remove(Lang::Idyll, "nightly-2026-12-01-5678def", false)
    })
    .unwrap();
    assert_eq!(
        h.default_name(Lang::Idyll).as_deref(),
        Some("stable-0.1.0-alpha-2026-12-03-1234abc")
    );
    assert_eq!(in_bin(&h), "idyll stable 0.1.0-alpha 2026-12-03 1234abc");
    assert_eq!(channel(&h.home, Lang::Idyll), Channel::Stable);
    let said = h.said();
    assert!(
        said.contains("following the") && said.contains("stable") && said.contains("channel now"),
        "{said}"
    );

    // Updating replaces what is in bin with the newest of the channel.
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-12-04 0fedcba",
        None,
    );
    let out = h.update(&fake, Lang::Idyll).unwrap();
    assert_eq!(out.removed, ["stable-0.1.0-alpha-2026-12-03-1234abc"]);
    assert_eq!(in_bin(&h), "idyll stable 0.1.0-alpha 2026-12-04 0fedcba");

    // The last one goes, and `idyll` with it.
    h.run(&fake, |m| {
        m.remove(Lang::Idyll, "stable-0.1.0-alpha-2026-12-04-0fedcba", false)
    })
    .unwrap();
    assert!(h.names(Lang::Idyll).is_empty());
    assert!(!h.bin().join(exe("idyll")).exists());
    assert!(!h.bin().join("idyll.meadow").exists());
    assert_eq!(h.default_name(Lang::Idyll), None);
}

#[test]
fn removing_an_idyll_that_is_not_the_default_leaves_bin_as_it_was() {
    let fake = Fake::new();
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-11-30 1234abc",
        None,
    );
    fake.idyll(NIGHTLY_TAG, "nightly 2026-12-01 5678def", None);
    let mut h = Home::new("idyll-not-default");
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    h.install(&fake, Lang::Idyll, Some("stable")).unwrap();
    assert_eq!(
        read(&h.bin().join(exe("idyll"))),
        "idyll stable 0.1.0-alpha 2026-11-30 1234abc"
    );
    h.run(&fake, |m| {
        m.remove(Lang::Idyll, "nightly-2026-12-01-5678def", false)
    })
    .unwrap();
    assert_eq!(
        read(&h.bin().join(exe("idyll"))),
        "idyll stable 0.1.0-alpha 2026-11-30 1234abc"
    );
    assert_eq!(
        h.default_name(Lang::Idyll).as_deref(),
        Some("stable-0.1.0-alpha-2026-11-30-1234abc")
    );
}

/// Two idylls installed, the nightly the default, the stable beside it.
fn two_idylls(which: &str) -> (Fake, Home) {
    let fake = Fake::new();
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-11-30 1234abc",
        None,
    );
    fake.idyll(NIGHTLY_TAG, "nightly 2026-12-01 5678def", None);
    let mut h = Home::new(which);
    h.install(&fake, Lang::Idyll, Some("stable")).unwrap();
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    (fake, h)
}

const IDYLL_STABLE: &str = "stable-0.1.0-alpha-2026-11-30-1234abc";
const IDYLL_NIGHTLY: &str = "nightly-2026-12-01-5678def";

/// A program running from `file`, as an `idyll` someone is using is: on
/// Windows its image can be renamed but neither deleted nor replaced while
/// it runs. `file` is made a copy of Windows' `PING.EXE`, which is kept
/// waiting; it is stopped -- by its own handle -- when this is dropped, and
/// stops by itself within 20 seconds in any case: a child another test
/// starts at the same time may inherit one of its handles and wait on it.
#[cfg(windows)]
struct Running(std::process::Child);

#[cfg(windows)]
impl Running {
    fn from(file: &Path) -> Running {
        Running::within(file, file.parent().unwrap())
    }

    /// [`Running::from`], with its current directory `cwd`: a directory
    /// that cannot be renamed while it is.
    fn within(file: &Path, cwd: &Path) -> Running {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let ping = Path::new(&root).join("System32").join("PING.EXE");
        std::fs::copy(&ping, file).unwrap();
        let child = std::process::Command::new(file)
            .args(["-n", "20", "127.0.0.1"])
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // Until it has started, its image is not yet held.
        std::thread::sleep(std::time::Duration::from_millis(300));
        Running(child)
    }
}

#[cfg(windows)]
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn idyll_leaves_bin_with_its_last_toolchain_though_what_was_moved_aside_is_stuck() {
    // Removing the default moved the `idyll` that was running aside, as
    // `idyll.old`, where it stays while it runs. Moving the next one aside
    // onto it then fails -- here, as it is a directory that cannot be
    // replaced -- and the next is deleted where it is, as it is not running.
    let (fake, mut h) = two_idylls("idyll-stuck-aside");
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false))
        .unwrap();
    let aside = crate::backup_path(&h.bin().join(exe("idyll")));
    write(&aside.join("held"), "the image of a program still running");
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_STABLE, false))
        .unwrap();
    assert!(
        !h.bin().join(exe("idyll")).exists(),
        "idyll was left in bin"
    );
    assert!(installed(&h.home, Lang::Idyll).is_empty());
    assert!(!h.said().contains("still on your PATH"), "{}", h.said());
}

#[cfg(windows)]
#[test]
fn idyll_leaves_bin_with_its_last_toolchain_while_an_older_one_still_runs() {
    let (fake, mut h) = two_idylls("idyll-running-aside");
    let in_bin = h.bin().join(exe("idyll"));
    // The nightly in bin runs while it is replaced: it is moved aside, and
    // is still there, held, after.
    let running = Running::from(&in_bin);
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false))
        .unwrap();
    let aside = crate::backup_path(&in_bin);
    assert!(aside.is_file(), "the running idyll was not moved aside");
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_STABLE, false))
        .unwrap();
    assert!(!in_bin.exists(), "idyll was left in bin");
    assert!(installed(&h.home, Lang::Idyll).is_empty());
    drop(running);
}

#[cfg(windows)]
#[test]
fn an_idyll_that_cannot_leave_bin_is_said() {
    let (fake, mut h) = two_idylls("idyll-cannot-leave");
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false))
        .unwrap();
    let in_bin = h.bin().join(exe("idyll"));
    let aside = crate::backup_path(&in_bin);
    let held = (Running::from(&in_bin), Running::from(&aside));
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_STABLE, false))
        .unwrap();
    assert!(h.said().contains("still on your PATH"), "{}", h.said());
    assert!(
        h.said().contains("`meadowup remove idyll legacy`"),
        "{}",
        h.said()
    );
    drop(held);
}

#[cfg(unix)]
#[test]
fn an_idyll_that_cannot_leave_bin_is_said() {
    use std::os::unix::fs::PermissionsExt;
    let (fake, mut h) = two_idylls("idyll-cannot-leave");
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false))
        .unwrap();
    let bin = h.bin();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(bin.join("probe"), "").is_ok() {
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::skipped("no permission stops what runs as root");
        return;
    }
    let done = h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_STABLE, false));
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    done.unwrap();
    assert!(h.said().contains("still on your PATH"), "{}", h.said());
    assert!(
        h.said().contains("`meadowup remove idyll legacy`"),
        "{}",
        h.said()
    );
}

/// A failed remove changes nothing: the default, what is in bin, and the
/// channel followed are as they were.
fn assert_unchanged_after_a_failed_remove(h: &Home, done: Result<(), String>) {
    let err = done.unwrap_err();
    assert!(err.contains("could not move"), "{err}");
    assert_eq!(h.default_name(Lang::Idyll).as_deref(), Some(IDYLL_NIGHTLY));
    assert_eq!(
        read(&h.bin().join(exe("idyll"))),
        "idyll nightly 2026-12-01 5678def"
    );
    assert_eq!(channel(&h.home, Lang::Idyll), Channel::Nightly);
    assert_eq!(h.names(Lang::Idyll), [IDYLL_NIGHTLY, IDYLL_STABLE]);
    assert!(!h.said().contains("the default idyll is"), "{}", h.said());
}

#[cfg(windows)]
#[test]
fn a_remove_that_cannot_move_the_toolchain_aside_changes_nothing() {
    let (fake, mut h) = two_idylls("idyll-remove-held");
    let dir = toolchain_dir(&h.home, Lang::Idyll, IDYLL_NIGHTLY);
    let held = Running::from(&dir.join(exe("idyll")));
    let done = h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false));
    drop(held);
    assert_unchanged_after_a_failed_remove(&h, done);
}

#[cfg(unix)]
#[test]
fn a_remove_that_cannot_move_the_toolchain_aside_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let (fake, mut h) = two_idylls("idyll-remove-held");
    let dir = lang_dir(&h.home, Lang::Idyll);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(dir.join("probe"), "").is_ok() {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::skipped("no permission stops what runs as root");
        return;
    }
    let done = h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false));
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_unchanged_after_a_failed_remove(&h, done);
}

/// A remove of the default nightly whose promotion of the stable fails, as
/// `bin` cannot be written, and is writable again after: the stable is the
/// default named -- never the removed one, taken for one only in `bin` --
/// while `bin` still holds what was removed. `None` where the failure
/// cannot be made: on Unix, run as root.
fn failed_promotion(which: &str) -> Option<(Fake, Home)> {
    let (fake, mut h) = two_idylls(which);
    let bin = h.bin();
    let done = blocking_bin(&bin, || {
        h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false))
    })?;
    let err = done.unwrap_err();
    assert!(
        err.contains(&format!("`meadowup default idyll {IDYLL_STABLE}`")),
        "{err}"
    );
    assert_eq!(h.names(Lang::Idyll), [IDYLL_STABLE]);
    assert_eq!(h.default_name(Lang::Idyll).as_deref(), Some(IDYLL_STABLE));
    assert_ne!(read(&h.bin().join(exe("idyll"))), IDYLL_STABLE_SAYS);
    Some((fake, h))
}

const IDYLL_STABLE_SAYS: &str = "idyll stable 0.1.0-alpha 2026-11-30 1234abc";

/// Run `f` while `bin/idyll` can be neither replaced nor moved aside: on
/// Unix, `bin` and it read-only; on Windows, it and the one moved aside
/// before it running.
#[cfg(unix)]
fn blocking_bin<T>(bin: &Path, f: impl FnOnce() -> T) -> Option<T> {
    use std::os::unix::fs::PermissionsExt;
    let set = |mode| {
        std::fs::set_permissions(
            bin.join(exe("idyll")),
            std::fs::Permissions::from_mode(mode),
        )
        .unwrap();
        std::fs::set_permissions(bin, std::fs::Permissions::from_mode(mode | 0o111)).unwrap();
    };
    set(0o444);
    if std::fs::write(bin.join("probe"), "").is_ok() {
        set(0o644);
        crate::skipped("no permission stops what runs as root");
        return None;
    }
    let done = f();
    set(0o644);
    Some(done)
}

#[cfg(windows)]
fn blocking_bin<T>(bin: &Path, f: impl FnOnce() -> T) -> Option<T> {
    let in_bin = bin.join(exe("idyll"));
    let held = (
        Running::from(&in_bin),
        Running::from(&crate::backup_path(&in_bin)),
    );
    let done = f();
    drop(held);
    Some(done)
}

/// After [`failed_promotion`], what puts it right put the stable in `bin`,
/// and took nothing removed for a toolchain.
fn assert_put_right(h: &Home) {
    assert_eq!(read(&h.bin().join(exe("idyll"))), IDYLL_STABLE_SAYS);
    assert!(!toolchain_dir(&h.home, Lang::Idyll, "legacy").exists());
    assert_eq!(h.names(Lang::Idyll), [IDYLL_STABLE]);
    assert_eq!(h.default_name(Lang::Idyll).as_deref(), Some(IDYLL_STABLE));
}

#[test]
fn after_a_failed_promotion_default_by_name_puts_the_default_in_bin() {
    let Some((fake, mut h)) = failed_promotion("idyll-promotion-name") else {
        return;
    };
    h.run(&fake, |m| m.set_default(Lang::Idyll, IDYLL_STABLE))
        .unwrap();
    assert_put_right(&h);
}

#[test]
fn after_a_failed_promotion_default_by_channel_puts_the_default_in_bin() {
    let Some((fake, mut h)) = failed_promotion("idyll-promotion-channel") else {
        return;
    };
    h.run(&fake, |m| m.set_default(Lang::Idyll, "stable"))
        .unwrap();
    assert_put_right(&h);
}

#[test]
fn after_a_failed_promotion_update_puts_the_default_in_bin() {
    let Some((fake, mut h)) = failed_promotion("idyll-promotion-update") else {
        return;
    };
    let out = h.update(&fake, Lang::Idyll).unwrap();
    assert!(out.changed, "an update said nothing changed");
    assert_put_right(&h);
}

#[test]
fn removing_another_toolchain_puts_back_a_default_bin_does_not_hold() {
    // A run ended after it named the stable the default, before the
    // nightly in bin was moved aside: then the nightly is removed again.
    let (fake, mut h) = two_idylls("idyll-promotion-killed");
    write_default(&h.home, Lang::Idyll, IDYLL_STABLE).unwrap();
    assert_eq!(h.default_name(Lang::Idyll).as_deref(), Some(IDYLL_STABLE));
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false))
        .unwrap();
    assert_put_right(&h);
    assert!(
        h.said().contains("is put in bin, which held another build"),
        "{}",
        h.said()
    );
}

#[test]
fn what_keeps_the_last_idyll_in_bin_is_said_as_it_is_on_each_system() {
    let bin = Path::new("/h/.meadow/bin");
    let on_windows = stuck_in_bin(Lang::Idyll, bin, "could not remove x", true);
    assert!(
        on_windows.contains("close the idyll that is running"),
        "{on_windows}"
    );
    let elsewhere = stuck_in_bin(Lang::Idyll, bin, "could not remove x", false);
    assert!(
        elsewhere.contains("make /h/.meadow/bin writable"),
        "{elsewhere}"
    );
    assert!(!elsewhere.contains("running"), "{elsewhere}");
    for said in [on_windows, elsewhere] {
        assert!(said.starts_with("could not remove x"), "{said}");
        assert!(said.contains("`meadowup remove idyll legacy`"), "{said}");
    }
}

/// A home where a remove stopped after it named the stable the default,
/// before the nightly in `bin` was moved aside.
fn named_but_not_placed(which: &str) -> (Fake, Home) {
    let (fake, h) = two_idylls(which);
    write_default(&h.home, Lang::Idyll, IDYLL_STABLE).unwrap();
    set_channel(&h.home, Lang::Idyll, Channel::Stable).unwrap();
    (fake, h)
}

#[test]
fn a_remove_that_cannot_put_the_default_in_bin_says_what_to_run() {
    let (fake, mut h) = named_but_not_placed("idyll-repair-remove-fails");
    let bin = h.bin();
    let Some(done) = blocking_bin(&bin, || {
        h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false))
    }) else {
        return;
    };
    let err = done.unwrap_err();
    assert!(
        err.starts_with(&format!(
            "idyll {IDYLL_NIGHTLY} is removed, but {IDYLL_STABLE} could not be put in bin ("
        )),
        "{err}"
    );
    assert!(
        err.ends_with(&format!("run `meadowup default idyll {IDYLL_STABLE}`")),
        "{err}"
    );
}

#[test]
fn an_update_that_cannot_put_the_default_in_bin_says_what_to_run() {
    let (fake, mut h) = named_but_not_placed("idyll-repair-update-fails");
    let bin = h.bin();
    let Some(done) = blocking_bin(&bin, || h.update(&fake, Lang::Idyll)) else {
        return;
    };
    let err = done.unwrap_err();
    assert!(
        err.starts_with(&format!(
            "idyll {IDYLL_STABLE} is the default, but could not be put in bin ("
        )),
        "{err}"
    );
    assert!(
        err.ends_with(&format!("run `meadowup default idyll {IDYLL_STABLE}`")),
        "{err}"
    );
}

#[test]
fn an_update_that_only_puts_the_default_in_bin_is_a_repair_not_an_update() {
    let (fake, mut h) = named_but_not_placed("idyll-repair-update");
    let out = h.update(&fake, Lang::Idyll).unwrap();
    assert!(out.changed && out.repaired, "{out:?}");
    assert_eq!(out.build.name, IDYLL_STABLE);
    assert!(out.removed.is_empty());
    assert_eq!(read(&h.bin().join(exe("idyll"))), IDYLL_STABLE_SAYS);
    assert!(
        h.said().contains(&format!(
            "idyll {IDYLL_STABLE} is the default, and is put in bin, which held another build"
        )),
        "{}",
        h.said()
    );
}

#[test]
fn a_healthy_update_or_remove_puts_nothing_in_bin_and_says_no_repair() {
    let (fake, mut h) = two_idylls("idyll-no-repair");
    let out = h.update(&fake, Lang::Idyll).unwrap();
    assert!(!out.changed && !out.repaired, "{out:?}");
    h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_STABLE, false))
        .unwrap();
    h.run(&fake, |m| m.set_default(Lang::Idyll, "nightly"))
        .unwrap();
    assert!(!h.said().contains("put in bin"), "{}", h.said());
    assert_eq!(
        read(&h.bin().join(exe("idyll"))),
        "idyll nightly 2026-12-01 5678def"
    );
}

#[test]
fn a_remove_that_cannot_record_the_channel_changes_nothing_and_says_so() {
    // The default named and the channel it is of are written together,
    // before the nightly is moved aside: where the channel cannot be
    // written, the nightly is not removed, and is the default still. Before,
    // the channel was written after the move, and a run stopped between
    // them left the removed nightly's channel to be followed.
    let (fake, mut h) = two_idylls("idyll-channel-unwritable");
    let file = lang_dir(&h.home, Lang::Idyll).join("channel");
    if !read_only(&file) {
        return;
    }
    let done = h.run(&fake, |m| m.remove(Lang::Idyll, IDYLL_NIGHTLY, false));
    writable(&file);
    let err = done.unwrap_err();
    assert!(
        err.starts_with(&format!("could not remove idyll {IDYLL_NIGHTLY}: ")),
        "{err}"
    );
    assert!(err.ends_with("; nothing was changed"), "{err}");
    // The default it named is named back, and the channel it could not
    // write needs nothing undone: there is nothing to tell anyone to run.
    assert!(!h.said().contains("meadowup default"), "{}", h.said());
    assert_eq!(h.names(Lang::Idyll), [IDYLL_NIGHTLY, IDYLL_STABLE]);
    assert_eq!(h.default_name(Lang::Idyll).as_deref(), Some(IDYLL_NIGHTLY));
    assert_eq!(channel(&h.home, Lang::Idyll), Channel::Nightly);
    assert_eq!(
        read(&h.bin().join(exe("idyll"))),
        "idyll nightly 2026-12-01 5678def"
    );
}

/// Make `file` read-only; `false`, said, where that stops nothing -- on
/// Unix, run as root.
fn read_only(file: &Path) -> bool {
    let mut p = std::fs::metadata(file).unwrap().permissions();
    p.set_readonly(true);
    std::fs::set_permissions(file, p).unwrap();
    if std::fs::OpenOptions::new().append(true).open(file).is_ok() {
        writable(file);
        crate::skipped("no permission stops what runs as root");
        return false;
    }
    true
}

#[allow(clippy::permissions_set_readonly_false)]
fn writable(file: &Path) {
    let mut p = std::fs::metadata(file).unwrap().permissions();
    p.set_readonly(false);
    std::fs::set_permissions(file, p).unwrap();
}

#[test]
fn a_remove_that_changes_no_channel_does_not_write_it() {
    // Two nightlies: removing the default makes the other one the default,
    // of the channel followed already, which a read-only channel file does
    // not then stop.
    let fake = Fake::new();
    fake.idyll(NIGHTLY_TAG, "nightly 2026-12-01 5678def", None);
    let mut h = Home::new("idyll-same-channel");
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    fake.idyll(NIGHTLY_TAG, "nightly 2026-12-02 9abcdef", None);
    h.install(&fake, Lang::Idyll, Some("nightly")).unwrap();
    let file = lang_dir(&h.home, Lang::Idyll).join("channel");
    if !read_only(&file) {
        return;
    }
    let done = h.run(&fake, |m| {
        m.remove(Lang::Idyll, "nightly-2026-12-02-9abcdef", false)
    });
    writable(&file);
    done.unwrap();
    assert_eq!(h.default_name(Lang::Idyll).as_deref(), Some(IDYLL_NIGHTLY));
    assert_eq!(
        read(&h.bin().join(exe("idyll"))),
        "idyll nightly 2026-12-01 5678def"
    );
    assert_eq!(channel(&h.home, Lang::Idyll), Channel::Nightly);
}

#[test]
fn a_default_by_channel_that_cannot_put_the_default_in_bin_says_what_to_run() {
    let (fake, mut h) = named_but_not_placed("idyll-repair-channel-fails");
    let bin = h.bin();
    let Some(done) = blocking_bin(&bin, || {
        h.run(&fake, |m| m.set_default(Lang::Idyll, "stable"))
    }) else {
        return;
    };
    let err = done.unwrap_err();
    assert!(
        err.starts_with(&format!(
            "idyll {IDYLL_STABLE} is the default, but could not be put in bin ("
        )),
        "{err}"
    );
    assert!(
        err.ends_with(&format!("run `meadowup default idyll {IDYLL_STABLE}`")),
        "{err}"
    );
}

const IDYLL_STABLE_NAME: &str = "stable 0.1.0-alpha 2026-12-03 e680379";
const IDYLL_NIGHTLY_NAME: &str = "nightly 2026-12-04 924dad4";

/// Releases of every tool: meadow 0.5.0 and a nightly, each with meadow-fmt
/// and meadowup beside it; Idyll's stable and nightly, which need a nightly
/// meadow, with no idyll-fmt -- as it is published now.
pub(crate) fn every_tool() -> Fake {
    let fake = Fake::new();
    fake.meadow("v0.5.0", Some("v0.5.0"), true);
    fake.meadow_fmt("v0.5.0", "0.5.0");
    fake.meadowup("v0.5.0", "0.5.0");
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), false);
    fake.meadow_fmt(NIGHTLY_TAG, NIGHTLY_A);
    fake.meadowup(NIGHTLY_TAG, "0.5.0");
    let req = Some("meadow nightly 2026-11-27\n");
    fake.idyll("v0.1.0-alpha", IDYLL_STABLE_NAME, req);
    fake.idyll(NIGHTLY_TAG, IDYLL_NIGHTLY_NAME, req);
    fake
}

#[test]
fn a_formatter_is_installed_made_the_default_and_removed_on_its_own() {
    let fake = every_tool();
    let mut h = Home::new("fmt-alone");
    let out = h.install(&fake, Lang::MeadowFmt, None).unwrap();
    assert_eq!(out.build.name, "stable-0.5.0");
    assert!(out.also.is_empty(), "a formatter brought {:?}", out.also);
    assert_eq!(read(&h.bin().join(exe("meadow-fmt"))), "meadow-fmt 0.5.0");
    // Nothing of meadow's came with it: the tools are installed apart.
    assert!(h.names(Lang::Meadow).is_empty());
    assert!(!h.bin().join(exe("meadow")).exists());

    // A second, pinned to a version of its own, beside it.
    h.install(&fake, Lang::MeadowFmt, Some("nightly")).unwrap();
    assert_eq!(
        h.names(Lang::MeadowFmt),
        ["nightly-2026-11-28-84c9bd8", "stable-0.5.0"]
    );
    assert_eq!(
        h.default_name(Lang::MeadowFmt).unwrap(),
        "nightly-2026-11-28-84c9bd8"
    );
    h.run(&fake, |m| m.set_default(Lang::MeadowFmt, "stable-0.5.0"))
        .unwrap();
    assert_eq!(read(&h.bin().join(exe("meadow-fmt"))), "meadow-fmt 0.5.0");
    h.run(&fake, |m| {
        m.remove(Lang::MeadowFmt, "nightly-2026-11-28-84c9bd8", false)
    })
    .unwrap();
    assert_eq!(h.names(Lang::MeadowFmt), ["stable-0.5.0"]);
}

#[test]
fn a_tool_no_release_holds_is_said_to_be_not_yet_available_and_nothing_is_fetched() {
    let fake = every_tool();
    let mut h = Home::new("fmt-not-yet");
    let e = h.install(&fake, Lang::IdyllFmt, None).unwrap_err();
    assert!(e.contains("idyll-fmt is not yet available"), "{e}");
    assert!(e.contains("`idyll fmt`"), "{e}");
    assert!(fake.fetched().is_empty(), "{:?}", fake.fetched());
    assert!(h.names(Lang::IdyllFmt).is_empty());
}

#[test]
fn meadowup_has_no_toolchains_to_choose_from_or_remove() {
    let fake = every_tool();
    let mut h = Home::new("meadowup-no-toolchains");
    let e = h.install(&fake, Lang::Meadowup, None).unwrap_err();
    assert!(e.contains("no toolchains"), "{e}");
    let e = h
        .run(&fake, |m| m.set_default(Lang::Meadowup, "stable"))
        .unwrap_err();
    assert!(e.contains("install meadowup <version>"), "{e}");
    let e = h
        .run(&fake, |m| m.remove(Lang::Meadowup, "stable-0.5.0", false))
        .unwrap_err();
    assert!(e.contains("meadowup uninstall"), "{e}");
    assert!(installed(&h.home, Lang::Meadowup).is_empty());
}

/// What the meadowup in `h`'s bin says of its version, run.
fn bin_meadowup(h: &Home) -> Option<String> {
    crate::version_of(&h.bin().join(crate::up_name()))
}

#[test]
fn meadowup_is_put_in_bin_from_a_release_of_its_own() {
    let fake = every_tool();
    let mut h = Home::new("meadowup-self");
    let out = h
        .run(&fake, |m| m.install_meadowup(Some("v0.5.0"), false))
        .unwrap();
    assert!(out.changed);
    assert_eq!(out.tag, "v0.5.0");
    assert_eq!(bin_meadowup(&h).as_deref(), Some("meadowup 0.5.0"));
    assert_eq!(fake.fetched(), ["meadow-lang/meadow v0.5.0"]);
    assert!(
        out.said().starts_with("meadowup installed"),
        "{}",
        out.said()
    );
    // The same again is unchanged, for it is the same file.
    let out = h
        .run(&fake, |m| m.install_meadowup(Some("v0.5.0"), false))
        .unwrap();
    assert!(!out.changed);
    assert!(
        out.said().starts_with("meadowup unchanged"),
        "{}",
        out.said()
    );
    // And with `force`, put there again.
    let out = h
        .run(&fake, |m| m.install_meadowup(Some("v0.5.0"), true))
        .unwrap();
    assert!(out.changed);
    // Nothing else was touched.
    assert!(h.names(Lang::Meadow).is_empty());
}

#[test]
fn a_newer_nightly_meadowup_of_the_same_version_is_put_in_place() {
    // Every nightly of 0.5.0 says `meadowup 0.5.0`: it is the bytes that
    // tell one from the next.
    let fake = Fake::new();
    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_A), true);
    fake.meadowup_saying(NIGHTLY_TAG, "meadowup 0.5.0", "first");
    let mut h = Home::new("meadowup-nightlies");
    h.run(&fake, |m| m.install_meadowup(Some("nightly"), false))
        .unwrap();
    let first = read_bytes(&h.bin().join(crate::up_name()));

    fake.meadow(NIGHTLY_TAG, Some(NIGHTLY_B), true);
    fake.meadowup_saying(NIGHTLY_TAG, "meadowup 0.5.0", "second");
    let out = h
        .run(&fake, |m| m.install_meadowup(Some("nightly"), false))
        .unwrap();
    assert!(out.changed, "the next nightly was taken to be the same");
    assert!(
        out.said().starts_with("meadowup reinstalled"),
        "{}",
        out.said()
    );
    assert_ne!(read_bytes(&h.bin().join(crate::up_name())), first);
}

fn read_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

#[test]
fn a_download_that_is_not_a_meadowup_that_runs_is_not_put_in_place() {
    let fake = Fake::new();
    fake.meadow("v0.5.0", Some("v0.5.0"), true);
    fake.meadowup("v0.5.0", "0.5.0");
    let mut h = Home::new("meadowup-bad-download");
    h.run(&fake, |m| m.install_meadowup(None, false)).unwrap();
    let good = read_bytes(&h.bin().join(crate::up_name()));

    // An error page, a download cut short: not a program at all.
    fake.meadow("v0.6.0", Some("v0.6.0"), true);
    fake.attach(Lang::Meadowup, "v0.6.0", |d| {
        write(&d.join("meadowup"), "<html>rate limited</html>")
    });
    let e = h
        .run(&fake, |m| m.install_meadowup(Some("v0.6.0"), true))
        .unwrap_err();
    assert!(e.contains("not a meadowup that runs here"), "{e}");
    assert_eq!(read_bytes(&h.bin().join(crate::up_name())), good);

    // A program that runs, but is not a meadowup.
    fake.meadow("v0.7.0", Some("v0.7.0"), true);
    fake.meadowup_saying("v0.7.0", "something 9.9", "x");
    let e = h
        .run(&fake, |m| m.install_meadowup(Some("v0.7.0"), true))
        .unwrap_err();
    assert!(e.contains("says `something 9.9`"), "{e}");
    assert_eq!(read_bytes(&h.bin().join(crate::up_name())), good);
}

#[test]
fn an_older_meadowup_is_kept_out_on_a_channel_and_refused_by_version_unless_forced() {
    let fake = Fake::new();
    fake.meadow("v0.4.0", Some("v0.4.0"), true);
    fake.meadowup("v0.4.0", "0.4.0");
    let mut h = Home::new("meadowup-older");

    // The newest stable is older than this meadowup: kept out.
    let out = h.run(&fake, |m| m.install_meadowup(None, false)).unwrap();
    assert!(!out.changed);
    assert!(!h.bin().join(crate::up_name()).exists());
    let out = h
        .run(&fake, |m| m.install_meadowup(Some("stable"), false))
        .unwrap();
    assert!(!out.changed);
    assert!(h.said().contains("kept meadowup"), "{}", h.said());

    // Asked for by its version, it is from before toolchains side by side,
    // and refused...
    let e = h
        .run(&fake, |m| m.install_meadowup(Some("0.4.0"), false))
        .unwrap_err();
    assert!(e.contains("before toolchains side by side"), "{e}");
    assert!(e.contains("--force"), "{e}");
    assert!(!h.bin().join(crate::up_name()).exists());

    // ...unless forced, which pins it, with a warning.
    let out = h
        .run(&fake, |m| m.install_meadowup(Some("0.4.0"), true))
        .unwrap();
    assert!(out.changed);
    assert_eq!(bin_meadowup(&h).as_deref(), Some("meadowup 0.4.0"));
    assert!(
        h.notes
            .iter()
            .any(|n| matches!(n, Note::Warn(w) if w.contains("will not know"))),
        "{:?}",
        h.notes
    );
}

#[test]
fn the_meadowup_in_meadows_archive_is_unchanged_when_it_is_the_same_file() {
    // As `install meadowup` tells them, by their bytes: the archive's
    // meadowup is put in bin once.
    let fake = Fake::new();
    fake.meadow("v0.5.0", Some("v0.5.0"), true);
    let mut h = Home::new("meadowup-archive-same");
    h.install(&fake, Lang::Meadow, None).unwrap();
    let installed = |h: &Home| {
        h.notes
            .iter()
            .filter(|n| matches!(n, Note::Info(s) if s.contains("component '") && s.contains("meadowup")))
            .count()
    };
    assert_eq!(installed(&h), 1);
    let out = h
        .run(&fake, |m| {
            m.install(&Request {
                force: true,
                ..Request::new(Lang::Meadow)
            })
        })
        .unwrap();
    // Still the release's meadowup in bin, and not copied again.
    assert!(out.meadowup);
    assert_eq!(installed(&h), 1);
}

#[test]
fn a_release_without_meadowup_on_its_own_says_so() {
    let fake = Fake::new();
    fake.meadow("v0.5.0", Some("v0.5.0"), true);
    let mut h = Home::new("meadowup-missing");
    let e = h
        .run(&fake, |m| m.install_meadowup(None, false))
        .unwrap_err();
    assert!(e.contains("holds no meadowup-"), "{e}");
    assert!(!h.bin().join(crate::up_name()).exists());
}

/// The names of `bundled`'s steps, each with what became of it.
fn steps(bundled: &Bundled) -> Vec<(&'static str, String)> {
    bundled
        .steps
        .iter()
        .map(|(l, s)| {
            let said = match s {
                Step::Installed(out) => format!("installed {}", out.build.name),
                Step::WithLanguage(came) => format!("with its language, {came:?}"),
                Step::Skipped(why) => format!("skipped: {why}"),
                Step::Failed(e) => format!("failed: {e}"),
            };
            (l.name(), said)
        })
        .collect()
}

#[test]
fn the_bundle_takes_each_tool_from_its_languages_release_and_passes_over_what_is_missing() {
    let fake = every_tool();
    let mut h = Home::new("bundle");
    let bundled = h.run(&fake, |m| m.install_bundle(None, false)).unwrap();
    let said = steps(&bundled);
    let names: Vec<&str> = said.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        ["meadow", "meadowup", "meadow-fmt", "idyll", "idyll-fmt"]
    );
    assert_eq!(said[0].1, "installed stable-0.5.0");
    assert_eq!(said[1].1, "with its language, Placed");
    // Of the same release as meadow: one build.
    assert_eq!(said[2].1, "installed stable-0.5.0");
    assert_eq!(said[3].1, "installed stable-0.1.0-alpha-2026-12-03-e680379");
    assert!(
        said[4]
            .1
            .starts_with("skipped: idyll-fmt is not yet available"),
        "{}",
        said[4].1
    );
    assert!(bundled.failed().is_empty());

    // meadow-fmt came from meadow's release, not looked up again on its own.
    let fetched = fake.fetched();
    assert_eq!(
        fetched
            .iter()
            .filter(|f| *f == "meadow-lang/meadow v0.5.0")
            .count(),
        2,
        "{fetched:?}"
    );
    // Idyll's stable needs a nightly meadow, which is installed for it beside
    // the stable one, which stays the default: the languages agree.
    assert_eq!(h.default_name(Lang::Meadow).unwrap(), "stable-0.5.0");
    assert!(
        h.names(Lang::Meadow)
            .contains(&"nightly-2026-11-28-84c9bd8".to_string())
    );
    let link = read(&h.bin().join("idyll.meadow"));
    assert!(link.contains("nightly-2026-11-28-84c9bd8"), "{link}");
    assert_eq!(read(&h.bin().join(exe("meadow-fmt"))), "meadow-fmt 0.5.0");
}

#[test]
fn a_nightly_bundle_takes_every_languages_nightly_and_its_tools_with_it() {
    let fake = every_tool();
    let mut h = Home::new("bundle-nightly");
    let bundled = h
        .run(&fake, |m| m.install_bundle(Some("nightly"), false))
        .unwrap();
    let said = steps(&bundled);
    assert_eq!(said[0].1, "installed nightly-2026-11-28-84c9bd8");
    assert_eq!(said[2].1, "installed nightly-2026-11-28-84c9bd8");
    assert_eq!(said[3].1, "installed nightly-2026-12-04-924dad4");
    assert_eq!(channel(&h.home, Lang::Meadow), Channel::Nightly);
    assert_eq!(channel(&h.home, Lang::Idyll), Channel::Nightly);
    // One meadow: the nightly does for Idyll's nightly.
    assert_eq!(h.names(Lang::Meadow), ["nightly-2026-11-28-84c9bd8"]);
}

#[test]
fn a_bundle_at_a_version_is_meadows_and_the_other_languages_keep_their_channel() {
    let fake = every_tool();
    fake.meadow("v0.4.0", Some("v0.4.0"), false);
    let mut h = Home::new("bundle-version");
    let bundled = h
        .run(&fake, |m| m.install_bundle(Some("0.4.0"), false))
        .unwrap();
    let said = steps(&bundled);
    assert_eq!(said[0].1, "installed stable-0.4.0");
    // 0.4.0 has no meadow-fmt: passed over, not taken from another release.
    assert!(
        said[2]
            .1
            .starts_with("skipped: meadow-fmt is not yet available"),
        "{}",
        said[2].1
    );
    assert_eq!(said[3].1, "installed stable-0.1.0-alpha-2026-12-03-e680379");
}

#[test]
fn a_bundle_passes_over_a_language_not_built_here_with_its_tools() {
    let fake = every_tool();
    let home = scratch_dir("meadowup-bundle-arm").unwrap();
    let mut notes = Vec::new();
    let mut say = |n: Note| notes.push(n);
    // ARM Windows has a meadow, and no Idyll.
    const ARM: &str = "aarch64-pc-windows-msvc";
    fake.attach_as(Lang::Meadow, "v0.5.0", &Lang::Meadow.asset(ARM), |d| {
        meadow_archive(d, "v0.5.0")
    });
    let mut m = Manager::new(home.to_path_buf(), ARM, &fake, &mut say);
    let bundled = m.install_bundle(None, false).unwrap();
    drop(m);
    let said = steps(&bundled);
    assert_eq!(said[0].1, "installed stable-0.5.0");
    // Its release has no meadow-fmt for this machine.
    assert!(
        said[2].1.starts_with("skipped: meadow-fmt"),
        "{}",
        said[2].1
    );
    for (name, step) in &said[3..] {
        assert!(step.contains("ARM Windows"), "{name}: {step}");
    }
    assert!(bundled.failed().is_empty());
    assert!(!fake.fetched().iter().any(|f| f.contains("idyll")));
}

/// Every tool's releases, but Idyll's stable is broken: its archive holds no
/// `idyll`.
pub(crate) fn broken_idyll() -> Fake {
    let fake = every_tool();
    fake.publish(
        Lang::Idyll,
        "v0.1.0-alpha",
        Some(IDYLL_STABLE_NAME),
        true,
        |_| {},
    );
    fake
}

#[test]
fn a_language_that_fails_in_a_bundle_takes_its_tools_and_the_rest_carries_on() {
    let fake = broken_idyll();
    let mut h = Home::new("bundle-idyll-fails");
    let bundled = h.run(&fake, |m| m.install_bundle(None, false)).unwrap();
    let said = steps(&bundled);
    assert_eq!(said[0].1, "installed stable-0.5.0");
    assert_eq!(said[2].1, "installed stable-0.5.0");
    assert!(said[3].1.starts_with("failed: "), "{}", said[3].1);
    assert_eq!(said[4].1, "skipped: idyll was not installed");
    assert_eq!(bundled.failed(), [Lang::Idyll]);
    // What was installed stays installed.
    assert_eq!(h.default_name(Lang::Meadow).unwrap(), "stable-0.5.0");
    assert_eq!(h.default_name(Lang::MeadowFmt).unwrap(), "stable-0.5.0");
    assert!(h.names(Lang::Idyll).is_empty());
}

#[test]
fn meadow_failing_stops_the_bundle_before_anything_else() {
    let fake = Fake::new();
    let req = Some("meadow nightly 2026-11-27\n");
    fake.idyll("v0.1.0-alpha", IDYLL_STABLE_NAME, req);
    let mut h = Home::new("bundle-meadow-fails");
    let e = h.run(&fake, |m| m.install_bundle(None, false)).unwrap_err();
    assert!(e.contains("meadow-lang/meadow"), "{e}");
    assert!(fake.fetched().is_empty(), "{:?}", fake.fetched());
    assert!(h.names(Lang::Idyll).is_empty());
}

#[test]
fn a_tool_not_published_is_passed_over_where_github_would_not_say_what_a_release_holds() {
    // GitHub refuses, as at its rate limit: the release is known by its tag
    // alone, so whether it holds meadow-fmt is found out by asking for it.
    let fake = Fake::new();
    fake.meadow("v0.5.0", Some("v0.5.0"), true);
    *fake.failing.borrow_mut() = Some(LookupError::Failed("rate limited".into()));
    let mut h = Home::new("bundle-unknown-assets");
    let bundled = h
        .run(&fake, |m| m.install_bundle(Some("v0.5.0"), false))
        .unwrap();
    let said = steps(&bundled);
    assert_eq!(said[0].1, "installed stable-0.5.0");
    assert!(
        said[2]
            .1
            .starts_with("skipped: meadow-fmt is not yet available"),
        "{}",
        said[2].1
    );
    // Only Idyll, which could not be looked up at all, failed.
    assert_eq!(bundled.failed(), [Lang::Idyll]);
}

#[test]
fn a_copy_that_fails_leaves_what_was_there() {
    let dir = scratch_dir("meadowup-place-fails").unwrap();
    let dest = dir.join("meadowup");
    write(&dest, "the old one");
    let e = toolchain::place(&dir.join("not-there"), &dest).unwrap_err();
    assert!(e.contains("could not write"), "{e}");
    assert_eq!(read(&dest), "the old one");
    // Nothing is left beside it.
    let left: Vec<String> = std::fs::read_dir(&*dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["meadowup"]);
    // And one that works replaces it whole.
    write(&dir.join("new"), "the new one");
    toolchain::place(&dir.join("new"), &dest).unwrap();
    assert_eq!(read(&dest), "the new one");
}
