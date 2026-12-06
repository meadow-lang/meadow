//! `meadowup tui`: every tool, in a window, with a key for each thing the
//! command line does to them.
//!
//! ```text
//!  meadowup 0.5.0   ~/.meadow                                x86_64-unknown-linux-gnu
//! ┌ tools ───────────────────────────────────────────────────────────────────────────┐
//! │    everything at once  meadow, meadowup, meadow-fmt, idyll, idyll-fmt: press b    │
//! │ meadow  the language: compiler, build tool, REPL and language server  follows st… │
//! │>✔✔ stable-0.5.0                0.5.0                       recommended            │
//! │ ✔  nightly-2026-11-28-84c9bd8  nightly 2026-11-28 84c9bd8                         │
//! │ ✗  nightly-2026-12-05-1525011  nightly 2026-12-05 1525011  latest                 │
//! │     language server: meadow lsp   VS Code: extension 0.5.0                        │
//! │ meadowup  this installer; updated on its own, or with meadow  follows stable      │
//! │ ✔✔ in bin                      meadowup 0.5.0                                     │
//! │ meadow-fmt  Meadow's formatter on its own  not yet available                      │
//! │     not yet available: `meadow fmt`, which comes with meadow, does its work …     │
//! │ idyll  a lazy functional language built on Meadow  follows stable                 │
//! │ ✗  stable-0.1.0-alpha-2026-12…  stable 0.1.0-alpha 2026-12-03 e680379  recomme…   │
//! └ ✔✔ default, on the PATH  ✔ installed  ✗ not installed  recommended  latest ──────┘
//! ┌ log ─────────────────────────────────────────────────────────────────────────────┐
//! │ info: latest release is 0.1.0-alpha                                              │
//! │ [██████████████████████            ]   9.1 MiB / 12.4 MiB  73 %                  │
//! └──────────────────────────────────────────────────────────────────────────────────┘
//!  ↑↓ move  i install  b bundle  u update  d default  x remove  e VS Code  r refresh  ? help  q quit
//! ```
//!
//! The tools are [`crate::lang::TOOLS`], every one of them, each installed,
//! updated, made the default and removed on its own, and the bundle above
//! them installs them all at once as `meadowup install bundle` does. A tool
//! no release publishes yet is shown as not yet available, and installing
//! it says so rather than failing part way.
//!
//! Its colours are GHCup's idea of a toolchain list: a bar across the top, the
//! selected line highlighted, green for what is installed and bold green for
//! the default, yellow for the newest stable release (recommended), cyan for
//! the newest nightly (latest), and dim for what is not installed; and the
//! keys at the foot picked out from what they do. The marks (`✔✔`, `✔`, `✗`)
//! say the same without colour, which is what there is under `NO_COLOR` (see
//! [`crate::colour`]). Where there is no terminal to draw in -- a pipe, or a
//! dumb terminal -- the list is printed once instead, as plain text.
//!
//! What is newest is asked of GitHub once the window is open, as the editor
//! is asked which extensions it has: until it answers, only what is
//! installed is listed.
//!
//! Each language's last line says whether its language server is there
//! (`meadow lsp`, `idyll lsp`: it comes with the toolchain in `bin`) and
//! which version of its VS Code extension the editor has, as `code
//! --list-extensions` says, asked once the window is open. `e` installs the
//! extension, and Meadow's theme if chosen, as `meadowup vscode` does --
//! the toolchain first, where it is not installed, for its server.
//!
//! What it changes it changes through [`Manager`], exactly as the command
//! line does, on a thread of its own so that the window keeps drawing while
//! a download runs; and with the home locked ([`crate::changing`]) for each
//! change, not for as long as the window is open, so that a `meadowup` run
//! in another terminal meanwhile is turned away only while something is
//! actually changing.
//!
//! The model ([`App`]) is apart from the terminal: keys go in and what to do
//! comes out, and what it draws is drawn on any ratatui backend -- which is
//! how it is tested.

use crate::lang::{self, Lang};
use crate::release::{Download, GitHub, Release, Releases};
use crate::toolchains::{self, Build, Came, Manager, Note, Request, Step};
use crate::vscode::{self, Editors};
use crate::{Channel, NIGHTLY_TAG, OnPath};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Clear, Gauge, List, ListItem, ListState, Paragraph, StatefulWidget, Widget, Wrap,
};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// A change to make, as the command line would make it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// `meadowup install <tool> [wanted]`.
    Install { lang: Lang, wanted: Option<String> },
    /// `meadowup update <tool>`.
    Update { lang: Lang },
    /// `meadowup default <tool> <name>`.
    Default { lang: Lang, name: String },
    /// `meadowup remove <tool> <name>`.
    Remove { lang: Lang, name: String },
    /// `meadowup vscode <lang> [--theme]`.
    Vscode { lang: Lang, theme: bool },
    /// `meadowup install bundle [wanted]`.
    Bundle { wanted: Option<String> },
}

impl Op {
    /// What it is doing, for the title of the log while it runs.
    pub fn doing(&self) -> String {
        match self {
            Op::Install { lang, wanted } => match wanted {
                Some(w) => format!("installing {} {w}", lang.name()),
                None => format!("installing {}", lang.name()),
            },
            Op::Update { lang } => format!("updating {}", lang.name()),
            Op::Default { lang, name } => format!("making {name} the default {}", lang.name()),
            Op::Remove { lang, name } => format!("removing {} {name}", lang.name()),
            Op::Vscode { lang, theme } => format!(
                "installing the VS Code extension for {}{}",
                lang.name(),
                if *theme { ", and the theme" } else { "" }
            ),
            Op::Bundle { wanted } => match wanted {
                Some(w) => format!("installing the bundle, {w}"),
                None => "installing the bundle".to_string(),
            },
        }
    }

    /// Whether it installs a toolchain into `home`: `vscode` does only
    /// where the language's is not in `bin` to run its server, as on the
    /// command line.
    fn installs(&self, home: &Path) -> bool {
        match self {
            Op::Install { .. } | Op::Update { .. } | Op::Bundle { .. } => true,
            Op::Vscode { lang, .. } => !crate::bin_dir(home).join(lang.exe()).is_file(),
            Op::Default { .. } | Op::Remove { .. } => false,
        }
    }
}

/// The target `op` is made for, from what this machine was found to be
/// (`triple`): one not known is refused only for a change that installs a
/// toolchain, which must be built for it.
fn target_for(
    op: &Op,
    home: &Path,
    triple: Result<&'static str, String>,
) -> Result<&'static str, String> {
    match triple {
        Err(e) if op.installs(home) => Err(e),
        t => Ok(t.unwrap_or("unknown")),
    }
}

