//! Toolchains side by side, against releases faked from directories: a
//! scratch home each, and no network.

use super::*;
use crate::release::Release;
use crate::toolchain::{boot_name, host_name, meadow_name, rust_name};
use crate::{Scratch, bin_dir, scratch_dir};
use std::cell::RefCell;

const TARGET: &str = "x86_64-unknown-linux-gnu";

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Releases that are directories, as a release's archive would unpack.
#[derive(Default)]
struct Fake {
    dir: Option<Scratch>,
    /// (repo, release, whether it is `/releases/latest`, its files)
    releases: RefCell<Vec<(String, Release, bool, PathBuf)>>,
    fetched: RefCell<Vec<String>>,
}

impl Fake {
    fn new() -> Fake {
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

    fn meadow(&self, tag: &str, name: Option<&str>, latest: bool) {
        let said = name.unwrap_or(tag).to_string();
        self.publish(Lang::Meadow, tag, name, latest, |d| {
            meadow_archive(d, &said)
        });
    }

    fn idyll(&self, tag: &str, name: &str, requires: Option<&str>) {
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
    fn lookup(&self, repo: &str, tag: Option<&str>) -> Result<Release, String> {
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
            .ok_or_else(|| format!("no release {tag:?} of {repo}"))
    }

    fn fetch(&self, repo: &str, tag: &str, asset: &str) -> Result<Scratch, String> {
        let all = self.releases.borrow();
        let (_, _, _, files) = all
            .iter()
            .find(|(r, rel, _, _)| r == repo && rel.tag == tag)
            .ok_or_else(|| format!("no release {tag} of {repo}"))?;
        assert_eq!(
            asset,
            Lang::all()
                .find(|l| l.repo() == repo)
                .unwrap()
                .asset(TARGET)
        );
        self.fetched.borrow_mut().push(format!("{repo} {tag}"));
        let into = scratch_dir("meadowup-fetched").unwrap();
        toolchain::copy_dir(files, &into)?;
        Ok(into)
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
            .map(|n| match n {
                Note::Info(s) | Note::Warn(s) => s.as_str(),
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
