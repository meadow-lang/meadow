//! `meadowup tui`: the toolchains installed, in a window, with a key for
//! each thing the command line does to them.
//!
//! ```text
//! ┌ meadowup  ~/.meadow ──────────────────────────────────────────────┐
//! │ meadow  follows stable                                            │
//! │ > * stable-0.5.0                          0.5.0                   │
//! │     nightly-2026-11-28-84c9bd8            nightly 2026-11-28 84c… │
//! │     language server: meadow lsp   VS Code: extension 0.5.0        │
//! │ idyll  follows stable                                             │
//! │     nothing installed: press i                                    │
//! │     no language server: press e   VS Code: no extension: press e  │
//! └───────────────────────────────────────────────────────────────────┘
//! ┌ installing idyll stable ──────────────────────────────────────────┐
//! │ info: latest release is 0.1.0-alpha                               │
//! │ [██████████████████████            ]   9.1 MiB / 12.4 MiB  73 %   │
//! └───────────────────────────────────────────────────────────────────┘
//!  ↑↓ move  i install  u update  d default  x remove  e VS Code  r refresh  ? help  q quit
//! ```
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

use crate::OnPath;
use crate::lang::Lang;
use crate::release::{Download, GitHub, Releases};
use crate::toolchains::{self, Build, Manager, Note, Request};
use crate::vscode::{self, Editors};
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// A change to make, as the command line would make it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// `meadowup install <lang> [wanted]`.
    Install { lang: Lang, wanted: Option<String> },
    /// `meadowup update <lang>`.
    Update { lang: Lang },
    /// `meadowup default <lang> <name>`.
    Default { lang: Lang, name: String },
    /// `meadowup remove <lang> <name>`.
    Remove { lang: Lang, name: String },
    /// `meadowup vscode <lang> [--theme]`.
    Vscode { lang: Lang, theme: bool },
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
        }
    }

    /// Whether it installs a toolchain into `home`: `vscode` does only
    /// where the language's is not in `bin` to run its server, as on the
    /// command line.
    fn installs(&self, home: &Path) -> bool {
        match self {
            Op::Install { .. } | Op::Update { .. } => true,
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
            // Whether this puts the language in `bin` for the first time,
            // when what is said ends with how to start using it.
            let first = |lang: Lang| !crate::bin_dir(home).join(lang.exe()).exists();
            let mut m = Manager::new(home.to_path_buf(), target, releases, &mut note);
            match op {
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

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    /// A language: the channel it follows, and why it cannot be installed
    /// here, where it cannot.
    Lang {
        lang: Lang,
        follows: &'static str,
        unsupported: bool,
    },
    Build(Build),
    /// A language with nothing installed.
    Nothing(Lang),
    /// A language's last line: whether its language server is in `bin`,
    /// and what of its VS Code extension the editor has.
    Editor {
        lang: Lang,
        server: bool,
    },
}

impl Row {
    fn lang(&self) -> Lang {
        match self {
            Row::Lang { lang, .. } | Row::Nothing(lang) | Row::Editor { lang, .. } => *lang,
            Row::Build(b) => b.lang,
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

/// What the keys do now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Browse,
    Help,
    /// Choosing what of `lang` to install: [`CHOICES`], the last of which
    /// is a version or tag typed in.
    Install {
        lang: Lang,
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
}

impl App {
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
        };
        app.refresh();
        app.at = app.first_build().unwrap_or(0);
        app
    }

    /// Whether it is time to close the window.
    pub fn done(&self) -> bool {
        self.quit
    }

    /// Read what is installed again, staying on the toolchain selected.
    pub fn refresh(&mut self) {
        let was = self.rows.get(self.at).cloned();
        self.rows.clear();
        for lang in Lang::all() {
            self.rows.push(Row::Lang {
                lang,
                follows: toolchains::channel(&self.home, lang).name(),
                unsupported: self.target.is_some_and(|t| lang.unsupported(t).is_some()),
            });
            let builds = toolchains::installed(&self.home, lang);
            if builds.is_empty() {
                self.rows.push(Row::Nothing(lang));
            }
            self.rows.extend(builds.into_iter().map(Row::Build));
            self.rows.push(Row::Editor {
                lang,
                server: crate::bin_dir(&self.home).join(lang.exe()).is_file(),
            });
        }
        let same = |r: &Row| match (&was, r) {
            (Some(Row::Build(a)), Row::Build(b)) => a.lang == b.lang && a.name == b.name,
            // A language's line, whatever channel it follows now.
            (Some(Row::Lang { lang: a, .. }), Row::Lang { lang: b, .. }) => a == b,
            // And its editor's, whatever is installed now.
            (Some(Row::Editor { lang: a, .. }), Row::Editor { lang: b, .. }) => a == b,
            (Some(a), b) => a == b,
            (None, _) => false,
        };
        self.at = match self.rows.iter().position(same) {
            Some(i) => i,
            // Gone: the nearest line of the same language.
            None => {
                let lang = was.map(|r| r.lang()).unwrap_or(Lang::Meadow);
                let mine: Vec<usize> = (0..self.rows.len())
                    .filter(|&i| self.rows[i].lang() == lang)
                    .collect();
                mine.iter()
                    .copied()
                    .find(|&i| !matches!(self.rows[i], Row::Lang { .. }))
                    .or(mine.first().copied())
                    .unwrap_or(0)
            }
        };
    }

    fn first_build(&self) -> Option<usize> {
        self.rows.iter().position(|r| matches!(r, Row::Build(_)))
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
                lang,
                choice,
                typed,
            } => self.choose(key, lang, choice, typed),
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
            KeyCode::Char('i') => {
                let lang = self.selected()?.lang();
                if let Some(why) = self.target.and_then(|t| lang.unsupported(t)) {
                    self.say(Level::Error, why);
                    return None;
                }
                self.mode = Mode::Install {
                    lang,
                    choice: 0,
                    typed: String::new(),
                };
            }
            KeyCode::Char('u') => {
                let lang = self.selected()?.lang();
                return self.start(Op::Update { lang });
            }
            KeyCode::Char('d') | KeyCode::Enter => {
                let Some(Row::Build(b)) = self.selected() else {
                    return None;
                };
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
            KeyCode::Char('e') => {
                let lang = self.selected()?.lang();
                // Its server comes with its toolchain, which is installed
                // first where it is not: not where it is not built.
                let server = crate::bin_dir(&self.home).join(lang.exe()).is_file();
                if !server && let Some(why) = self.target.and_then(|t| lang.unsupported(t)) {
                    self.say(Level::Error, why);
                    return None;
                }
                self.mode = Mode::Vscode { lang, choice: 0 };
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                let Some(Row::Build(b)) = self.selected() else {
                    return None;
                };
                self.mode = Mode::Confirm(Op::Remove {
                    lang: b.lang,
                    name: b.name.clone(),
                });
            }
            _ => {}
        }
        None
    }

    fn choose(
        &mut self,
        key: KeyEvent,
        lang: Lang,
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
                    return self.start(Op::Install {
                        lang,
                        wanted: Some(wanted),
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
            lang,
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
        let log_height = 9.min(f.area().height / 2).max(3);
        let [list, log, keys] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(log_height),
            Constraint::Length(1),
        ])
        .areas(f.area());
        self.draw_list(f, list);
        self.draw_log(f, log);
        f.render_widget(Paragraph::new(self.hints()).dim(), keys);
        match &self.mode {
            Mode::Browse => {}
            Mode::Help => self.draw_help(f),
            Mode::Install {
                lang,
                choice,
                typed,
            } => self.draw_install(f, *lang, *choice, typed),
            Mode::Vscode { lang, choice } => self.draw_vscode(f, *lang, *choice),
            Mode::Confirm(op) => {
                let area = centred(f.area(), 60, 5);
                f.render_widget(Clear, area);
                let text = vec![
                    Line::from(format!("{}?", capitalised(&op.doing()))),
                    Line::from(""),
                    Line::from("y  yes        any other key  no").dim(),
                ];
                f.render_widget(
                    Paragraph::new(text)
                        .wrap(Wrap { trim: true })
                        .block(Block::bordered().title(" are you sure ")),
                    area,
                );
            }
        }
    }

    fn draw_list(&self, f: &mut Frame, area: Rect) {
        let width = area.width.saturating_sub(8) as usize;
        let name_width = self
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Build(b) => Some(b.name.chars().count()),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            .min(width / 2);
        let items: Vec<ListItem> = self
            .rows
            .iter()
            .map(|r| match r {
                Row::Lang {
                    lang,
                    follows,
                    unsupported,
                } => {
                    let mut spans = vec![
                        Span::styled(lang.name(), Style::new().bold()),
                        Span::raw(format!("  follows {follows}")).dim(),
                    ];
                    if *unsupported {
                        spans.push(Span::raw("  not built for this machine").dim());
                    }
                    ListItem::new(Line::from(spans))
                }
                Row::Nothing(_) => {
                    ListItem::new(Line::from("    nothing installed: press i").dim())
                }
                Row::Editor { lang, server } => {
                    let server = if *server {
                        format!("language server: {} lsp", lang.name())
                    } else {
                        "no language server: press e".to_string()
                    };
                    let line = format!("    {server}   {}", self.editor_said(*lang));
                    ListItem::new(Line::from(line).dim())
                }
                Row::Build(b) => {
                    let mark = if b.default { "* " } else { "  " };
                    let mut said = b.describe();
                    if b.legacy() {
                        said.push_str(", in bin only");
                    }
                    let name = Span::raw(format!("{:<name_width$}", b.name));
                    let name = if b.default { name.bold() } else { name };
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("  {mark}")),
                        name,
                        Span::raw(format!("  {said}")).dim(),
                    ]))
                }
            })
            .collect();
        let title = format!(" meadowup  {} ", self.home.display());
        let list = List::new(items)
            .block(
                Block::bordered()
                    .title(title)
                    .title_bottom(Line::from(" * the default, on the PATH ").dim()),
            )
            .highlight_symbol("> ")
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        let mut state = ListState::default().with_selected(Some(self.at));
        f.render_stateful_widget(list, area, &mut state);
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
                let mut has = vec![match vscode::version_installed(list, &vscode::of(lang)) {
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
        let title = match &self.running {
            Some(op) => format!(" {}... ", op.doing()),
            None => " log ".to_string(),
        };
        let block = Block::bordered().title(title);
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
        let lines: Vec<Line> = self.log[start..]
            .iter()
            .map(|(level, text)| match level {
                Level::Info => {
                    Line::from(vec![Span::raw("info: ").bold(), Span::raw(text.as_str())])
                }
                Level::Warn | Level::Hint => Line::from(vec![
                    Span::raw("warning: ").bold().yellow(),
                    Span::raw(text.as_str()),
                ]),
                Level::Error => Line::from(vec![
                    Span::raw("error: ").bold().red(),
                    Span::raw(text.as_str()),
                ]),
                Level::Done => Line::from(Span::raw(text.as_str()).bold()),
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
            f.render_widget(Gauge::default().ratio(ratio).label(label).cyan(), bar);
        }
    }

    fn draw_help(&self, f: &mut Frame) {
        let keys = [
            ("↑ ↓  k j", "move"),
            (
                "i",
                "install a toolchain of this language: stable, nightly or a version",
            ),
            ("u", "update this language: its newest replaces the default"),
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
                Line::from(vec![Span::raw(format!("{k:<11}")).bold(), Span::raw(*what)])
            })
            .collect();
        text.push(Line::from(""));
        text.push(Line::from("The command line does all of this too: `meadowup help`.").dim());
        text.push(Line::from("Any key to go back.").dim());
        let area = centred(f.area(), 80, text.len() as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title(" keys ")),
            area,
        );
    }

    fn draw_install(&self, f: &mut Frame, lang: Lang, choice: usize, typed: &str) {
        let mut text: Vec<Line> = CHOICES
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let pointer = if i == choice { "> " } else { "  " };
                let mut spans = vec![Span::raw(pointer), Span::raw(*c)];
                if i == CHOICES.len() - 1 {
                    spans.push(Span::raw(typed.to_string()).bold());
                    if i == choice {
                        spans.push(Span::raw("_").slow_blink());
                    }
                }
                let line = Line::from(spans);
                if i == choice { line.reversed() } else { line }
            })
            .collect();
        text.push(Line::from(""));
        text.push(Line::from("Enter  install     Esc  back").dim());
        let area = centred(f.area(), 54, text.len() as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(text)
                .block(Block::bordered().title(format!(" install {} ", lang.name()))),
            area,
        );
    }

    fn draw_vscode(&self, f: &mut Frame, lang: Lang, choice: usize) {
        let mut text: Vec<Line> = VSCODE_CHOICES
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let pointer = if i == choice { "> " } else { "  " };
                let line = Line::from(vec![Span::raw(pointer), Span::raw(*c)]);
                if i == choice { line.reversed() } else { line }
            })
            .collect();
        text.push(Line::from(""));
        if !crate::bin_dir(&self.home).join(lang.exe()).is_file() {
            let first = format!(
                "{} is installed first, for `{} lsp`",
                lang.name(),
                lang.name()
            );
            text.push(Line::from(first).dim());
        }
        text.push(Line::from("Enter  install     Esc  back").dim());
        let area = centred(f.area(), 54, text.len() as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(text)
                .block(Block::bordered().title(format!(" VS Code for {} ", lang.name()))),
            area,
        );
    }

    fn hints(&self) -> &'static str {
        match self.mode {
            Mode::Browse => {
                " ↑↓ move  i install  u update  d default  x remove  e VS Code  r refresh  ? help  q quit"
            }
            Mode::Help => " any key: back",
            Mode::Install { .. } => " ↑↓ choose  type a version  Enter install  Esc back",
            Mode::Vscode { .. } => " ↑↓ choose  Enter install  Esc back",
            Mode::Confirm(_) => " y yes  any other key: no",
        }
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