/// What an install does beyond the toolchain, as the command line's does:
/// put this meadowup in `bin` where the release brought none, and `bin` on
/// the PATH. Neither, in a test. And where a VS Code extension is handed to
/// an editor's command line: in a test, never the machine's own; and what
/// stops that command part way, as Ctrl-C twice stops a download.
#[derive(Debug, Clone)]
pub struct Finish {
    pub place_self: bool,
    pub modify_path: bool,
    pub editors: Editors,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Make the change `op` to `home`, for `target`, telling `say` what is
/// happening; answering a line saying what was done.
///
/// The home is locked while it changes, and a failed install into a home
/// that was not there takes away what it made ([`crate::changing`]).
pub fn perform(
    home: &Path,
    target: &str,
    releases: &dyn Releases,
    op: &Op,
    finish: Finish,
    say: &mut dyn FnMut(Note),
) -> Result<String, String> {
    // Both what the lock says and what the change says go to `say`.
    let say = std::cell::RefCell::new(say);
    crate::changing(
        home,
        op.installs(home),
        &mut |w| (say.borrow_mut())(Note::Warn(w)),
        || {
            let mut note = |n: Note| (say.borrow_mut())(n);
            // Whether this puts the tool in `bin` for the first time, when
            // what is said ends with how to start using it.
            let first = |lang: Lang| !crate::bin_dir(home).join(lang.exe()).exists();
            let mut m = Manager::new(home.to_path_buf(), target, releases, &mut note);
            match op {
                // meadowup is replaced in `bin`, and has no toolchains.
                Op::Install {
                    lang: Lang::Meadowup,
                    wanted,
                } => Ok(m.install_meadowup(wanted.as_deref(), false)?.said()),
                Op::Update {
                    lang: Lang::Meadowup,
                } => Ok(m.install_meadowup(None, false)?.said()),
                Op::Install { lang, wanted } => {
                    let req = Request {
                        wanted: wanted.clone(),
                        ..Request::new(*lang)
                    };
                    let was_first = first(*lang);
                    let out = m.install(&req)?;
                    drop(m);
                    installed(home, *lang, out, false, was_first, &finish, &mut note)
                }
                Op::Update { lang } => {
                    let req = Request {
                        updating: true,
                        ..Request::new(*lang)
                    };
                    let was_first = first(*lang);
                    let out = m.install(&req)?;
                    drop(m);
                    installed(home, *lang, out, true, was_first, &finish, &mut note)
                }
                Op::Bundle { wanted } => {
                    let firsts: Vec<(Lang, bool)> =
                        lang::bundle().into_iter().map(|l| (l, first(l))).collect();
                    let done = m.install_bundle(wanted.as_deref(), false)?;
                    drop(m);
                    bundled(home, &done, &firsts, &finish, &mut note)
                }
                Op::Default { lang, name } => {
                    m.set_default(*lang, name)?;
                    Ok(format!("{name} is the default {} now", lang.name()))
                }
                Op::Remove { lang, name } => {
                    m.remove(*lang, name, false)?;
                    Ok(format!("removed {} {name}", lang.name()))
                }
                Op::Vscode { lang, theme } => {
                    // The extension runs the language's server, which comes
                    // with its toolchain: installed first, where it is not.
                    let mut said = Vec::new();
                    drop(m);
                    if vscode::of(*lang).is_none() {
                        return Err(vscode::none_for(*lang));
                    }
                    if first(*lang) {
                        note(Note::Info(format!(
                            "{0} is not installed: installing it first, for `{0} lsp`, \
                             the language server",
                            lang.name()
                        )));
                        let mut m = Manager::new(home.to_path_buf(), target, releases, &mut note);
                        let out = m.install(&Request::new(*lang))?;
                        drop(m);
                        said.push(installed(
                            home, *lang, out, false, true, &finish, &mut note,
                        )?);
                    }
                    let editor = finish.editors.find();
                    // Stopped by Ctrl-C twice, which here is a key: no
                    // signal is caught.
                    let stop = match finish.cancel.as_deref() {
                        Some(flag) => vscode::Stop::When(flag),
                        None => vscode::Stop::Never,
                    };
                    said.push(
                        vscode::install(
                            home,
                            releases,
                            *lang,
                            *theme,
                            editor.as_ref(),
                            stop,
                            &mut note,
                        )
                        .map_err(|f| f.to_string())?,
                    );
                    Ok(said.join("\n"))
                }
            }
        },
    )
}

/// After a bundle: the rest of each install, as [`installed`] does it, and
/// a line for each tool. `firsts` says which were not in `bin` before.
/// meadowup is put in `bin` once at most: the release's, where it brought
/// one, and this one where none did.
fn bundled(
    home: &Path,
    done: &toolchains::Bundled,
    firsts: &[(Lang, bool)],
    finish: &Finish,
    note: &mut dyn FnMut(Note),
) -> Result<String, String> {
    let mut lines = Vec::new();
    let mut placed = done
        .steps
        .iter()
        .any(|(_, s)| matches!(s, Step::Installed(out) if out.meadowup));
    // How to start using it is said once, after the first tool new here.
    let mut hinted = false;
    for (lang, step) in &done.steps {
        match step {
            Step::Installed(out) => {
                let first = !hinted && firsts.iter().any(|(l, f)| l == lang && *f);
                hinted |= first;
                let finish = Finish {
                    place_self: finish.place_self && !placed,
                    ..finish.clone()
                };
                placed |= finish.place_self;
                lines.push(installed(
                    home,
                    *lang,
                    out.clone(),
                    false,
                    first,
                    &finish,
                    note,
                )?);
            }
            Step::WithLanguage(Came::Placed) => {
                lines.push(format!("{} installed with meadow", lang.name()));
            }
            Step::WithLanguage(Came::Unchanged) => {
                lines.push(format!("{} unchanged, as meadow is", lang.name()));
            }
            Step::WithLanguage(Came::NotPlaced) => {
                lines.push(format!(
                    "{} kept: the release's is older than this one, or it has none",
                    lang.name()
                ));
            }
            Step::Skipped(why) => lines.push(format!("{} passed over: {why}", lang.name())),
            Step::Failed(e) => lines.push(format!("{} failed: {e}", lang.name())),
        }
    }
    let failed: Vec<&str> = done.failed().iter().map(|l| l.name()).collect();
    if failed.is_empty() {
        Ok(lines.join("\n"))
    } else {
        Err(format!(
            "{}\ncould not install {}",
            lines.join("\n"),
            failed.join(", ")
        ))
    }
}

/// After an install: the rest of what the command line does, and the line
/// saying what changed -- and after the `first` install of `lang`, how to
/// start using it, as the command line ends.
fn installed(
    home: &Path,
    lang: Lang,
    out: toolchains::Outcome,
    updating: bool,
    first: bool,
    finish: &Finish,
    note: &mut dyn FnMut(Note),
) -> Result<String, String> {
    let name = lang.name();
    for n in &out.notes {
        note(Note::Info(n.clone()));
    }
    let bin = crate::bin_dir(home);
    if !out.changed || out.repaired {
        // Nothing to put in place, but `bin` still goes on the PATH where it
        // is not, as the command line's install does -- not an update's,
        // which leaves the PATH as the person left it (`changes_path`). Or
        // only the default put in `bin`, which held another build.
        let mut said = if out.repaired {
            format!(
                "{name} {} put in bin, which held another build",
                out.build.describe()
            )
        } else {
            format!("{name} unchanged - {}", out.build.describe())
        };
        if crate::changes_path(updating, false)
            && crate::put_on_path(&bin, finish.modify_path, note) == OnPath::Added
        {
            said.push('\n');
            said.push_str(&crate::closing_hint(
                true,
                cfg!(windows),
                name,
                &crate::env_file(home),
                &bin,
            ));
        }
        return Ok(said);
    }
    if finish.place_self && !out.meadowup && crate::install_self(&bin)? {
        note(Note::Info("installing component 'meadowup'".to_string()));
    }
    // An update of a language already in `bin` leaves the PATH alone, and
    // says nothing of it.
    let on_path = crate::changes_path(updating, first)
        && crate::put_on_path(&bin, finish.modify_path, note).is_on();
    for gone in &out.removed {
        note(Note::Info(format!(
            "removed {name} {gone}, which this replaces"
        )));
    }
    for b in &out.also {
        note(Note::Info(format!(
            "{} {} installed for it{}",
            b.lang.name(),
            b.describe(),
            if b.default { ", as the default" } else { "" }
        )));
    }
    let mut said = format!(
        "{name} {} - {}",
        if updating { "updated" } else { "installed" },
        out.build.describe()
    );
    if first && bin.join(lang.exe()).exists() {
        said.push('\n');
        said.push_str(&crate::closing_hint(
            on_path,
            cfg!(windows),
            name,
            &crate::env_file(home),
            &bin,
        ));
    }
    Ok(said)
}

/// What a release is to the list: the newest stable one is recommended,
/// the newest nightly the latest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Tags {
    recommended: bool,
    latest: bool,
}

impl Tags {
    fn of(channel: Channel) -> Tags {
        Tags {
            recommended: channel == Channel::Stable,
            latest: channel == Channel::Nightly,
        }
    }

    fn or(self, other: Tags) -> Tags {
        Tags {
            recommended: self.recommended || other.recommended,
            latest: self.latest || other.latest,
        }
    }
}

/// The newest release of a repository on a channel, as GitHub said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newest {
    pub repo: &'static str,
    pub channel: Channel,
    pub release: Release,
}

/// What GitHub has said of the newest releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Looked {
    /// Not yet: it is being asked.
    Asking,
    /// What it said, and what it would not say.
    Said {
        newest: Vec<Newest>,
        failed: Vec<String>,
    },
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    /// Every tool at once: `meadowup install bundle`.
    Bundle,
    /// A tool's first line: the channel it follows, and why it cannot be
    /// installed here, where it cannot.
    Lang {
        lang: Lang,
        follows: &'static str,
        unsupported: bool,
    },
    /// A toolchain installed, and what the newest releases say of it.
    Build(Build, Tags),
    /// A newest release that is not installed.
    Release {
        lang: Lang,
        channel: Channel,
        release: Release,
    },
    /// A tool with nothing installed.
    Nothing(Lang),
    /// A tool no release publishes yet.
    NotYet(Lang),
    /// The meadowup in `bin`, what it says of its version, and what the
    /// newest releases say of it.
    Meadowup(Option<String>, Tags),
    /// A language's last line: whether its language server is in `bin`,
    /// and what of its VS Code extension the editor has.
    Editor { lang: Lang, server: bool },
}

impl Row {
    /// The tool it is a line of; `None` for the bundle's.
    fn lang(&self) -> Option<Lang> {
        match self {
            Row::Bundle => None,
            Row::Lang { lang, .. }
            | Row::Nothing(lang)
            | Row::NotYet(lang)
            | Row::Editor { lang, .. }
            | Row::Release { lang, .. } => Some(*lang),
            Row::Meadowup(..) => Some(Lang::Meadowup),
            Row::Build(b, _) => Some(b.lang),
        }
    }
}

/// What the editor has of the extensions, as far as is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extensions {
    /// Not known yet: the editor is being asked.
    Asking,
    /// No editor command was found.
    NoEditor,
    /// What the editor called `editor` has installed: each extension and
    /// its version; `None` where it would not say.
    Listed {
        editor: &'static str,
        list: Option<Vec<(String, String)>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Info,
    Warn,
    Error,
    Done,
    /// What the window says of its own keys -- one change at a time, type a
    /// version -- drawn as a warning, and not said again once it is closed.
    Hint,
}

/// What an install is of: one tool, or the bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Tool(Lang),
    Bundle,
}

/// What the keys do now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Browse,
    Help,
    /// Choosing what of a tool, or of the bundle, to install: [`CHOICES`],
    /// the last of which is a version or tag typed in.
    Install {
        pick: Pick,
        choice: usize,
        typed: String,
    },
    /// Asking before a change that takes something away.
    Confirm(Op),
    /// Choosing what of VS Code's to install for `lang`: [`VSCODE_CHOICES`].
    Vscode {
        lang: Lang,
        choice: usize,
    },
}

const CHOICES: [&str; 3] = ["stable", "nightly", "a version or tag: "];

const VSCODE_CHOICES: [&str; 2] = ["the extension", "the extension and the Meadow theme"];

/// The most of the log kept.
const LOG: usize = 500;

/// The window's colours, or with none, what stands in for them: bold,
/// reversed and dim, which `NO_COLOR` leaves alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    colour: bool,
}

impl Palette {
    pub fn new(colour: bool) -> Palette {
        Palette { colour }
    }

    fn pick(&self, coloured: Style, plain: Style) -> Style {
        if self.colour { coloured } else { plain }
    }

    /// The bar across the top.
    fn bar(&self) -> Style {
        self.pick(
            Style::new().fg(Color::White).bg(Color::Blue),
            Style::new().add_modifier(Modifier::REVERSED),
        )
    }