/// The editor being asked which extensions it has: what it says, and what
/// stops it.
struct Listing {
    rx: mpsc::Receiver<Extensions>,
    cancel: Arc<AtomicBool>,
}

impl Listing {
    /// Stop it, and give it a moment to stop what it ran, rather than leave
    /// that running once this process has ended.
    fn stop(self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.rx.recv_timeout(Duration::from_secs(2));
    }
}

/// Ask the editor, on a thread of its own, which extensions it has.
fn list_extensions() -> Listing {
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
    Listing { rx, cancel }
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

/// `meadowup tui`: open the window on `home`, and keep it open until it is
/// closed.
pub fn run(home: &Path, modify_path: bool) -> Result<(), String> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(
            "`meadowup tui` needs a terminal to draw in; `meadowup help` lists the commands \
             that do the same from a script"
                .to_string(),
        );
    }
    let mut app = App::new(home, crate::target_triple().ok());
    // Failing part way, it may have left the terminal raw.
    let mut terminal = ratatui::try_init().map_err(|e| {
        ratatui::restore();
        format!("could not take over this terminal to draw in: {e}")
    })?;
    let mut working: Option<Working> = None;
    // What the editor has of the extensions, asked while the window draws:
    // its command line takes a second or so to say.
    let mut listing = Some(list_extensions());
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