    /// The program's name in the bar.
    fn badge(&self) -> Style {
        self.pick(
            Style::new()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD),
        )
    }

    /// A tool's name, at the head of its lines.
    fn heading(&self) -> Style {
        self.pick(
            Style::new()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    /// The default: installed, and the one on the PATH.
    fn default(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    fn installed(&self) -> Style {
        self.pick(Style::new().fg(Color::Green), Style::new())
    }

    fn recommended(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    fn latest(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    /// What is not installed, and what is said in passing.
    fn dim(&self) -> Style {
        self.pick(
            Style::new().fg(Color::DarkGray),
            Style::new().add_modifier(Modifier::DIM),
        )
    }

    /// A tool no release publishes yet, or not built here.
    fn unavailable(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Red).add_modifier(Modifier::DIM),
            Style::new().add_modifier(Modifier::DIM | Modifier::ITALIC),
        )
    }

    /// The bundle's line.
    fn bundle(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    /// The line selected.
    fn selected(&self) -> Style {
        self.pick(
            Style::new().bg(Color::Blue).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::REVERSED),
        )
    }

    /// A key, in the keys at the foot and in help.
    fn key(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    fn warn(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    fn error(&self) -> Style {
        self.pick(
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
            Style::new().add_modifier(Modifier::BOLD),
        )
    }

    fn gauge(&self) -> Style {
        self.pick(Style::new().fg(Color::Cyan), Style::new())
    }

    fn border(&self) -> Style {
        self.pick(Style::new().fg(Color::Blue), Style::new())
    }
}

/// What is shown, and what the keys do to it.
pub struct App {
    home: PathBuf,
    target: Option<&'static str>,
    rows: Vec<Row>,
    at: usize,
    log: Vec<(Level, String)>,
    /// The download running: bytes so far, and of how many.
    download: Option<(u64, Option<u64>)>,
    mode: Mode,
    running: Option<Op>,
    /// Asked to quit while a change was running: quit when it is done.
    quitting: bool,
    /// Asked twice: quit now, leaving it part way.
    stopped: bool,
    quit: bool,
    /// What the editor has of the extensions.
    extensions: Extensions,
    /// A change to the extensions is over: the editor is to be asked again.
    relist: bool,
    /// What GitHub said of the newest releases.
    looked: Looked,
    palette: Palette,
}

impl App {
    /// The window, uncoloured: [`App::coloured`] colours it.
    pub fn new(home: &Path, target: Option<&'static str>) -> App {
        let mut app = App {
            home: home.to_path_buf(),
            target,
            rows: Vec::new(),
            at: 0,
            log: Vec::new(),
            download: None,
            mode: Mode::Browse,
            running: None,
            quitting: false,
            stopped: false,
            quit: false,
            extensions: Extensions::Asking,
            relist: false,
            looked: Looked::Asking,
            palette: Palette::new(false),
        };
        app.refresh();
        app.at = app
            .first_build()
            .or_else(|| app.rows.iter().position(|r| matches!(r, Row::Lang { .. })))
            .unwrap_or(0);
        app
    }

    /// The window drawn in colour, or not.
    pub fn coloured(mut self, colour: bool) -> App {
        self.palette = Palette::new(colour);
        self
    }

    /// Whether it is time to close the window.
    pub fn done(&self) -> bool {
        self.quit
    }

    /// Read what is installed again, staying on the toolchain selected.
    pub fn refresh(&mut self) {
        let was = self.rows.get(self.at).cloned();
        self.rows.clear();
        self.rows.push(Row::Bundle);
        let bin = crate::bin_dir(&self.home);
        for lang in Lang::tools() {
            let follows = toolchains::channel(
                &self.home,
                if lang.has_toolchains() {
                    lang
                } else {
                    Lang::Meadow
                },
            )
            .name();
            self.rows.push(Row::Lang {
                lang,
                follows,
                unsupported: self.target.is_some_and(|t| lang.unsupported(t).is_some()),
            });
            let newest = self.newest(lang);
            if !lang.has_toolchains() {
                let version = crate::version_of(&bin.join(lang.exe()));
                // A release of the version in `bin` is the one there; what
                // a nightly's meadowup says of itself does not tell one
                // nightly from the next, so a nightly is always offered.
                let have = version.as_deref().map(toolchains::number);
                let mut tags = Tags::default();
                let mut others = Vec::new();
                for (channel, release) in newest {
                    let theirs = release.tag.strip_prefix('v');
                    if have.is_some() && theirs == have {
                        tags = tags.or(Tags::of(channel));
                    } else {
                        others.push(Row::Release {
                            lang,
                            channel,
                            release,
                        });
                    }
                }
                self.rows.push(Row::Meadowup(version, tags));
                self.rows.extend(others);
                continue;
            }
            let builds = toolchains::installed(&self.home, lang);
            let mut shown = Vec::new();
            for b in &builds {
                let mut tags = Tags::default();
                for (channel, r) in &newest {
                    if toolchains::toolchain_name(&r.tag, r.name.as_deref()) == b.name {
                        tags = tags.or(Tags::of(*channel));
                        shown.push(*channel);
                    }
                }
                self.rows.push(Row::Build(b.clone(), tags));
            }
            for (channel, release) in newest {
                if !shown.contains(&channel) {
                    self.rows.push(Row::Release {
                        lang,
                        channel,
                        release,
                    });
                }
            }
            if !self
                .rows
                .last()
                .is_some_and(|r| matches!(r, Row::Build(..) | Row::Release { .. }))
            {
                self.rows.push(if self.offered(lang) {
                    Row::Nothing(lang)
                } else {
                    Row::NotYet(lang)
                });
            }
            if vscode::of(lang).is_some() {
                self.rows.push(Row::Editor {
                    lang,
                    server: bin.join(lang.exe()).is_file(),
                });
            }
        }
        let same = |r: &Row| match (&was, r) {
            (Some(Row::Build(a, _)), Row::Build(b, _)) => a.lang == b.lang && a.name == b.name,
            // A tool's line, whatever channel it follows now.
            (Some(Row::Lang { lang: a, .. }), Row::Lang { lang: b, .. }) => a == b,
            // And its editor's, whatever is installed now.
            (Some(Row::Editor { lang: a, .. }), Row::Editor { lang: b, .. }) => a == b,
            (Some(Row::Meadowup(..)), Row::Meadowup(..)) => true,
            (
                Some(Row::Release {
                    lang: a,
                    channel: c,
                    ..
                }),
                Row::Release {
                    lang: b,
                    channel: d,
                    ..
                },
            ) => a == b && c == d,
            (Some(a), b) => a == b,
            (None, _) => false,
        };
        self.at = match self.rows.iter().position(same) {
            Some(i) => i,
            // Gone: the nearest line of the same tool.
            None => match was.and_then(|r| r.lang()) {
                None => 0,
                Some(lang) => {
                    let mine: Vec<usize> = (0..self.rows.len())
                        .filter(|&i| self.rows[i].lang() == Some(lang))
                        .collect();
                    mine.iter()
                        .copied()
                        .find(|&i| !matches!(self.rows[i], Row::Lang { .. }))
                        .or(mine.first().copied())
                        .unwrap_or(0)
                }
            },
        };
    }

    /// The newest releases of `lang` that hold its asset for this machine,
    /// as GitHub said: stable first.
    fn newest(&self, lang: Lang) -> Vec<(Channel, Release)> {
        let Looked::Said { newest, .. } = &self.looked else {
            return Vec::new();
        };
        let target = self.target.unwrap_or("unknown");
        let mut found: Vec<(Channel, Release)> = newest
            .iter()
            .filter(|n| n.repo == lang.repo())
            .filter(|n| lang.in_release(n.release.assets.as_deref(), target) != Some(false))
            // A tool not published yet is offered only from a release that
            // is known to hold it.
            .filter(|n| {
                lang.not_yet().is_none()
                    || lang.in_release(n.release.assets.as_deref(), target) == Some(true)
            })
            .map(|n| (n.channel, n.release.clone()))
            .collect();
        found.sort_by_key(|(c, _)| *c == Channel::Nightly);
        found
    }

    /// Whether `lang` may be installed: it is published, or a release is
    /// known to hold it after all.
    fn offered(&self, lang: Lang) -> bool {
        lang.not_yet().is_none() || !self.newest(lang).is_empty()
    }

    fn first_build(&self) -> Option<usize> {
        self.rows.iter().position(|r| matches!(r, Row::Build(..)))
    }

    fn say(&mut self, level: Level, text: impl AsRef<str>) {
        for line in crate::ui::printable(text.as_ref()).lines() {
            self.log.push((level, line.to_string()));
        }
        let over = self.log.len().saturating_sub(LOG);
        self.log.drain(..over);
    }

    /// Something the running change said.
    pub fn note(&mut self, note: Note) {
        match note {
            Note::Info(s) => self.say(Level::Info, s),
            Note::Warn(s) => self.say(Level::Warn, s),
            Note::Download(Download::Started(total)) => self.download = Some((0, total)),
            Note::Download(Download::Got(n)) => {
                if let Some((done, _)) = &mut self.download {
                    *done = n;
                }
            }
            Note::Download(Download::Finished(n)) => {
                let total = self.download.and_then(|(_, t)| t);
                self.download = None;
                self.say(
                    Level::Info,
                    match total {
                        Some(t) if t != n => format!(
                            "downloaded {} of {}",
                            crate::ui::size(n),
                            crate::ui::size(t)
                        ),
                        _ => format!("downloaded {}", crate::ui::size(n)),
                    },
                );
            }
            Note::Download(Download::Abandoned) => self.download = None,
        }
    }

    /// What the editor has of the extensions, now it has said.
    pub fn listed(&mut self, extensions: Extensions) {
        self.extensions = extensions;
    }

    /// What GitHub said of the newest releases, now it has.
    pub fn looked(&mut self, looked: Looked) {
        if let Looked::Said { failed, .. } = &looked
            && let Some(first) = failed.first()
        {
            let said = format!("could not ask GitHub what is newest: {first}");
            self.say(Level::Warn, said);
        }
        self.looked = looked;
        self.refresh();
    }

    /// Whether the editor is to be asked again what it has, a change to the
    /// extensions being over; asking only once.
    pub fn take_relist(&mut self) -> bool {
        std::mem::take(&mut self.relist)
    }

    /// The running change is over.
    pub fn finished(&mut self, done: Result<String, String>) {
        self.download = None;
        let op = self.running.take();
        if matches!(op, Some(Op::Vscode { .. })) {
            self.relist = true;
        }
        match done {
            // Not twice, where the change said it last already: `removed
            // meadow X`.
            Ok(said) => {
                if self.log.last().is_some_and(|(_, l)| *l == said) {
                    self.log.pop();
                }
                self.say(Level::Done, said);
                // Asked to stop just as it finished: it was not stopped.
                self.stopped = false;
            }
            Err(e) => {
                let what = op.map(|o| o.doing()).unwrap_or_default();
                self.say(Level::Error, format!("{what} failed: {e}"));
            }
        }
        self.refresh();
        if self.quitting {
            self.quit = true;
        }
    }

    /// A key pressed; answering the change to start, if it asks for one.
    pub fn key(&mut self, key: KeyEvent) -> Option<Op> {
        // Windows tells of a key let go of as well as pressed.
        if key.kind != KeyEventKind::Press {
            return None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if ctrl && !alt && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.ctrl_c();
            return None;
        }
        // Ctrl-D is not `d`, nor Alt-I `i`. Both at once is AltGr as Windows
        // tells of it, and what is typed with AltGr is a character like any
        // other: on some keyboards, a digit or a `.`. But never an ASCII
        // letter, and never Enter or Esc -- those, with both held, are a
        // chord (Ctrl-Alt-U), not a key, and do nothing.
        let altgr = |code: KeyCode| matches!(code, KeyCode::Char(c) if !c.is_ascii_alphabetic());
        if (ctrl || alt) && !(ctrl && alt && altgr(key.code)) {
            return None;
        }
        match std::mem::replace(&mut self.mode, Mode::Browse) {
            Mode::Browse => self.browse(key),
            Mode::Help => None,
            Mode::Install {
                pick,
                choice,
                typed,
            } => self.choose(key, pick, choice, typed),
            Mode::Confirm(op) => match key.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => self.start(op),
                _ => None,
            },
            Mode::Vscode { lang, choice } => self.choose_vscode(key, lang, choice),
        }
    }

    fn ask_to_quit(&mut self) {
        match &self.running {
            None => self.quit = true,
            Some(op) => {
                if !self.quitting {
                    let doing = op.doing();
                    self.say(
                        Level::Hint,
                        format!("closing once {doing} is done; Ctrl-C again stops it now"),
                    );
                }
                self.quitting = true;
            }
        }
    }

    /// Ctrl-C: quit, and pressed again while a change runs, stop it -- as
    /// it stops one on the command line, where it is not a key but a signal.
    /// For a download that will not finish, which nothing else would end.
    fn ctrl_c(&mut self) {
        if self.running.is_some() && self.quitting {
            self.stopped = true;
            self.quit = true;
        } else {
            self.ask_to_quit();
        }
    }

    /// Whether the change running is to be stopped part way.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn start(&mut self, op: Op) -> Option<Op> {
        if let Some(running) = &self.running {
            let doing = running.doing();
            self.say(Level::Hint, format!("{doing} first: one change at a time"));
            return None;
        }
        self.say(Level::Done, format!("{}...", op.doing()));
        self.running = Some(op.clone());
        Some(op)
    }

    fn selected(&self) -> Option<&Row> {
        self.rows.get(self.at)
    }

    /// The tool selected, or where the bundle's line is, a word that a
    /// tool is to be selected for `what`.
    fn selected_tool(&mut self, what: &str) -> Option<Lang> {
        match self.selected()?.lang() {
            Some(lang) => Some(lang),
            None => {
                self.say(
                    Level::Hint,
                    format!("select a tool to {what} it: the bundle is all of them"),
                );
                None
            }
        }
    }

    /// Why `lang` cannot be installed here, said, or `false`.
    fn refused(&mut self, lang: Lang) -> bool {
        if let Some(why) = self.target.and_then(|t| lang.unsupported(t)) {
            self.say(Level::Error, why);
            return true;
        }
        if !self.offered(lang)
            && let Some(not_yet) = lang.not_yet()
        {
            self.say(Level::Error, not_yet);
            return true;
        }
        false
    }

    fn browse(&mut self, key: KeyEvent) -> Option<Op> {
        let last = self.rows.len().saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.at = self.at.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.at = (self.at + 1).min(last),
            KeyCode::Home | KeyCode::Char('g') => self.at = 0,
            KeyCode::End | KeyCode::Char('G') => self.at = last,
            KeyCode::Char('q') | KeyCode::Esc => self.ask_to_quit(),
            KeyCode::Char('?') | KeyCode::F(1) => self.mode = Mode::Help,
            KeyCode::Char('r') => {
                self.refresh();
                self.say(Level::Info, "read what is installed again");
            }
            KeyCode::Char('b') => self.pick(Pick::Bundle),
            KeyCode::Char('i') => match self.selected()? {
                Row::Bundle => self.pick(Pick::Bundle),
                // A newest release not installed: that one.
                Row::Release { lang, channel, .. } => {
                    let op = Op::Install {
                        lang: *lang,
                        wanted: Some(channel.name().to_string()),
                    };
                    return self.start(op);
                }
                row => {
                    let lang = row.lang()?;
                    if self.refused(lang) {
                        return None;
                    }
                    self.pick(Pick::Tool(lang));
                }
            },
            KeyCode::Char('u') => {
                let lang = self.selected_tool("update")?;
                if self.refused(lang) {
                    return None;
                }
                return self.start(Op::Update { lang });
            }
            KeyCode::Char('d') | KeyCode::Enter => match self.selected()? {
                Row::Bundle => self.pick(Pick::Bundle),
                Row::Release { lang, channel, .. } => {
                    let op = Op::Install {
                        lang: *lang,
                        wanted: Some(channel.name().to_string()),
                    };
                    return self.start(op);
                }
                Row::Build(b, _) => {
                    if b.default {
                        let said = format!("{} is already the default {}", b.name, b.lang.name());
                        self.say(Level::Info, said);
                        return None;
                    }
                    let op = Op::Default {
                        lang: b.lang,
                        name: b.name.clone(),
                    };
                    return self.start(op);
                }
                _ => {}
            },
            KeyCode::Char('e') => {
                let lang = self.selected_tool("install the VS Code extension of")?;
                if vscode::of(lang).is_none() {
                    self.say(Level::Error, vscode::none_for(lang));
                    return None;
                }
                // Its server comes with its toolchain, which is installed
                // first where it is not: not where it is not built.
                let server = crate::bin_dir(&self.home).join(lang.exe()).is_file();
                if !server && let Some(why) = self.target.and_then(|t| lang.unsupported(t)) {
                    self.say(Level::Error, why);
                    return None;
                }
                self.mode = Mode::Vscode { lang, choice: 0 };
            }
            KeyCode::Char('x') | KeyCode::Delete => match self.selected()? {
                Row::Build(b, _) => {
                    self.mode = Mode::Confirm(Op::Remove {
                        lang: b.lang,
                        name: b.name.clone(),
                    });
                }
                Row::Meadowup(..) => {
                    let said = "meadowup is taken away with everything else, by \
                                `meadowup uninstall`";
                    self.say(Level::Hint, said);
                }
                _ => {}
            },
            _ => {}
        }
        None
    }

    fn pick(&mut self, pick: Pick) {
        self.mode = Mode::Install {
            pick,
            choice: 0,
            typed: String::new(),
        };
    }

    fn choose(
        &mut self,
        key: KeyEvent,
        pick: Pick,
        choice: usize,
        mut typed: String,
    ) -> Option<Op> {
        let typing = choice == CHOICES.len() - 1;
        let mut choice = choice;
        match key.code {
            KeyCode::Esc => return None,
            KeyCode::Up => choice = choice.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => choice = (choice + 1).min(CHOICES.len() - 1),
            KeyCode::Backspace if typing => {
                typed.pop();
            }
            KeyCode::Enter => {
                let wanted = match choice {
                    0 | 1 => CHOICES[choice].to_string(),
                    _ => typed.trim().to_string(),
                };
                if wanted.is_empty() {
                    self.say(
                        Level::Hint,
                        "type a version, such as 0.5.0, or a release's tag",
                    );
                } else {
                    let wanted = Some(wanted);
                    return self.start(match pick {
                        Pick::Tool(lang) => Op::Install { lang, wanted },
                        Pick::Bundle => Op::Bundle { wanted },
                    });
                }
            }
            // A tag is short, and only of these: see `crate::valid_tag`.
            KeyCode::Char(c)
                if (c.is_ascii_alphanumeric() || "._-+".contains(c)) && typed.len() < 64 =>
            {
                choice = CHOICES.len() - 1;
                typed.push(c);
            }
            _ => {}
        }
        self.mode = Mode::Install {
            pick,
            choice,
            typed,
        };
        None
    }

    fn choose_vscode(&mut self, key: KeyEvent, lang: Lang, choice: usize) -> Option<Op> {
        let mut choice = choice;
        match key.code {
            KeyCode::Esc => return None,
            KeyCode::Up => choice = choice.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => choice = (choice + 1).min(VSCODE_CHOICES.len() - 1),
            KeyCode::Enter => {
                return self.start(Op::Vscode {
                    lang,
                    theme: choice == 1,
                });
            }
            _ => {}
        }
        self.mode = Mode::Vscode { lang, choice };
        None
    }

    /// Draw it all.
    pub fn draw(&self, f: &mut Frame) {
        let log_height = 9.min(f.area().height / 3).max(3);
        let [bar, list, log, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(log_height),
            Constraint::Length(1),
        ])
        .areas(f.area());
        f.render_widget(self.bar(bar.width), bar);
        let (list_widget, mut state) = self.list(list.width, true);
        f.render_stateful_widget(list_widget, list, &mut state);
        self.draw_log(f, log);
        f.render_widget(Paragraph::new(self.keys()), keys);
        match &self.mode {
            Mode::Browse => {}
            Mode::Help => self.draw_help(f),
            Mode::Install {
                pick,
                choice,
                typed,
            } => self.draw_install(f, *pick, *choice, typed),
            Mode::Vscode { lang, choice } => self.draw_vscode(f, *lang, *choice),
            Mode::Confirm(op) => {
                let area = centred(f.area(), 60, 5);
                f.render_widget(Clear, area);
                let text = vec![
                    Line::from(format!("{}?", capitalised(&op.doing()))),
                    Line::from(""),
                    Line::from(vec![
                        Span::styled("y", self.palette.key()),
                        Span::styled("  yes        any other key  no", self.palette.dim()),
                    ]),
                ];
                f.render_widget(
                    Paragraph::new(text)
                        .wrap(Wrap { trim: true })
                        .block(self.block(" are you sure ")),
                    area,
                );
            }
        }
    }

    /// A bordered box with `title`.
    fn block<'a>(&self, title: impl Into<Line<'a>>) -> Block<'a> {
        Block::bordered()
            .border_style(self.palette.border())
            .title(title)
    }

    /// The bar across the top: meadowup and its version, the home, and the
    /// machine, `width` wide.
    fn bar(&self, width: u16) -> Paragraph<'static> {
        let name = format!(" meadowup {} ", env!("CARGO_PKG_VERSION"));
        let target = format!("{} ", self.target.unwrap_or("unknown machine"));
        // The home as a person would write it, and where it does not fit,
        // its end: which home it is.
        let room = (width as usize)
            .saturating_sub(name.chars().count() + target.chars().count() + 3)
            .max(8);
        let home: Vec<char> = shown_home(&self.home).chars().collect();
        let home = if home.len() > room {
            let tail: String = home[home.len() - (room - 1)..].iter().collect();
            format!("  …{tail}")
        } else {
            format!("  {}", home.iter().collect::<String>())
        };
        let used = name.chars().count() + home.chars().count() + target.chars().count();
        let gap = (width as usize).saturating_sub(used).max(1);
        Paragraph::new(Line::from(vec![
            Span::styled(name, self.palette.badge()),
            Span::raw(home),
            Span::raw(" ".repeat(gap)),
            Span::raw(target),
        ]))
        .style(self.palette.bar())
    }

    /// The list of tools, `width` wide, and which line is selected: none,
    /// where it is printed rather than drawn (`selecting` false).
    fn list(&self, width: u16, selecting: bool) -> (List<'static>, ListState) {
        let p = self.palette;
        let width = width.saturating_sub(8) as usize;
        let name_width = self
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Build(b, _) => Some(b.name.chars().count()),
                Row::Release { release, .. } => Some(
                    toolchains::toolchain_name(&release.tag, release.name.as_deref())
                        .chars()
                        .count(),
                ),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            .clamp(8, (width / 2).max(8));
        let tags = |t: Tags| {
            let mut spans = Vec::new();
            if t.recommended {
                spans.push(Span::styled("  recommended", p.recommended()));
            }
            if t.latest {
                spans.push(Span::styled("  latest", p.latest()));
            }
            spans
        };
        let pad = |s: &str| format!("{s:<name_width$}");
        let items: Vec<ListItem> = self
            .rows
            .iter()
            .map(|r| match r {
                Row::Bundle => ListItem::new(Line::from(vec![
                    Span::raw("   "),
                    Span::styled("everything at once", p.bundle()),
                    Span::styled(format!("  {}: press b", lang::bundle_names()), p.dim()),
                ])),
                Row::Lang {
                    lang,
                    follows,
                    unsupported,
                } => {
                    let mut spans = vec![
                        Span::styled(lang.name(), p.heading()),
                        Span::styled(format!("  {}", lang.info().summary), p.dim()),
                    ];
                    if *unsupported {
                        spans.push(Span::styled(
                            "  not built for this machine",
                            p.unavailable(),
                        ));
                    } else if !self.offered(*lang) {
                        spans.push(Span::styled("  not yet available", p.unavailable()));
                    } else {
                        spans.push(Span::styled(format!("  follows {follows}"), p.dim()));
                    }
                    ListItem::new(Line::from(spans))
                }
                Row::Nothing(_) => ListItem::new(Line::from(Span::styled(
                    "    nothing installed: press i",
                    p.dim(),
                ))),
                Row::NotYet(lang) => {
                    let said = match lang.info().published {
                        lang::Published::NotYet { meanwhile: Some(m) } => {
                            format!("not yet available: {m} does its work meanwhile")
                        }
                        _ => "not yet available".to_string(),
                    };
                    ListItem::new(Line::from(Span::styled(
                        format!("    {said}"),
                        p.unavailable(),
                    )))
                }
                Row::Meadowup(version, t) => {
                    let line = match version {
                        Some(v) => {
                            let mut spans = vec![
                                Span::styled(" ✔✔ ", p.default()),
                                Span::styled(pad("in bin"), p.default()),
                                Span::raw(format!("  {v}")),
                            ];
                            spans.extend(tags(*t));
                            Line::from(spans)
                        }
                        None => Line::from(vec![
                            Span::styled(" ✗  ", p.dim()),
                            Span::styled(pad("not in bin"), p.dim()),
                            Span::styled("  press i to put a release's there", p.dim()),
                        ]),
                    };
                    ListItem::new(line)
                }
                Row::Editor { lang, server } => {
                    let server = if *server {
                        format!("language server: {} lsp", lang.name())
                    } else {
                        "no language server: press e".to_string()
                    };
                    let line = format!("    {server}   {}", self.editor_said(*lang));
                    ListItem::new(Line::from(Span::styled(line, p.dim())))
                }
                Row::Build(b, t) => {
                    let (mark, style) = if b.default {
                        (" ✔✔ ", p.default())
                    } else {
                        (" ✔  ", p.installed())
                    };
                    let mut said = b.describe();
                    if b.legacy() {
                        said.push_str(", in bin only");
                    }
                    let mut spans = vec![
                        Span::styled(mark, style),
                        Span::styled(pad(&b.name), style),
                        Span::raw(format!("  {said}")),
                    ];
                    spans.extend(tags(*t));
                    ListItem::new(Line::from(spans))
                }
                Row::Release {
                    lang,
                    channel,
                    release,
                } => {
                    let name = toolchains::toolchain_name(&release.tag, release.name.as_deref());
                    let said = match release.name.as_deref() {
                        Some(n) if toolchains::dated(n).is_some() => n.to_string(),
                        _ => release.tag.trim_start_matches('v').to_string(),
                    };
                    // meadowup has no toolchains: a release of it is one to
                    // put in `bin`, not one that is missing.
                    let mark = if lang.has_toolchains() {
                        " ✗  "
                    } else {
                        "    "
                    };
                    let mut spans = vec![
                        Span::styled(mark, p.dim()),
                        Span::styled(pad(&name), p.dim()),
                        Span::styled(format!("  {said}"), p.dim()),
                    ];
                    spans.extend(tags(Tags::of(*channel)));
                    ListItem::new(Line::from(spans))
                }
            })
            .collect();
        let legend = Line::from(vec![
            Span::raw(" "),
            Span::styled("✔✔", p.default()),
            Span::styled(" default, on the PATH  ", p.dim()),
            Span::styled("✔", p.installed()),
            Span::styled(" installed  ", p.dim()),
            Span::styled("✗", p.dim()),
            Span::styled(" not installed  ", p.dim()),
            Span::styled("recommended", p.recommended()),
            Span::raw("  "),
            Span::styled("latest", p.latest()),
            Span::raw(" "),
        ]);
        let list = List::new(items)
            .block(self.block(" tools ").title_bottom(legend))
            .highlight_symbol(">")
            .highlight_style(p.selected());
        let state = ListState::default().with_selected(selecting.then_some(self.at));
        (list, state)
    }

    /// What the editor has of `lang`'s extension, for its line.
    fn editor_said(&self, lang: Lang) -> String {
        match &self.extensions {
            Extensions::Asking => "VS Code: asking...".to_string(),
            Extensions::NoEditor => {
                "no VS Code command found: e downloads the extension".to_string()
            }
            Extensions::Listed { editor, list: None } => {
                format!("{editor}: would not list its extensions")
            }
            Extensions::Listed {
                editor,
                list: Some(list),
            } => {
                let installed = vscode::of(lang).and_then(|e| vscode::version_installed(list, &e));
                let mut has = vec![match installed {
                    Some(v) => format!("extension {v}"),
                    None => "no extension: press e".to_string(),
                }];
                if lang == Lang::Meadow
                    && let Some(v) = vscode::version_installed(list, &vscode::THEME)
                {
                    has.push(format!("theme {v}"));
                }
                format!("{editor}: {}", has.join(", "))
            }
        }
    }

    fn draw_log(&self, f: &mut Frame, area: Rect) {
        let p = self.palette;
        let title = match &self.running {
            Some(op) => format!(" {}... ", op.doing()),
            None => " log ".to_string(),
        };
        let block = self.block(title);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let (text_area, bar) = match self.download {
            Some(_) if inner.height >= 2 => {
                let [t, b] =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
                (t, Some(b))
            }
            _ => (inner, None),
        };
        let shown = text_area.height as usize;
        let start = self.log.len().saturating_sub(shown);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let lines: Vec<Line> = self.log[start..]
            .iter()
            .map(|(level, text)| match level {
                Level::Info => {
                    Line::from(vec![Span::styled("info: ", bold), Span::raw(text.as_str())])
                }
                Level::Warn | Level::Hint => Line::from(vec![
                    Span::styled("warning: ", p.warn()),
                    Span::raw(text.as_str()),
                ]),
                Level::Error => Line::from(vec![
                    Span::styled("error: ", p.error()),
                    Span::raw(text.as_str()),
                ]),
                Level::Done => Line::from(Span::styled(text.as_str(), bold)),
            })
            .collect();
        f.render_widget(Paragraph::new(lines), text_area);
        if let (Some(bar), Some((done, total))) = (bar, self.download) {
            let label = match total.filter(|&t| t > 0) {
                Some(t) => format!("{} / {}", crate::ui::size(done.min(t)), crate::ui::size(t)),
                None => crate::ui::size(done),
            };
            let ratio = match total.filter(|&t| t > 0) {
                Some(t) => (done.min(t) as f64 / t as f64).clamp(0.0, 1.0),
                None => 0.0,
            };
            f.render_widget(
                Gauge::default()
                    .ratio(ratio)
                    .label(label)
                    .gauge_style(p.gauge()),
                bar,
            );
        }
    }

    fn draw_help(&self, f: &mut Frame) {
        let keys = [
            ("↑ ↓  k j", "move"),
            (
                "i",
                "install this tool: stable, nightly or a version; on a release, that one",
            ),
            (
                "b",
                "install the bundle: every language, and the tools of its release",
            ),
            ("u", "update this tool: its newest replaces the default"),
            (
                "d  Enter",
                "make this toolchain the default, the one on the PATH",
            ),
            ("x  Delete", "remove this toolchain"),
            (
                "e",
                "install this language's VS Code extension, and its language server",
            ),
            ("r", "read what is installed again"),
            ("q  Esc", "close"),
        ];
        let mut text: Vec<Line> = keys
            .iter()
            .map(|(k, what)| {
                Line::from(vec![
                    Span::styled(format!("{k:<11}"), self.palette.key()),
                    Span::raw(*what),
                ])
            })
            .collect();
        text.push(Line::from(""));
        text.push(Line::from(Span::styled(
            format!("The bundle is {}.", lang::bundle_names()),
            self.palette.dim(),
        )));
        text.push(Line::from(Span::styled(
            "The command line does all of this too: `meadowup help`.",
            self.palette.dim(),
        )));
        text.push(Line::from(Span::styled(
            "Any key to go back.",
            self.palette.dim(),
        )));
        let area = centred(f.area(), 84, text.len() as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(self.block(" keys ")),
            area,
        );
    }

    fn draw_install(&self, f: &mut Frame, pick: Pick, choice: usize, typed: &str) {
        let p = self.palette;
        let mut text: Vec<Line> = CHOICES
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let pointer = if i == choice { "> " } else { "  " };
                let mut spans = vec![Span::raw(pointer), Span::raw(*c)];
                if i == CHOICES.len() - 1 {
                    spans.push(Span::styled(
                        typed.to_string(),
                        Style::new().add_modifier(Modifier::BOLD),
                    ));
                    if i == choice {
                        spans.push(Span::styled(
                            "_",
                            Style::new().add_modifier(Modifier::SLOW_BLINK),
                        ));
                    }
                }
                let line = Line::from(spans);
                if i == choice {
                    line.style(p.selected())
                } else {
                    line
                }
            })
            .collect();
        text.push(Line::from(""));
        let title = match pick {
            Pick::Tool(lang) => format!(" install {} ", lang.name()),
            Pick::Bundle => {
                for line in [
                    format!("{}:", lang::bundle_names()),
                    "each from its language's release; a version is Meadow's".to_string(),
                ] {
                    text.push(Line::from(Span::styled(line, p.dim())));
                }
                " install the bundle ".to_string()
            }
        };
        text.push(Line::from(vec![
            Span::styled("Enter", p.key()),
            Span::raw("  install     "),
            Span::styled("Esc", p.key()),
            Span::raw("  back"),
        ]));
        let area = centred(f.area(), 64, text.len() as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(self.block(title)),
            area,
        );
    }

    fn draw_vscode(&self, f: &mut Frame, lang: Lang, choice: usize) {
        let p = self.palette;
        let mut text: Vec<Line> = VSCODE_CHOICES
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let pointer = if i == choice { "> " } else { "  " };
                let line = Line::from(vec![Span::raw(pointer), Span::raw(*c)]);
                if i == choice {
                    line.style(p.selected())
                } else {
                    line
                }
            })
            .collect();
        text.push(Line::from(""));
        if !crate::bin_dir(&self.home).join(lang.exe()).is_file() {
            let first = format!(
                "{} is installed first, for `{} lsp`",
                lang.name(),
                lang.name()
            );
            text.push(Line::from(Span::styled(first, p.dim())));
        }
        text.push(Line::from(vec![
            Span::styled("Enter", p.key()),
            Span::raw("  install     "),
            Span::styled("Esc", p.key()),
            Span::raw("  back"),
        ]));
        let area = centred(f.area(), 54, text.len() as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(text).block(self.block(format!(" VS Code for {} ", lang.name()))),
            area,
        );
    }

    /// The keys at the foot, for what the keys do now: each key picked out
    /// from what it does.
    fn hints(&self) -> &'static [(&'static str, &'static str)] {
        match self.mode {
            Mode::Browse => &[
                ("↑↓", "move"),
                ("i", "install"),
                ("b", "bundle"),
                ("u", "update"),
                ("d", "default"),
                ("x", "remove"),
                ("e", "VS Code"),
                ("r", "refresh"),
                ("?", "help"),
                ("q", "quit"),
            ],
            Mode::Help => &[("any key", "back")],
            Mode::Install { .. } => &[
                ("↑↓", "choose"),
                ("type", "a version"),
                ("Enter", "install"),
                ("Esc", "back"),
            ],
            Mode::Vscode { .. } => &[("↑↓", "choose"), ("Enter", "install"), ("Esc", "back")],
            Mode::Confirm(_) => &[("y", "yes"), ("any other key", "no")],
        }
    }

    fn keys(&self) -> Line<'static> {
        let mut spans = vec![Span::raw(" ")];
        for (key, what) in self.hints() {
            spans.push(Span::styled(*key, self.palette.key()));
            spans.push(Span::raw(format!(" {what}  ")));
        }
        Line::from(spans)
    }

    /// The bar and the list as plain text, `width` wide, every line of it:
    /// what `meadowup tui` prints where it cannot draw.
    pub fn snapshot(&self, width: u16) -> String {
        let height = self.rows.len() as u16 + 3;
        let area = Rect::new(0, 0, width, height);
        let mut buffer = Buffer::empty(area);
        self.bar(width)
            .render(Rect::new(0, 0, width, 1), &mut buffer);
        let (list, mut state) = self.list(width, false);
        StatefulWidget::render(
            list,
            Rect::new(0, 1, width, height - 1),
            &mut buffer,
            &mut state,
        );
        let mut text = String::new();
        for y in 0..height {
            let mut line = String::new();
            for x in 0..width {
                line.push_str(buffer[(x, y)].symbol());
            }
            text.push_str(line.trim_end());
            text.push('\n');
        }
        text
    }
}

/// `home` as a person writes it: `~/.meadow` for one in their home
/// directory.
fn shown_home(home: &Path) -> String {
    let user = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    match user.as_deref().map(Path::new) {
        Some(user) if !user.as_os_str().is_empty() => match home.strip_prefix(user) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
            Err(_) => home.display().to_string(),
        },
        _ => home.display().to_string(),
    }
}

/// `area`'s middle, `width` by `height` where it fits.
fn centred(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What the thread doing a change sends back.
enum Msg {
    Note(Note),
    Done(Result<String, String>),
}

/// A change running on a thread of its own: what it says, and what stops
/// its download.
struct Working {
    rx: mpsc::Receiver<Msg>,
    cancel: Arc<AtomicBool>,
}

/// Make the change `op` on a thread of its own.
fn spawn(home: &Path, op: Op, modify_path: bool) -> Working {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let home = home.to_path_buf();
    std::thread::spawn(move || {
        let notes = tx.clone();
        let mut say = move |n: Note| {
            let _ = notes.send(Msg::Note(n));
        };
        let finish = Finish {
            place_self: true,
            modify_path,
            editors: Editors::System,
            cancel: Some(stop.clone()),
        };
        let done = match target_for(&op, &home, crate::target_triple()) {
            Err(e) => Err(e),
            Ok(target) => {
                let github = GitHub::cancellable(&home, stop);
                perform(&home, target, &github, &op, finish, &mut say)
            }
        };
        let _ = tx.send(Msg::Done(done));
    });
    Working { rx, cancel }
}

/// Something asked on a thread of its own while the window draws: what it
/// answers, and what stops it.
struct Asking<T> {
    rx: mpsc::Receiver<T>,
    cancel: Arc<AtomicBool>,
}

impl<T> Asking<T> {
    /// Stop it, and give it a moment to stop what it ran, rather than leave
    /// that running once this process has ended.
    fn stop(self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.rx.recv_timeout(Duration::from_secs(2));
    }
}

/// Ask the editor, on a thread of its own, which extensions it has.
fn list_extensions() -> Asking<Extensions> {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    std::thread::spawn(move || {
        let said = match vscode::editor() {
            None => Extensions::NoEditor,
            Some(e) => Extensions::Listed {
                editor: e.name,
                list: e.list(Some(&stop)).ok(),
            },
        };
        let _ = tx.send(said);
    });
    Asking { rx, cancel }
}

/// What `releases` says of the newest release of each tool's repository on
/// each channel: what [`look_up`] asks on a thread of its own.
pub fn newest(releases: &dyn Releases) -> Looked {
    let mut repos: Vec<&'static str> = Vec::new();
    for lang in Lang::tools() {
        if !repos.contains(&lang.repo()) {
            repos.push(lang.repo());
        }
    }
    let mut newest = Vec::new();
    let mut failed = Vec::new();
    for repo in repos {
        for (channel, tag) in [
            (Channel::Stable, None),
            (Channel::Nightly, Some(NIGHTLY_TAG)),
        ] {
            match releases.lookup(repo, tag) {
                Ok(release) => newest.push(Newest {
                    repo,
                    channel,
                    release,
                }),
                Err(e) => failed.push(e.to_string()),
            }
        }
    }
    Looked::Said { newest, failed }
}

/// Ask GitHub, on a thread of its own, what is newest.
fn look_up(home: &Path) -> Asking<Looked> {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let home = home.to_path_buf();
    std::thread::spawn(move || {
        let github = GitHub::cancellable(&home, stop);
        let _ = tx.send(newest(&github));
    });
    Asking { rx, cancel }
}

/// How long [`drain`] waits for the change to be over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    No,
    For(Duration),
    Forever,
}

/// Hand `app` what the change running has said since it was last asked,
/// answering whether it is over.
fn drain(app: &mut App, rx: &mpsc::Receiver<Msg>, wait: Wait) -> bool {
    let until = match wait {
        Wait::For(d) => Some(std::time::Instant::now() + d),
        _ => None,
    };
    loop {
        let got = match wait {
            Wait::No => rx.try_recv(),
            Wait::Forever => rx.recv().map_err(|_| mpsc::TryRecvError::Disconnected),
            Wait::For(_) => {
                let left = until
                    .unwrap()
                    .saturating_duration_since(std::time::Instant::now());
                rx.recv_timeout(left).map_err(|e| match e {
                    mpsc::RecvTimeoutError::Timeout => mpsc::TryRecvError::Empty,
                    mpsc::RecvTimeoutError::Disconnected => mpsc::TryRecvError::Disconnected,
                })
            }
        };
        match got {
            Ok(Msg::Note(n)) => app.note(n),
            Ok(Msg::Done(done)) => {
                app.finished(done);
                return true;
            }
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                app.finished(Err("it stopped before it was done".to_string()));
                return true;
            }
        }
    }
}

/// How long a change stopped part way is given to stop, so that what it made
/// is taken away ([`crate::changing`]): every `curl` it runs stops at once,
/// but unpacking an archive and putting it in place cannot be stopped, and
/// may still be going when this is up -- as it may when Ctrl-C ends the
/// command line.
const STOPPING: Duration = Duration::from_secs(3);

/// The width the list is printed at where there is no window: `COLUMNS`,
/// as a shell sets it, within reason; 100 without it.
fn print_width() -> u16 {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.trim().parse::<u16>().ok())
        .filter(|w| (40..=400).contains(w))
        .unwrap_or(100)
}

/// `meadowup tui`: open the window on `home`, and keep it open until it is
/// closed. Where it cannot be drawn -- input or output is not a terminal, or
/// the terminal is dumb -- the list is printed once, plainly, instead.
pub fn run(home: &Path, modify_path: bool) -> Result<(), String> {
    let env = |name: &str| std::env::var_os(name);
    if !crate::colour::drawable(
        &env,
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) {
        let app = App::new(home, crate::target_triple().ok());
        print!("{}", app.snapshot(print_width()));
        crate::ui::info(
            "`meadowup tui` draws its window only on a terminal that can draw, so this is \
             what it would list; `meadowup help` lists the commands that do the same from a \
             script",
        );
        return Ok(());
    }
    let mut app = App::new(home, crate::target_triple().ok()).coloured(crate::colour::window());
    // Failing part way, it may have left the terminal raw.
    let mut terminal = ratatui::try_init().map_err(|e| {
        ratatui::restore();
        format!("could not take over this terminal to draw in: {e}")
    })?;
    let mut working: Option<Working> = None;
    // What the editor has of the extensions, and what is newest, asked
    // while the window draws: each takes a second or so to say.
    let mut listing = Some(list_extensions());
    let mut looking = Some(look_up(home));
    let outcome = loop {
        // What has happened first, so that a key acts on what was drawn.
        if let Some(w) = &working
            && drain(&mut app, &w.rx, Wait::No)
        {
            working = None;
        }
        if app.take_relist() {
            if let Some(old) = listing.take() {
                old.stop();
            }
            listing = Some(list_extensions());
        }
        if let Some(l) = &listing {
            match l.rx.try_recv() {
                Ok(said) => {
                    app.listed(said);
                    listing = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => listing = None,
            }
        }
        if let Some(l) = &looking {
            match l.rx.try_recv() {
                Ok(said) => {
                    app.looked(said);
                    looking = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => looking = None,
            }
        }
        if app.stopped() {
            let doing = app.running.as_ref().map(Op::doing);
            if let Some(w) = &working {
                w.cancel.store(true, Ordering::SeqCst);
                if drain(&mut app, &w.rx, Wait::For(STOPPING)) {
                    working = None;
                }
            }
            // It may have finished all the same.
            match doing {
                Some(doing) if app.stopped() => {
                    break Err(format!(
                        "stopped part way through {doing}: run it again to finish it"
                    ));
                }
                _ => break Ok(()),
            }
        }
        if app.done() {
            break Ok(());
        }
        if let Err(e) = terminal.draw(|f| app.draw(f)) {
            break Err(format!("could not draw: {e}"));
        }
        match event::poll(Duration::from_millis(50)) {
            Ok(true) => match event::read() {
                Ok(Event::Key(key)) => {
                    if let Some(op) = app.key(key) {
                        working = Some(spawn(home, op, modify_path));
                    }
                }
                Ok(_) => {}
                Err(e) => break Err(format!("could not read the keyboard: {e}")),
            },
            Ok(false) => {}
            Err(e) => break Err(format!("could not read the keyboard: {e}")),
        }
    };
    ratatui::restore();
    if let Some(l) = listing {
        l.stop();
    }
    if let Some(l) = looking {
        l.stop();
    }
    // The window failed with a change running: it is let finish, rather
    // than ended part way by this process ending.
    if let Some(w) = &working
        && !app.stopped()
    {
        if let Some(op) = &app.running {
            eprintln!("waiting for {} to finish...", op.doing());
        }
        drain(&mut app, &w.rx, Wait::Forever);
    }
    for (level, text) in app.after() {
        match level {
            Level::Error => crate::ui::error(text),
            Level::Warn => crate::ui::warn(text),
            _ => eprintln!("{text}"),
        }
    }
    outcome
}

impl App {
    /// What stays on the screen once the window is gone: what was done, and
    /// what went wrong on the way -- not what the window said of its keys.
    fn after(&self) -> impl Iterator<Item = &(Level, String)> {
        self.log
            .iter()
            .filter(|(l, _)| matches!(l, Level::Done | Level::Error | Level::Warn))
    }
}

#[cfg(test)]
mod tests;
