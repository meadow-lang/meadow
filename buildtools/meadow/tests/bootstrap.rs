//! MeadowBoot -- the compiler written in Meadow, in `bootstrap/` -- checked
//! against this one, pass by pass.
//!
//! Each pass of MeadowBoot writes what it made as text, one item a line, and
//! the same pass here is written the same way; a file whose two texts differ
//! is a difference between the compilers, shown at its first line. The inputs
//! are every Meadow source in the repository and `bootstrap/tests/`, where the
//! cases nothing else exercises are kept.
//!
//! MeadowBoot is run by the `meadow` this test is built with. A debug `meadow`
//! builds it slowly; `MEADOWBOOT_MEADOW` names another -- a release build --
//! to run it with instead.

use meadow_compiler::core::{self, Lit, Pat, Term};
use meadow_compiler::lexer::{Token, tokenize};
use meadow_compiler::source::{Source, SourceKind};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository")
}

fn meadow() -> PathBuf {
    std::env::var_os("MEADOWBOOT_MEADOW")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_meadow")))
}

/// A command running `exe` -- either compiler, or what one built -- whose
/// colour nothing in the test's own environment decides: a developer's
/// `CLICOLOR_FORCE` would colour MeadowBoot's output and not the Rust
/// compiler's, and their `NO_COLOR` the other way about, and the two would
/// differ by that alone.
fn plain_command(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(exe);
    c.env_remove("CLICOLOR_FORCE").env_remove("NO_COLOR");
    c
}

/// How the Rust compiler is asked to build what MeadowBoot's answer is
/// compared with: for the one platform MeadowBoot decides a `@cfg` for --
/// Windows on x86-64, a debug build (`Scopes.enabled`, `Infer.metaHolds`) --
/// and not for whichever machine the test is run on. Otherwise a declaration
/// under `@cfg(unix)` is there on one side and not the other wherever the
/// test runs on a Unix, as `Std.Ffi`'s tests were.
fn as_meadowboot_builds() -> meadow::Options {
    let mut opts = meadow::Options::debug().entry("result");
    opts.cfg.os = "windows";
    opts.cfg.arch = "x86_64";
    opts
}

/// MeadowBoot, built once for the whole run as `meadow build --release` builds
/// it -- offline when its dependencies are fetched already, fetching them when
/// not -- and the executable that made. Its runs are of the executable, so
/// that none of them pays for a build, and as many as there is room for can
/// run at once.
fn meadowboot_exe() -> PathBuf {
    // The answer is kept whichever it is: after a build that failed, every
    // test fails at once, rather than each building again -- half a minute a
    // test -- to fail the same way. The first says why, in full; the rest
    // point to it, so that the reason is in the log once and not seventy
    // times.
    static BUILT: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    let built = BUILT.get_or_init(|| {
        let dir = repo().join("bootstrap");
        let build = |offline: bool| {
            let mut c = plain_command(meadow());
            c.arg("build").arg("--release");
            if offline {
                c.arg("--offline");
            }
            c.arg(&dir)
                .output()
                .map_err(|e| format!("{} does not run: {e}", meadow().display()))
        };
        let mut out = build(true)?;
        // Online again only for what offline could not have: a dependency
        // not fetched yet.
        if !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("not in the cache")
        {
            out = build(false)?;
        }
        if !out.status.success() {
            return Err(format!(
                "MeadowBoot did not build:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(dir
            .join("target/release/native/silo")
            .join(format!("MeadowBoot{}", std::env::consts::EXE_SUFFIX)))
    });
    match built {
        Ok(exe) => exe.clone(),
        Err(why) => {
            static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if TOLD.swap(true, std::sync::atomic::Ordering::Relaxed) {
                panic!("MeadowBoot did not build: the first test that failed for it says why");
            }
            panic!("{why}")
        }
    }
}

/// What MeadowBoot prints for `args`.
fn meadowboot(args: &[String]) -> String {
    let mut c = plain_command(meadowboot_exe());
    c.args(args);
    // Where the standard library's sources are, for the passes that build a
    // file's unit and the units it depends on.
    // `cek` and `lower` are of programs written with no library, as the glade
    // cases are.
    if !matches!(args.first().map(String::as_str), Some("cek" | "lower")) {
        c.env("MEADOWBOOT_STD", repo().join("lib").join("Std"));
    }
    // MeadowBoot runs the procedural macros itself, as a program it compiles
    // and the back end runs on Glade, so what it makes of them is part of
    // what is compared. `MEADOWBOOT_RECORDED` goes back to handing it what
    // the Rust compiler's macros expanded to, where the rename test wrote
    // it: what there was before MeadowBoot could run one, and what tells a
    // fault in running them from one in what is done with what they wrote.
    if std::env::var_os("MEADOWBOOT_RECORDED").is_some() {
        c.env("MEADOWBOOT_EXPANSIONS", expansions_dir());
    } else {
        c.env_remove("MEADOWBOOT_EXPANSIONS");
        c.env("MEADOWBOOT_SET", "macros=Glade");
        c.env("MEADOW", meadow());
    }
    let out = c.output().expect("MeadowBoot runs");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        !stdout.is_empty(),
        "MeadowBoot printed nothing:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // A unit that did not build is said so in place of what was asked of it,
    // and why is on stderr: without it a failure reads only "not compiled".
    if stdout.contains("\nnot compiled\n") {
        eprintln!(
            "MeadowBoot did not compile something of {:?}:\n{}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    stdout
}

/// Every `.mw` file under `dirs`, but what a build wrote.
fn sources(dirs: &[&str]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == "target") {
                    continue;
                }
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "mw") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for d in dirs {
        walk(&repo().join(d), &mut out);
    }
    out
}

/// MeadowBoot's output for one command over `files`, split by the `== path`
/// line it writes before each: in batches, so a command line stays short.
fn per_file(command: &str, files: &[PathBuf]) -> Vec<(PathBuf, String)> {
    per_file_with(&[command.to_string()], files)
}

/// The same, with `args` -- a command and its options -- before the files.
///
/// A package's files go to one run, since a pass that builds a unit builds
/// all of it; the files of no package are shared out between twice as many
/// runs as there are jobs, so that every job has some and none is left with
/// the long tail. The runs go at once, as many as `MEADOWBOOT_JOBS` says --
/// eight, unless it says otherwise, each MeadowBoot holding a gigabyte or so
/// -- and a run whose inputs are what they were the last time is answered
/// with what it printed then, unless `MEADOWBOOT_FRESH` is set: see
/// [`run_key`].
fn per_file_with(args: &[String], files: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let started = std::time::Instant::now();
    let mut by_package: Vec<(Option<PathBuf>, Vec<PathBuf>)> = Vec::new();
    for p in files {
        let root = package_of(p);
        match by_package.iter_mut().find(|(r, _)| *r == root) {
            Some((_, fs)) => fs.push(p.clone()),
            None => by_package.push((root, vec![p.clone()])),
        }
    }
    let jobs = std::env::var("MEADOWBOOT_JOBS")
        .ok()
        .and_then(|j| j.parse::<usize>().ok())
        .unwrap_or(8)
        .max(1);
    let mut runs: Vec<Vec<PathBuf>> = Vec::new();
    for (root, fs) in by_package {
        match root {
            Some(_) => runs.push(fs),
            None => {
                let each = fs.len().div_ceil(2 * jobs).max(1);
                runs.extend(fs.chunks(each).map(|c| c.to_vec()));
            }
        }
    }
    let fresh = std::env::var_os("MEADOWBOOT_FRESH").is_some();
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("meadowboot-runs");
    let _ = std::fs::create_dir_all(&cache);
    let exe = meadowboot_exe();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let reused = std::sync::atomic::AtomicUsize::new(0);
    let printed: Vec<std::sync::Mutex<String>> = runs
        .iter()
        .map(|_| std::sync::Mutex::new(String::new()))
        .collect();
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(runs.len()) {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(run) = runs.get(k) else { return };
                    let at = cache.join(format!(
                        "{}-{:016x}.txt",
                        args.join("-"),
                        run_key(&exe, args, run)
                    ));
                    let text = match std::fs::read_to_string(&at) {
                        Ok(text) if !fresh => {
                            reused.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            text
                        }
                        _ => {
                            let mut argv = args.to_vec();
                            argv.extend(run.iter().map(|p| p.display().to_string()));
                            let text = meadowboot(&argv);
                            // What did not build is not kept: the next
                            // run tries it again, and says why once more.
                            if !text.contains("\nnot compiled\n") {
                                let _ = std::fs::write(&at, &text);
                            }
                            text
                        }
                    };
                    *printed[k].lock().unwrap_or_else(|e| e.into_inner()) = text;
                }
            });
        }
    });
    eprintln!(
        "MeadowBoot {}: {} files in {} runs, {} of them as last time, in {:.0?}",
        args.join(" "),
        files.len(),
        runs.len(),
        reused.load(std::sync::atomic::Ordering::Relaxed),
        started.elapsed()
    );
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    for (run, text) in runs.iter().zip(printed) {
        let text = text.into_inner().unwrap_or_else(|e| e.into_inner());
        // A line of a dump never starts with `== `: its lines start with a
        // number, or `! `.
        let mut sections: Vec<String> = Vec::new();
        for line in text.split_inclusive('\n') {
            if line.starts_with("== ") {
                sections.push(String::new());
            } else if let Some(s) = sections.last_mut() {
                s.push_str(line);
            }
        }
        let mut sections = sections.into_iter();
        for p in run {
            out.push((p.clone(), sections.next().unwrap_or_default()));
        }
    }
    // In the order asked for.
    files
        .iter()
        .map(|p| {
            out.iter()
                .find(|(q, _)| q == p)
                .cloned()
                .unwrap_or((p.clone(), String::new()))
        })
        .collect()
}

/// What a run of MeadowBoot answers depends on: the executable, the command,
/// the files, and -- for a file of a package -- that package's sources,
/// manifest and lock, and those of every package it names by path; the
/// standard library; and what the Rust compiler's macros expanded to. A
/// package a lock pins by git is its lock line, since a pinned commit is what
/// it is.
fn run_key(exe: &Path, args: &[String], files: &[PathBuf]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    if let Ok(m) = std::fs::metadata(exe) {
        feed(&m.len().to_le_bytes());
        if let Some(t) = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        {
            feed(&t.as_nanos().to_le_bytes());
        }
    }
    for a in args {
        feed(a.as_bytes());
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    for f in files {
        // A file of the repository by where it is; one written to a scratch
        // directory, whose name changes from run to run, by its own name.
        match f.strip_prefix(repo()) {
            Ok(within) => feed(within.display().to_string().as_bytes()),
            Err(_) => feed(f.file_name().unwrap_or_default().as_encoded_bytes()),
        }
        feed(&std::fs::read(f).unwrap_or_default());
        if let Some(root) = package_of(f) {
            package_inputs(&root, &mut seen);
        }
    }
    let mut inputs = seen.clone();
    inputs.push(repo().join("lib").join("Std"));
    inputs.push(expansions_dir());
    for dir in inputs {
        let mut every = Vec::new();
        sources_under(&dir, &mut every);
        every.sort();
        for p in every {
            feed(p.display().to_string().as_bytes());
            feed(&std::fs::read(&p).unwrap_or_default());
        }
    }
    h
}

/// `root`, and every package it names by path, each once.
fn package_inputs(root: &Path, seen: &mut Vec<PathBuf>) {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if seen.contains(&root) {
        return;
    }
    seen.push(root.clone());
    let manifest = std::fs::read_to_string(root.join("Meadow.toml")).unwrap_or_default();
    for line in manifest.lines() {
        if let Some(at) = line.find("path = \"") {
            let rest = &line[at + "path = \"".len()..];
            if let Some(end) = rest.find('"') {
                package_inputs(&root.join(&rest[..end]), seen);
            }
        }
    }
}

/// Every file under `dir` a run reads: sources, manifests, locks and the
/// expansions' JSON -- but nothing a build wrote.
fn sources_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for p in entries.flatten().map(|e| e.path()) {
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "target" && n != ".git") {
                sources_under(&p, out);
            }
        } else if p.extension().is_some_and(|e| e == "mw" || e == "json")
            || p.file_name()
                .is_some_and(|n| n == "Meadow.toml" || n == "Meadow.lock" || n == "meadow.lock")
        {
            out.push(p);
        }
    }
}

/// The files whose two texts differ, each at its first differing line.
fn differences(
    files: &[(PathBuf, String)],
    mut reference: impl FnMut(&Path) -> String,
) -> Vec<String> {
    let mut bad = Vec::new();
    for (path, theirs) in files {
        let ours = reference(path);
        if &ours == theirs {
            continue;
        }
        let (a, b): (Vec<&str>, Vec<&str>) = (ours.lines().collect(), theirs.lines().collect());
        let at = a
            .iter()
            .zip(&b)
            .position(|(x, y)| x != y)
            .unwrap_or(a.len().min(b.len()));
        let show = |ls: &[&str]| {
            ls.get(at.saturating_sub(2)..(at + 3).min(ls.len()))
                .unwrap_or(&[])
                .join("\n    ")
        };
        bad.push(format!(
            "{}: first difference at line {}\n  Rust:\n    {}\n  MeadowBoot:\n    {}",
            path.display(),
            at + 1,
            show(&a),
            show(&b)
        ));
    }
    bad
}

// --- lexing --------------------------------------------------------------------

/// `text`'s tokens as `meadow-lexer` reads them, written as MeadowBoot's `lex`
/// writes its own: `from to Kind payload` a line, then `! from to message`.
fn lexed(text: &str) -> String {
    let source = Source::new(SourceKind::Interactive, text.into());
    let result = tokenize(source);
    let mut out = String::new();
    for t in &result.tokens {
        let (from, to) = (t.span.start as usize, t.span.end as usize);
        out.push_str(&format!(
            "{from} {to} {}\n",
            described(t.value(), &text[from..to])
        ));
    }
    for d in &result.errors {
        let span = d.label.1;
        out.push_str(&format!(
            "! {} {} {}\n",
            span.start,
            span.end,
            escape(&d.msg)
        ));
    }
    out
}

fn described(t: &Token, text: &str) -> String {
    match t {
        Token::Int(n) => format!("Int {n}"),
        // Its text: what it is as a number is the parser's to check.
        Token::Real(_) => format!("Real {text}"),
        Token::String(s) => format!("String {}", escape(s)),
        Token::InterpStart(s) => format!("InterpStart {}", escape(s)),
        Token::InterpMid(s) => format!("InterpMid {}", escape(s)),
        Token::InterpEnd(s) => format!("InterpEnd {}", escape(s)),
        Token::Char(c) => format!("Char {}", *c as u32),
        Token::LowerIdent(s) => format!("LowerIdent {s}"),
        Token::UpperIdent(s) => format!("UpperIdent {s}"),
        Token::OpIdent(s) => format!("OpIdent {s}"),
        Token::ConOpIdent(s) => format!("ConOpIdent {s}"),
        other => format!("{other:?}"),
    }
}

/// Every control byte and backslash as `\xNN`, as MeadowBoot's `escape` has it.
fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let n = c as u32;
        if n < 32 || n == 127 || c == '\\' {
            out.push_str(&format!("\\x{n:02X}"));
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn every_source_lexes_as_meadow_lexer_lexes_it() {
    let files = sources(&["lib", "examples", "benches", "bootstrap", "glade", "silo"]);
    assert!(files.len() > 50, "only {} sources found", files.len());
    let theirs = per_file("lex", &files);
    let bad = differences(&theirs, |p| {
        lexed(&std::fs::read_to_string(p).unwrap_or_default())
    });
    assert!(
        bad.is_empty(),
        "{} of {} files lex differently:\n\n{}",
        bad.len(),
        files.len(),
        bad.iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

// --- parsing -------------------------------------------------------------------

use meadow_compiler::ast::{
    Attr, Bind, Decl, EffectRow, Expr, Field, HandlerArm, Ident, LDecl, LExpr, LPat, LType,
    Lit as ALit, MacCall, Meta, Pat as APat, TypeExpr, VariantFields,
};
use meadow_compiler::lexer::tt::{Delim, Group, TokenTree};
use meadow_compiler::span::Span;

/// `text`'s tree as `meadow-parser` reads it, written as MeadowBoot's `parse`
/// writes its own: a node a line, its children indented under it, each with
/// the bytes it spans -- or `parse failed`, when it does not parse.
fn parsed(text: &str) -> String {
    let source = Source::new(SourceKind::Interactive, text.into());
    let lexed = tokenize(source);
    let (ast, _) = meadow_compiler::parser::parse("boot".into(), source, &lexed.tokens);
    match ast {
        None => "parse failed\n".to_string(),
        Some(m) => {
            let mut w = Tree {
                out: String::new(),
                depth: 0,
                text,
                fixities: None,
                chains: Vec::new(),
                grouping: Vec::new(),
            };
            w.node("Module", m.span, |w| {
                for d in &m.value.decls {
                    w.decl(d);
                }
            });
            w.out
        }
    }
}

/// A tree being written: a line a node, indented two spaces a level.
struct Tree<'t> {
    out: String,
    depth: usize,
    /// The source, for what a float literal says.
    text: &'t str,
    /// The unit's fixities, when each chain of operators is also grouped by
    /// them, as `meadow-rename` groups it.
    fixities: Option<&'t HashMap<InternedString, hir::Fixity>>,
    /// Each chain so grouped: where its first operator is, and it bracketed.
    chains: Vec<(u32, String)>,
    /// What grouping them found wrong, and where.
    grouping: Vec<(String, Span)>,
}

/// A chain of operators, grouped: an operand, or an operator applied to two.
enum Grouped<'a> {
    Leaf(&'a LExpr),
    Bin(Ident, Span, Box<Grouped<'a>>, Box<Grouped<'a>>),
}

impl Grouped<'_> {
    fn span(&self) -> Span {
        match self {
            Grouped::Leaf(e) => e.span,
            Grouped::Bin(_, s, _, _) => *s,
        }
    }

    /// Bracketed as MeadowBoot's `Fixity.chainsOf` writes it: each operator
    /// with where it is, each operand `_`.
    fn bracketed(&self) -> String {
        match self {
            Grouped::Leaf(_) => "_".to_string(),
            Grouped::Bin(op, _, l, r) => format!(
                "({} {}@{} {})",
                l.bracketed(),
                op.value(),
                at(op.span),
                r.bracketed()
            ),
        }
    }
}

fn at(s: Span) -> String {
    format!("{}..{}", s.start, s.end)
}

impl Tree<'_> {
    fn line(&mut self, s: &str) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn under(&mut self, head: &str, f: impl FnOnce(&mut Self)) {
        self.line(head);
        self.depth += 1;
        f(self);
        self.depth -= 1;
    }

    fn node(&mut self, tag: &str, span: Span, f: impl FnOnce(&mut Self)) {
        self.under(&format!("{tag} {}", at(span)), f);
    }

    fn ident(&mut self, i: &Ident) {
        self.line(&format!("ident {} {}", escape(i.value()), at(i.span)));
    }

    fn idents(&mut self, name: &str, is: &[Ident]) {
        self.under(&format!("{name} {}", is.len()), |w| {
            for i in is {
                w.ident(i);
            }
        });
    }

    fn opt<T>(&mut self, name: &str, x: Option<&T>, f: impl FnOnce(&mut Self, &T)) {
        match x {
            None => self.line(&format!("{name} none")),
            Some(x) => self.under(name, |w| f(w, x)),
        }
    }

    fn list<T>(&mut self, name: &str, xs: &[T], mut f: impl FnMut(&mut Self, &T)) {
        self.under(&format!("{name} {}", xs.len()), |w| {
            for x in xs {
                f(w, x);
            }
        });
    }

    fn decl(&mut self, d: &LDecl) {
        let s = d.span;
        match d.value() {
            Decl::Bind(b) => self.node("Bind", s, |w| w.bind(b)),
            Decl::Mod(n) => self.node("Mod", s, |w| w.ident(n)),
            Decl::Module(n, decls) => self.node("Module", s, |w| {
                w.ident(n);
                w.list("decls", decls, |w, d| w.decl(d));
            }),
            Decl::Use(u) => self.node("Use", s, |w| {
                w.idents("path", &u.path);
                w.line(&format!("glob {}", u.glob));
                w.opt("alias", u.alias.as_ref(), |w, a| w.ident(a));
                w.idents("names", &u.names);
                w.idents("macros", &u.macros);
            }),
            Decl::Data(d) => self.node("Data", s, |w| {
                w.ident(&d.name);
                w.idents("params", &d.params);
                w.list("variants", &d.variants, |w, v| {
                    w.under("Variant", |w| {
                        w.list("attrs", &v.attrs, |w, a| w.attr(a));
                        w.ident(&v.name);
                        match &v.fields {
                            VariantFields::Positional(ts) => {
                                w.list("positional", ts, |w, t| w.ty(t))
                            }
                            VariantFields::Named(fs) => w.list("named", fs, |w, f| w.field(f)),
                        }
                    })
                });
            }),
            Decl::Record(r) => self.node("Record", s, |w| {
                w.ident(&r.name);
                w.idents("params", &r.params);
                w.list("fields", &r.fields, |w, f| w.field(f));
            }),
            Decl::Effect(e) => self.node("Effect", s, |w| {
                w.ident(&e.name);
                w.idents("params", &e.params);
                w.list("ops", &e.ops, |w, f| w.field(f));
            }),
            Decl::TypeAlias(t) => self.node("TypeAlias", s, |w| {
                w.ident(&t.name);
                w.idents("params", &t.params);
                w.ty(&t.ty);
            }),
            Decl::EffectAlias(e) => self.node("EffectAlias", s, |w| {
                w.ident(&e.name);
                w.idents("params", &e.params);
                w.row(&e.row);
            }),
            Decl::Sig(n, t, bounds) => self.node("Sig", s, |w| {
                w.ident(n);
                w.ty(t);
                w.list("bounds", bounds, |w, b| w.bound(b));
            }),
            Decl::Trait(t) => self.node("Trait", s, |w| {
                w.ident(&t.name);
                w.idents("params", &t.params);
                w.list("supers", &t.supers, |w, b| w.bound(b));
                w.list("assocs", &t.assocs, |w, (n, ps)| {
                    w.under("Assoc", |w| {
                        w.ident(n);
                        w.idents("params", ps);
                    })
                });
                w.list("effects", &t.effects, |w, (n, ps)| {
                    w.under("Effect", |w| {
                        w.ident(n);
                        w.idents("params", ps);
                    })
                });
                w.list("sigs", &t.sigs, |w, (n, ty)| {
                    w.under("Sig", |w| {
                        w.ident(n);
                        w.ty(ty);
                    })
                });
                w.list("defaults", &t.defaults, |w, b| {
                    w.under("Default", |w| w.bind(b))
                });
            }),
            Decl::Impl(i) => self.node("Impl", s, |w| {
                w.ident(&i.tr);
                w.list("tys", &i.tys, |w, t| w.ty(t));
                w.list("context", &i.context, |w, b| w.bound(b));
                w.list("assocs", &i.assocs, |w, (n, args, ty)| {
                    w.under("Assoc", |w| {
                        w.ident(n);
                        w.list("args", args, |w, t| w.ty(t));
                        w.ty(ty);
                    })
                });
                w.list("effects", &i.effects, |w, (n, args, is)| {
                    w.under("Effect", |w| {
                        w.ident(n);
                        w.list("args", args, |w, t| w.ty(t));
                        w.row(is);
                    })
                });
                w.list("methods", &i.methods, |w, b| {
                    w.under("Method", |w| w.bind(b))
                });
            }),
            Decl::Fixity(assoc, n, ops) => self.node(&format!("Fixity {assoc:?} {n}"), s, |w| {
                w.idents("ops", ops)
            }),
            Decl::Attributed(attrs, d) => self.node("Attributed", s, |w| {
                w.list("attrs", attrs, |w, a| w.attr(a));
                w.decl(d);
            }),
            Decl::MacCall(m) => self.node("MacCall", s, |w| w.mac(m)),
            Decl::Macro(m) => self.node("Macro", s, |w| {
                w.ident(&m.name);
                w.list("rules", &m.rules, |w, r| {
                    w.under("Rule", |w| {
                        w.group(&r.matcher);
                        w.group(&r.template);
                    })
                });
            }),
        }
    }

    fn field(&mut self, f: &Field) {
        self.under("Field", |w| {
            w.list("attrs", &f.attrs, |w, a| w.attr(a));
            w.ident(&f.name);
            w.ty(&f.ty);
        });
    }

    fn attr(&mut self, a: &Attr) {
        self.under("Attr", |w| {
            w.ident(&a.name);
            w.idents("args", &a.args);
            w.list("meta", &a.meta, |w, m| w.meta(m));
        });
    }

    fn meta(&mut self, m: &Meta) {
        match m {
            Meta::Word(n) => self.under("Word", |w| w.ident(n)),
            Meta::Text(n) => self.under("Text", |w| w.ident(n)),
            Meta::Value(n, v) => self.under("Value", |w| {
                w.ident(n);
                w.ident(v);
            }),
            Meta::List(n, ms) => self.under("List", |w| {
                w.ident(n);
                w.list("meta", ms, |w, m| w.meta(m));
            }),
        }
    }

    fn bound(&mut self, b: &meadow_compiler::ast::Bound) {
        self.under("Bound", |w| {
            w.ident(&b.tr);
            w.list("tys", &b.tys, |w, t| w.ty(t));
        });
    }

    fn bind(&mut self, b: &Bind) {
        match b {
            Bind::Pat(p, e) => self.under("PatBind", |w| {
                w.pat(p);
                w.expr(e);
            }),
            Bind::Fun(n, ps, ret, body) => self.under("FunBind", |w| {
                w.ident(n);
                w.list("params", ps, |w, p| w.pat(p));
                w.opt("ret", ret.as_ref(), |w, t| w.ty(t));
                w.expr(body);
            }),
        }
    }

    fn ty(&mut self, t: &LType) {
        let s = t.span;
        match t.value() {
            TypeExpr::Var(n) => self.node("TVar", s, |w| w.ident(n)),
            TypeExpr::Con(n, args) => self.node("TCon", s, |w| {
                w.ident(n);
                w.list("args", args, |w, t| w.ty(t));
            }),
            TypeExpr::Fun(params, ret, eff) => self.node("TFun", s, |w| {
                w.list("params", params, |w, t| w.ty(t));
                w.ty(ret);
                w.opt("effect", eff.as_ref(), |w, e| w.row(e));
            }),
            TypeExpr::Tuple(ts) => self.node("TTuple", s, |w| w.list("items", ts, |w, t| w.ty(t))),
            TypeExpr::Vector(t) => self.node("TVector", s, |w| w.ty(t)),
            TypeExpr::List(t) => self.node("TList", s, |w| w.ty(t)),
            TypeExpr::Row(r) => self.node("TRow", s, |w| w.row(r)),
            TypeExpr::Record(fields, tail) => self.node("TRecord", s, |w| {
                w.list("fields", fields, |w, (n, t)| {
                    w.under("TField", |w| {
                        w.ident(n);
                        w.ty(t);
                    })
                });
                w.opt("tail", tail.as_ref(), |w, r| w.ident(r));
            }),
        }
    }

    fn row(&mut self, e: &EffectRow) {
        self.under("Row", |w| {
            w.list("labels", &e.labels, |w, (n, args)| {
                w.under("Label", |w| {
                    w.ident(n);
                    w.list("args", args, |w, t| w.ty(t));
                })
            });
            w.opt("tail", e.tail.as_ref(), |w, r| w.ident(r));
        });
    }

    fn lit(&mut self, l: &ALit, span: Span) {
        let s = match l {
            ALit::Int(i) => format!("Int {i}"),
            // What the literal says, and its sign: its value, less a parse.
            ALit::Float(_) => {
                let text = &self.text[span.start as usize..span.end as usize];
                let minuses = text.chars().filter(|c| *c == '-').count()
                    - text
                        .trim_start_matches(|c: char| c == '-' || c.is_whitespace())
                        .chars()
                        .filter(|c| *c == '-')
                        .count();
                let digits = text.trim_start_matches(|c: char| c == '-' || c.is_whitespace());
                format!("Float {}{digits}", if minuses % 2 == 1 { "-" } else { "" })
            }
            ALit::String(s) => format!("String {}", escape(s)),
            ALit::Char(c) => format!("Char {}", *c as u32),
        };
        self.line(&s);
    }

    fn pat(&mut self, p: &LPat) {
        let s = p.span;
        match p.value() {
            APat::Wildcard => self.node("PWild", s, |_| {}),
            APat::Var(n) => self.node("PVar", s, |w| w.ident(n)),
            APat::Ann(inner, t) => self.node("PAnn", s, |w| {
                w.pat(inner);
                w.ty(t);
            }),
            APat::Lit(l) => self.node("PLit", s, |w| w.lit(l, s)),
            APat::As(n, inner) => self.node("PAs", s, |w| {
                w.ident(n);
                w.pat(inner);
            }),
            APat::Cons(n, ps) => self.node("PCons", s, |w| {
                w.ident(n);
                w.list("args", ps, |w, p| w.pat(p));
            }),
            APat::QualCons(q, n, ps) => self.node("PQualCons", s, |w| {
                w.ident(q);
                w.ident(n);
                w.list("args", ps, |w, p| w.pat(p));
            }),
            APat::Tuple(ps) => self.node("PTuple", s, |w| w.list("items", ps, |w, p| w.pat(p))),
            APat::Array(ps) => self.node("PArray", s, |w| w.list("items", ps, |w, p| w.pat(p))),
            APat::Vector(ps) => self.node("PVector", s, |w| w.list("items", ps, |w, p| w.pat(p))),
            APat::List(ps) => self.node("PList", s, |w| w.list("items", ps, |w, p| w.pat(p))),
            APat::Record(fields, open) => self.node(&format!("PRecord {open}"), s, |w| {
                w.list("fields", fields, |w, (n, p)| {
                    w.under("PField", |w| {
                        w.ident(n);
                        w.pat(p);
                    })
                })
            }),
            APat::Unit => self.node("PUnit", s, |_| {}),
            APat::View(e, p) => self.node("PView", s, |w| {
                w.expr(e);
                w.pat(p);
            }),
            APat::MacCall(m) => self.node("PMacCall", s, |w| w.mac(m)),
        }
    }

    fn expr(&mut self, e: &LExpr) {
        let s = e.span;
        match e.value() {
            Expr::Var(n) => self.node("Var", s, |w| w.ident(n)),
            Expr::Lit(l) => self.node("Lit", s, |w| w.lit(l, s)),
            Expr::Interp(texts, holes) => self.node("Interp", s, |w| {
                w.list("texts", texts, |w, t| {
                    w.line(&format!("text {}", escape(t)))
                });
                w.list("holes", holes, |w, (e, fmt)| {
                    w.under(&format!("Hole {fmt:?}"), |w| w.expr(e))
                });
            }),
            Expr::Lam(ps, body) => self.node("Lam", s, |w| {
                w.list("params", ps, |w, p| w.pat(p));
                w.expr(body);
            }),
            Expr::App(f, args) => self.node("App", s, |w| {
                w.expr(f);
                w.list("args", args, |w, a| w.expr(a));
            }),
            Expr::Let(binds, body) => self.node("Let", s, |w| {
                w.list("binds", binds, |w, b| w.bind(b));
                w.expr(body);
            }),
            Expr::If(c, a, b) => self.node("If", s, |w| {
                w.expr(c);
                w.expr(a);
                w.expr(b);
            }),
            Expr::Match(scrut, arms) => self.node("Match", s, |w| {
                w.expr(scrut);
                w.list("arms", arms, |w, (p, g, b)| {
                    w.under("Arm", |w| {
                        w.pat(p);
                        w.opt("guard", g.as_ref(), |w, g| w.expr(g));
                        w.expr(b);
                    })
                });
            }),
            Expr::UnOp(op, x) => self.node("UnOp", s, |w| {
                w.line(&format!("op {} {}", op.value().to_string(), at(op.span)));
                w.expr(x);
            }),
            Expr::BinOp(op, a, b) => self.node("BinOp", s, |w| {
                w.line(&format!("op {} {}", op.value().to_string(), at(op.span)));
                w.expr(a);
                w.expr(b);
            }),
            Expr::Infix(first, rest) => {
                // Grouped too, when the fixities are given -- and written as
                // parsed all the same, for the chains inside its operands.
                if let Some(table) = self.fixities {
                    let mut errors = Vec::new();
                    let grouped = meadow_compiler::rename::reassociate(
                        Grouped::Leaf(first),
                        rest.iter().map(|(op, e)| (op.clone(), Grouped::Leaf(e))),
                        |op| fixity_of(table, op),
                        |op, l, r| {
                            let span = l.span().extend(r.span());
                            Grouped::Bin(op, span, Box::new(l), Box::new(r))
                        },
                        |msg, span| errors.push((msg, span)),
                    );
                    self.grouping.extend(errors);
                    // A chain the parser made up -- `[a .. b]` is `range a (b +
                    // 1)` -- was not written, and has no grouping to compare.
                    let written = rest.iter().all(|(op, _)| {
                        self.text.get(op.span.start as usize..op.span.end as usize)
                            == Some(&**op.value())
                    });
                    if written {
                        let first_op = rest.first().map_or(0, |(op, _)| op.span.start);
                        self.chains.push((first_op, grouped.bracketed()));
                    }
                }
                self.node("Infix", s, |w| {
                    w.expr(first);
                    w.list("rest", rest, |w, (op, x)| {
                        w.under("Op", |w| {
                            w.ident(op);
                            w.expr(x);
                        })
                    });
                });
            }
            Expr::Tuple(xs) => self.node("Tuple", s, |w| w.list("items", xs, |w, x| w.expr(x))),
            Expr::Array(xs) => self.node("Array", s, |w| w.list("items", xs, |w, x| w.expr(x))),
            Expr::List(xs) => self.node("List", s, |w| w.list("items", xs, |w, x| w.expr(x))),
            Expr::Cons(n, xs) => self.node("Cons", s, |w| {
                w.ident(n);
                w.list("args", xs, |w, x| w.expr(x));
            }),
            Expr::Qual(q, n) => self.node("Qual", s, |w| {
                w.ident(q);
                w.ident(n);
            }),
            Expr::Record(fields, base) => self.node("RecordE", s, |w| {
                w.list("fields", fields, |w, (n, x)| {
                    w.under("FieldE", |w| {
                        w.ident(n);
                        w.expr(x);
                    })
                });
                w.opt("base", base.as_ref(), |w, b| w.expr(b));
            }),
            Expr::Update(base, fields) => self.node("Update", s, |w| {
                w.expr(base);
                w.list("fields", fields, |w, (n, x)| {
                    w.under("FieldE", |w| {
                        w.ident(n);
                        w.expr(x);
                    })
                });
            }),
            Expr::Field(x, n) => self.node("Field", s, |w| {
                w.expr(x);
                w.ident(n);
            }),
            Expr::Handle(x, arms, ret) => self.node("Handle", s, |w| {
                w.expr(x);
                w.list("arms", arms, |w, a| w.harm(a));
                w.opt("ret", ret.as_ref(), |w, (p, b)| {
                    w.pat(p);
                    w.expr(b);
                });
            }),
            Expr::Unit => self.node("Unit", s, |_| {}),
            Expr::Hole => self.node("Hole", s, |_| {}),
            Expr::MacCall(m) => self.node("MacCallE", s, |w| w.mac(m)),
        }
    }

    fn harm(&mut self, a: &HandlerArm) {
        self.under("HArm", |w| {
            w.ident(&a.op);
            w.pat(&a.param);
            w.ident(&a.resume);
            w.expr(&a.body);
        });
    }

    fn mac(&mut self, m: &MacCall) {
        self.idents("path", &m.path);
        self.group(&m.arg);
    }

    fn group(&mut self, g: &Group) {
        let delim = match g.delim {
            Delim::Paren => "Paren",
            Delim::Brack => "Brack",
            Delim::Brace => "Brace",
        };
        self.under(
            &format!("Group {delim} {} {}", at(g.open), at(g.close)),
            |w| {
                for t in &g.trees {
                    match t {
                        TokenTree::Group(g) => w.group(g),
                        TokenTree::Token(t) => {
                            let (from, to) = (t.span.start as usize, t.span.end as usize);
                            let text = &w.text[from..to];
                            w.line(&format!(
                                "tok {} {}",
                                described(t.value(), text),
                                at(t.span)
                            ));
                        }
                    }
                }
            },
        );
    }
}

#[test]
fn every_source_parses_as_meadow_parser_parses_it() {
    let files = sources(&["lib", "examples", "benches", "bootstrap", "glade", "silo"]);
    assert!(files.len() > 50, "only {} sources found", files.len());
    let theirs = per_file("parse", &files);
    let bad = differences(&theirs, |p| {
        parsed(&std::fs::read_to_string(p).expect("a source"))
    });
    assert!(
        bad.is_empty(),
        "{} of {} files parse differently:\n\n{}",
        bad.len(),
        files.len(),
        bad.iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

// --- grouping operators by fixity ----------------------------------------------

use meadow_compiler::hir;
use meadow_compiler::intern::InternedString;
use std::collections::HashMap;

/// How `op` binds, as the resolver says: the language's own operators as they
/// always do, one the unit declared as declared, and anything else `infixl 9`.
fn fixity_of(table: &HashMap<InternedString, hir::Fixity>, op: InternedString) -> hir::Fixity {
    let op = meadow_compiler::ast::hygiene::strip(op);
    hir::builtin_operator(&op)
        .map(|(f, _)| f)
        .or_else(|| table.get(&op).copied())
        .unwrap_or(hir::Fixity::DEFAULT)
}

/// The package a file is in: the nearest directory above it with a
/// `Meadow.toml`.
fn package_of(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|d| d.join("Meadow.toml").is_file())
        .map(Path::to_path_buf)
}

/// The fixities the package at `root` declares, over `known`, as
/// `Resolver::declare_fixities` takes them in: a level past 9 and a language
/// operator are passed over, and the first declaration of an operator stands.
fn declared_in(
    known: &HashMap<InternedString, hir::Fixity>,
    root: &Path,
) -> HashMap<InternedString, hir::Fixity> {
    let mut table = known.clone();
    let mut files = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "target") {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|e| e == "mw") {
                out.push(p);
            }
        }
    }
    walk(&root.join("src"), &mut files);
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let source = Source::new(SourceKind::Interactive, text.as_str().into());
        let lexed = tokenize(source);
        let (ast, _) = meadow_compiler::parser::parse("boot".into(), source, &lexed.tokens);
        let Some(m) = ast else {
            continue;
        };
        for d in &m.value.decls {
            let mut d = d.value();
            while let Decl::Attributed(_, inner) = d {
                d = inner.value();
            }
            let Decl::Fixity(assoc, level, ops) = d else {
                continue;
            };
            if *level > 9 {
                continue;
            }
            let fixity = hir::Fixity {
                assoc: match assoc {
                    meadow_compiler::ast::Assoc::Left => hir::Assoc::Left,
                    meadow_compiler::ast::Assoc::Right => hir::Assoc::Right,
                    meadow_compiler::ast::Assoc::None => hir::Assoc::None,
                },
                level: *level,
            };
            for op in ops {
                if hir::builtin_operator(op.value()).is_none() {
                    table.entry(*op.value()).or_insert(fixity);
                }
            }
        }
    }
    table
}

/// `text`'s chains of operators grouped by `table`, as MeadowBoot's `fixity`
/// writes them: each bracketed, first operator first, then each that could
/// not be grouped.
fn grouped(text: &str, table: &HashMap<InternedString, hir::Fixity>) -> String {
    let source = Source::new(SourceKind::Interactive, text.into());
    let lexed = tokenize(source);
    let (ast, _) = meadow_compiler::parser::parse("boot".into(), source, &lexed.tokens);
    match ast {
        None => "parse failed\n".to_string(),
        Some(m) => {
            let mut w = Tree {
                out: String::new(),
                depth: 0,
                text,
                fixities: Some(table),
                chains: Vec::new(),
                grouping: Vec::new(),
            };
            w.node("Module", m.span, |w| {
                for d in &m.value.decls {
                    w.decl(d);
                }
            });
            let mut out = String::new();
            w.chains.sort_by_key(|c| c.0);
            for (_, chain) in &w.chains {
                out.push_str(&format!(
                    "chain {chain}
"
                ));
            }
            for (msg, span) in w.grouping {
                out.push_str(&format!("fixity error {} {msg}\n", at(span)));
            }
            out
        }
    }
}

#[test]
fn every_source_groups_its_operators_as_meadow_rename_groups_them() {
    // MeadowBoot finds a file's operators by building its package: a file of
    // no package -- a glade case kept in a file of its own -- is the lexer's
    // and the parser's alone.
    let files: Vec<PathBuf> =
        sources(&["lib", "examples", "benches", "bootstrap", "glade", "silo"])
            .into_iter()
            .filter(|f| package_of(f).is_some())
            .collect();
    let std = repo().join("lib").join("Std");
    let theirs = per_file("fixity", &files);
    let lib = declared_in(&HashMap::new(), &std);
    let mut tables: HashMap<PathBuf, HashMap<InternedString, hir::Fixity>> = HashMap::new();
    let bad = differences(&theirs, |p| {
        let root = package_of(p).unwrap_or_default();
        let table = tables
            .entry(root.clone())
            .or_insert_with(|| {
                if root == std {
                    declared_in(&HashMap::new(), &root)
                } else {
                    declared_in(&lib, &root)
                }
            })
            .clone();
        grouped(&std::fs::read_to_string(p).expect("a source"), &table)
    });
    assert!(
        bad.is_empty(),
        "{} of {} files group differently:\n\n{}",
        bad.len(),
        files.len(),
        bad.iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

// --- renaming -------------------------------------------------------------------

use meadow_lsp::analysis::{Mentioned, mentions};

/// A file as a rename dump names it: its package's name and its path in the
/// package, `Std/src/Char.mw` -- the same wherever the package was checked out.
fn file_name(source: &Source, roots: &[(PathBuf, String)]) -> Option<String> {
    let SourceKind::File(name) = source.kind else {
        return None;
    };
    named_file(&name, roots)
}

/// The same, for a module's file as the compiler names it.
fn named_file(name: &str, roots: &[(PathBuf, String)]) -> Option<String> {
    // The standard library's modules are compiled from text built into the
    // compiler, and named for their path under its `src`.
    if let Some(rest) = name.strip_prefix("Std/") {
        return Some(format!("Std/src/{rest}"));
    }
    let path = Path::new(name);
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    roots.iter().find_map(|(root, pkg)| {
        let rel = path.strip_prefix(root).ok()?;
        Some(format!(
            "{pkg}/{}",
            rel.to_string_lossy().replace('\\', "/")
        ))
    })
}

/// Every module of the package at `root` renamed, as MeadowBoot's `rename`
/// writes it: a name written a line, sorted -- `from to kind declared`, where
/// the kind is `v` for a value, `t` for a type and `c` for a constructor, and
/// `declared` is where what it names is declared, `file@offset`, or `-` for a
/// primitive -- keyed by file. The standard library's, when `root` is it.
fn renamed_package(root: &Path) -> HashMap<PathBuf, String> {
    renamed_recording(root, &mut Vec::new())
}

/// The same, with what the macros of every package the build compiled
/// expanded to (`meadow_compiler::expand::record`) added to `expanded`, each
/// with its file as a dump names it.
/// The build of the package at `root` -- of the standard library, when `root`
/// is it -- and the root of every package it compiled with its name, the
/// deepest first: a package inside another's directory is its own.
fn built(root: &Path) -> Option<(meadow::pipeline::CompiledGraph, Vec<(PathBuf, String)>)> {
    // The standard library is compiled for any build: the smallest will do.
    let entry = if is_std(root) {
        let probe = Path::new(env!("CARGO_TARGET_TMPDIR")).join("meadowboot-std-probe.mw");
        std::fs::write(&probe, "def result = 1\n").expect("a probe");
        probe
    } else {
        root.to_path_buf()
    };
    let graph = meadow::pipeline::compile_packages(&entry, as_meadowboot_builds()).ok()?;
    let mut roots: Vec<(PathBuf, String)> = graph
        .packages
        .iter()
        .filter_map(|(r, p)| {
            let r = r.canonicalize().ok()?;
            Some((r, p.as_ref()?.name.to_string()))
        })
        .collect();
    roots.sort_by_key(|(r, _)| std::cmp::Reverse(r.components().count()));
    Some((graph, roots))
}

/// Whether `root` is the standard library's directory, however it is written.
fn is_std(root: &Path) -> bool {
    let std_root = repo().join("lib").join("Std");
    root == std_root || root.canonicalize().ok() == std_root.canonicalize().ok()
}

/// The package at `root` among what `graph` compiled: the standard library,
/// when `root` is it.
fn wanted<'g>(
    graph: &'g meadow::pipeline::CompiledGraph,
    root: &Path,
) -> Vec<&'g meadow_compiler::CompiledPackage> {
    if is_std(root) {
        return graph.std.iter().collect();
    }
    let me = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    graph
        .packages
        .iter()
        .filter(|(r, _)| r.canonicalize().is_ok_and(|r| r == me))
        .filter_map(|(_, p)| p.as_ref())
        .collect()
}

/// The path of the file a dump names `file`.
fn path_named(file: &str, roots: &[(PathBuf, String)]) -> Option<PathBuf> {
    match file.strip_prefix("Std/src/") {
        Some(rest) => Some(repo().join("lib").join("Std").join("src").join(rest)),
        None => {
            let (pkg, rel) = file.split_once('/')?;
            roots
                .iter()
                .find(|(_, p)| p == pkg)
                .map(|(r, _)| r.join(rel))
        }
    }
}

fn renamed_recording(
    root: &Path,
    expanded: &mut Vec<(String, meadow_compiler::expand::record::Recorded)>,
) -> HashMap<PathBuf, String> {
    meadow_compiler::expand::record::start();
    let compiled = built(root);
    let recorded = meadow_compiler::expand::record::take();
    let Some((graph, roots)) = compiled else {
        return HashMap::new();
    };
    for r in recorded {
        if let Some(file) = named_file(&r.filename, &roots) {
            expanded.push((file, r));
        }
    }
    let everything: Vec<&meadow_compiler::CompiledPackage> = graph
        .std
        .iter()
        .chain(graph.packages.iter().filter_map(|(_, p)| p.as_ref()))
        .collect();
    let mut out = HashMap::new();
    for pkg in wanted(&graph, root) {
        for (source, found) in mentions(pkg, &everything) {
            let Some(file) = file_name(&source, &roots) else {
                continue;
            };
            let mut lines: Vec<String> = found
                .iter()
                .map(|m| {
                    let kind = match m.what {
                        Mentioned::Value(_) => 'v',
                        Mentioned::Type(_) => 't',
                        Mentioned::Ctor(_) => 'c',
                    };
                    let declared = m
                        .declared
                        .and_then(|d| {
                            Some(format!(
                                "{}@{}",
                                file_name(&d.source, &roots)?,
                                d.span.start
                            ))
                        })
                        .unwrap_or_else(|| "-".to_string());
                    format!("{} {} {kind} {declared}\n", m.span.start, m.span.end)
                })
                .collect();
            lines.sort_by_key(|l| {
                let mut n = l.split(' ').map(|x| x.parse::<usize>().unwrap_or(0));
                (n.next(), n.next(), l.clone())
            });
            lines.dedup();
            let Some(path) = path_named(&file, &roots) else {
                continue;
            };
            out.insert(path, lines.concat());
        }
    }
    out
}

// --- inferring -------------------------------------------------------------------

/// Every module of the package at `root` inferred, as MeadowBoot's `infer`
/// writes it: each name a top-level binding binds, a line, in the order they
/// are written -- `from to name : scheme`, the scheme as `meadow build --types`
/// shows it -- keyed by file. The standard library's, when `root` is it.
fn inferred_package(root: &Path) -> HashMap<PathBuf, String> {
    inferred_recording(root, &mut Vec::new())
}

/// The same, with what the macros of every package the build compiled
/// expanded to added to `expanded`, as [`renamed_recording`] adds them.
fn inferred_recording(
    root: &Path,
    expanded: &mut Vec<(String, meadow_compiler::expand::record::Recorded)>,
) -> HashMap<PathBuf, String> {
    meadow_compiler::expand::record::start();
    let compiled = built(root);
    let recorded = meadow_compiler::expand::record::take();
    let Some((graph, roots)) = compiled else {
        return HashMap::new();
    };
    for r in recorded {
        if let Some(file) = named_file(&r.filename, &roots) {
            expanded.push((file, r));
        }
    }
    let mut out = HashMap::new();
    for pkg in wanted(&graph, root) {
        for m in &pkg.modules {
            let Some(file) = file_name(&m.source, &roots) else {
                continue;
            };
            let Some(path) = path_named(&file, &roots) else {
                continue;
            };
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut named = Vec::new();
            for d in &m.hir.value().decls {
                if let hir::Decl::Bind(b) = d.value() {
                    binders_of(b, &mut named);
                }
            }
            let mut lines: Vec<((u32, u32), String)> = named
                .iter()
                .map(|(var, span)| {
                    let name = text
                        .get(span.start as usize..span.end as usize)
                        .unwrap_or("?");
                    let scheme = pkg
                        .generalized
                        .get(var)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "?".to_string());
                    let line = format!("{} {} {name} : {scheme}\n", span.start, span.end);
                    ((span.start, span.end), line)
                })
                .collect();
            // By where each is written; those a macro's call writes alike, by
            // what they say.
            lines.sort();
            out.insert(path, lines.into_iter().map(|(_, l)| l).collect());
        }
    }
    out
}

#[test]
fn every_source_infers_as_meadow_infer_infers_it() {
    let _one_at_a_time = expansions_turn();
    let files = sources(&["lib", "examples", "benches", "bootstrap", "glade", "silo"]);
    // This compiler first, keeping what its macros expanded to, which
    // MeadowBoot is then given -- the standard library's too.
    let rust_started = std::time::Instant::now();
    let mut packages: HashMap<PathBuf, HashMap<PathBuf, String>> = HashMap::new();
    let mut expanded = Vec::new();
    meadow_compiler::expand::record::start();
    let _ = meadow::stdlib::compile_fresh(as_meadowboot_builds());
    for r in meadow_compiler::expand::record::take() {
        if let Some(file) = named_file(&r.filename, &[]) {
            expanded.push((file, r));
        }
    }
    for p in &files {
        let root = package_of(p).unwrap_or_default();
        if !packages.contains_key(&root) {
            let dumps = inferred_recording(&root, &mut expanded);
            packages.insert(root, dumps);
        }
    }
    eprintln!(
        "the Rust compiler: {} packages in {:.0?}",
        packages.len(),
        rust_started.elapsed()
    );
    write_expansions(&expanded);
    let theirs = per_file("infer", &files);
    let bad = differences(&theirs, |p| {
        let root = package_of(p).unwrap_or_default();
        let dumps = &packages[&root];
        let me = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        dumps
            .iter()
            .find(|(f, _)| f.canonicalize().is_ok_and(|f| f == me))
            .map(|(_, d)| d.clone())
            .unwrap_or_else(|| "not compiled\n".to_string())
    });
    assert!(
        bad.is_empty(),
        "{} of {} files infer differently:\n\n{}",
        bad.len(),
        files.len(),
        bad.iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

/// Each name binding `b` binds, and where it is written.
fn binders_of(b: &hir::Bind, out: &mut Vec<(hir::VarId, Span)>) {
    fn pat(p: &hir::LPat, out: &mut Vec<(hir::VarId, Span)>) {
        match p.value() {
            hir::Pat::Var(id) => out.push((*id.value(), id.span)),
            hir::Pat::As(id, sub) => {
                out.push((*id.value(), id.span));
                pat(sub, out);
            }
            hir::Pat::Ann(inner, _) => pat(inner, out),
            hir::Pat::View(_, inner) => pat(inner, out),
            hir::Pat::Tuple(ps)
            | hir::Pat::List(ps)
            | hir::Pat::Array(ps)
            | hir::Pat::Cons(_, ps) => ps.iter().for_each(|q| pat(q, out)),
            hir::Pat::Record(fields, _) => fields.iter().for_each(|(_, q)| pat(q, out)),
            _ => {}
        }
    }
    match b {
        hir::Bind::Fun(name, ..) => out.push((*name.value(), name.span)),
        hir::Bind::Pat(p, _) => pat(p, out),
        hir::Bind::Error => {}
    }
}

/// Write MeadowBoot's table of the primitives' types, `src/Prims.mw`, from
/// this compiler's (`meadow_infer::primitive_scheme`): run by hand, `cargo test
/// --test bootstrap write_prims -- --ignored`, when a primitive changes. Each
/// entry carries the scheme as this compiler writes it, which MeadowBoot's
/// test of the table holds its own writing to.
#[test]
#[ignore]
fn write_prims() {
    use meadow_compiler::infer::{Scheme, Type, VarKind, primitive_scheme};
    fn kind(k: &VarKind) -> &'static str {
        match k {
            VarKind::Type => "Plain",
            VarKind::Row => "Row",
            VarKind::Effect => "Effect",
            VarKind::Num => "Num",
            VarKind::Frac => "Frac",
        }
    }
    fn ty(t: &Type) -> String {
        let each = |ts: &[Type]| ts.iter().map(ty).collect::<Vec<_>>().join(", ");
        match t {
            Type::Var(i) => format!("(Var {i})"),
            Type::Bound(i) => format!("(Bound {i})"),
            Type::Con(n, args) => format!("(Con {:?} [{}])", n.to_string(), each(args)),
            Type::Fun(ps, r, e) => format!("(Fun [{}] {} {})", each(ps), ty(r), ty(e)),
            Type::Tuple(ts) => format!("(Tuple [{}])", each(ts)),
            Type::Record(r) => format!("(Record {})", ty(r)),
            Type::RowEmpty => "RowEmpty".to_string(),
            Type::RowExtend(l, f, r) => {
                format!("(RowExtend {:?} {} {})", l.to_string(), ty(f), ty(r))
            }
            Type::Error => "Error".to_string(),
        }
    }
    fn scheme(s: &Scheme) -> String {
        let quant = s.quant.iter().map(kind).collect::<Vec<_>>().join(", ");
        let preds = s
            .preds
            .iter()
            .map(|p| {
                let tys = p.tys.iter().map(ty).collect::<Vec<_>>().join(", ");
                let assocs = p.assocs.iter().map(ty).collect::<Vec<_>>().join(", ");
                format!(
                    "Pred {{ tr = {:?}, tys = [{tys}], assocs = [{assocs}] }}",
                    p.tr.to_string()
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let lacks = s
            .lacks
            .iter()
            .map(|(i, ls)| {
                let ls = ls
                    .iter()
                    .map(|l| format!("{:?}", l.to_string()))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Lacking {{ at = {i}, labels = [{ls}] }}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "Scheme {{ quant = [{quant}], preds = [{preds}], ty = {}, lacks = [{lacks}] }}",
            ty(&s.ty)
        )
    }
    let mut out = String::from(
        "-- Prims: the type of every primitive, as `meadow_infer` has it -- its\n\
         -- effects opened, as a use of it sees them -- by name, in the order the\n\
         -- resolver hands out their binders (`meadow_hir::PRIMS`).\n\
         --\n\
         -- Written by `write_prims` in `buildtools/meadow/tests/bootstrap.rs`, from\n\
         -- the Rust compiler's table; not by hand. Each entry keeps the scheme as the\n\
         -- Rust compiler writes it, which the test below holds `showScheme` to.\n\n\
         use MeadowBoot.Types\n\
         use MeadowBoot.Types.Type.*\n\
         use MeadowBoot.Types.VarKind.*\n\
         use Std.Collections.Vector as V\n\
         use Std.Maybe.Maybe.*\n\n\
         -- Each primitive, its scheme -- if it has one -- and that written out: a\n\
         -- primitive to a line, which is what the formatter is told to leave.\n\
         @fmt(skip)\n\
         @pub def prims : [(String, Maybe Scheme, String)] =\n  [ ",
    );
    let entries: Vec<String> = meadow_compiler::hir::PRIMS
        .iter()
        .map(|name| match primitive_scheme(name) {
            Some(s) => format!("({name:?}, Just ({}), {:?})", scheme(&s), s.to_string()),
            None => format!("({name:?}, None, \"\")"),
        })
        .collect();
    out.push_str(&entries.join(",\n    "));
    out.push_str(
        " ]\n\n\
         -- The scheme of the primitive `name`, if it has one.\n\
         @pub fun primScheme (name : String) : Maybe Scheme =\n  \
         match V.find (\\x -> match x with | (n, _, _) -> n == name) prims with\n  \
         | Just (_, s, _) -> s\n  \
         | None -> None\n\n",
    );
    // What each is in core -- `meadow_rt::Prim`, by the name `core_text`
    // writes it with -- and how many arguments it takes at once: what
    // lowering to core makes of a mention of one.
    out.push_str(
        "-- Each primitive that is an operation of core: its name there, and how many\n\
         -- arguments it takes at once.\n\
         @fmt(skip)\n\
         @pub def primOps : [(String, String, Int)] =\n  [ ",
    );
    let ops: Vec<String> = meadow_compiler::hir::PRIMS
        .iter()
        .filter_map(|name| {
            let p = meadow_compiler::core::Prim::from_name(name)?;
            Some(format!("({name:?}, {:?}, {})", format!("{p:?}"), p.arity()))
        })
        .collect();
    out.push_str(&ops.join(",\n    "));
    out.push_str(
        " ]\n\n\
         -- --- tests ---------------------------------------------------------------------------\n\n\
         use Std.Test (assertEq)\n\n\
         @test fun everyPrimitiveIsWrittenAsTheRustCompilerWritesIt () =\n  \
         let wrong = V.concatMap (\\x -> match x with | (n, Just s, shown) -> (if showScheme s == shown then [] else [\"${n}: ${showScheme s}, not ${shown}\"]) | _ -> []) prims in\n  \
         assertEq wrong [] \"each as it is written there\"\n",
    );
    std::fs::write(repo().join("bootstrap/src/Prims.mw"), out).expect("the table");
}

/// What this compiler's `infer` dump of the file `MEADOWBOOT_INFER` is -- or,
/// for a package's directory, of each of its files, under a line naming it:
/// run by hand, `cargo test --test bootstrap infer_dump -- --ignored
/// --nocapture`, to see what MeadowBoot is to write.
#[test]
#[ignore]
fn infer_dump() {
    let Some(file) = std::env::var_os("MEADOWBOOT_INFER").map(PathBuf::from) else {
        return;
    };
    if file.is_dir() {
        let mut dumps: Vec<(PathBuf, String)> = inferred_package(&file).into_iter().collect();
        dumps.sort();
        for (f, d) in dumps {
            print!("== {}\n{d}", f.display());
        }
        return;
    }
    let file = file.canonicalize().expect("the file");
    let root = package_of(&file).expect("its package");
    let dumps = inferred_package(&root);
    let found = dumps
        .iter()
        .find(|(f, _)| f.canonicalize().is_ok_and(|f| f == file));
    match found {
        Some((_, d)) => print!("{d}"),
        None => println!("not compiled"),
    }
}

/// The two tests that hand MeadowBoot this compiler's expansions take turns.
///
/// Each turns on the compiler's record of what its macros expanded to, which
/// is one for the whole process, and each empties and fills the one
/// directory MeadowBoot reads them from. Run together, as `cargo test` runs
/// tests unless it is told otherwise, each read what the other had half
/// written: eighteen files renamed differently and twenty-nine inferred
/// differently, in a tree where none do.
fn expansions_turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|p| p.into_inner())
}

/// Where the rename test leaves what this compiler's macros expanded to, for
/// MeadowBoot: a file a package, `Pkg.json`. One directory, refilled by each
/// run and read by the run cache, so it lives beside that cache.
fn expansions_dir() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("meadowboot-expansions")
}

/// Write `expanded` there, each package's in its file: a JSON array, an
/// expansion an element, `[file, from, to, kind, what]` -- `what` the
/// expansion as `meadow_compiler::expand::record` writes it.
fn write_expansions(expanded: &[(String, meadow_compiler::expand::record::Recorded)]) {
    let dir = expansions_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a directory for the expansions");
    let mut by_package: HashMap<&str, Vec<String>> = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for (file, r) in expanded {
        if !seen.insert((file.clone(), r.at.start, r.at.end, r.kind)) {
            continue;
        }
        let pkg = file.split('/').next().unwrap_or_default();
        by_package.entry(pkg).or_default().push(format!(
            "[{:?},{},{},{:?},{}]",
            file, r.at.start, r.at.end, r.kind, r.json
        ));
    }
    for (pkg, entries) in by_package {
        std::fs::write(
            dir.join(format!("{pkg}.json")),
            format!("[{}]", entries.join(",\n")),
        )
        .expect("the expansions");
    }
}

/// What this compiler's `rename` dump of the file `MEADOWBOOT_RENAME` is:
/// run by hand, `cargo test --test bootstrap rename_dump -- --ignored
/// --nocapture`, to see what MeadowBoot is to write.
#[test]
#[ignore]
fn rename_dump() {
    let Some(file) = std::env::var_os("MEADOWBOOT_RENAME").map(PathBuf::from) else {
        return;
    };
    let file = file.canonicalize().expect("the file");
    let root = package_of(&file).expect("its package");
    let dumps = renamed_package(&root);
    let found = dumps
        .iter()
        .find(|(f, _)| f.canonicalize().is_ok_and(|f| f == file));
    match found {
        Some((_, d)) => print!("{d}"),
        None => println!("not compiled"),
    }
}

#[test]
fn every_source_renames_as_meadow_rename_renames_it() {
    let _one_at_a_time = expansions_turn();
    let files = sources(&["lib", "examples", "benches", "bootstrap", "glade", "silo"]);
    // This compiler first, keeping what its macros expanded to, which
    // MeadowBoot is then given.
    let rust_started = std::time::Instant::now();
    let mut packages: HashMap<PathBuf, HashMap<PathBuf, String>> = HashMap::new();
    let mut expanded = Vec::new();
    // The standard library's too, which a build otherwise reads back from a
    // cache without expanding anything.
    meadow_compiler::expand::record::start();
    let _ = meadow::stdlib::compile_fresh(as_meadowboot_builds());
    for r in meadow_compiler::expand::record::take() {
        if let Some(file) = named_file(&r.filename, &[]) {
            expanded.push((file, r));
        }
    }
    for p in &files {
        let root = package_of(p).unwrap_or_default();
        if !packages.contains_key(&root) {
            let dumps = renamed_recording(&root, &mut expanded);
            packages.insert(root, dumps);
        }
    }
    eprintln!(
        "the Rust compiler: {} packages in {:.0?}",
        packages.len(),
        rust_started.elapsed()
    );
    write_expansions(&expanded);
    let theirs = per_file("rename", &files);
    let bad = differences(&theirs, |p| {
        let root = package_of(p).unwrap_or_default();
        let dumps = &packages[&root];
        let me = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        dumps
            .iter()
            .find(|(f, _)| f.canonicalize().is_ok_and(|f| f == me))
            .map(|(_, d)| d.clone())
            .unwrap_or_else(|| "not compiled\n".to_string())
    });
    assert!(
        bad.is_empty(),
        "{} of {} files rename differently:\n\n{}",
        bad.len(),
        files.len(),
        bad.iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

// --- evaluating: the CEK machine ------------------------------------------------

/// The programs `glade/tests/differential.rs` checks every back end with: the
/// string literal given to each `agree(…)` there, or the file beside it that
/// an `agree` of `include_str!` names. Read from that file, so a case added
/// there is one here.
fn glade_programs() -> Vec<String> {
    // Read as the compiler reads a Rust file: a checkout on Windows has
    // `\r\n` line endings, and a `\r` left in a case's text -- before the
    // newline a `\` continues a string over, say -- makes it a different
    // program, or none.
    let read = |name: &str| {
        std::fs::read_to_string(repo().join("glade/tests").join(name))
            .expect("the glade cases")
            .replace("\r\n", "\n")
    };
    let text = read("differential.rs");
    let mut out = Vec::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("agree(") {
        rest = &rest[at + "agree(".len()..];
        let arg = rest.trim_start();
        if let Some(file) = arg
            .strip_prefix("include_str!")
            .and_then(|a| a.strip_prefix('('))
            && let Some((name, after)) = rust_string(file)
        {
            out.push(read(&name));
            rest = after;
        } else if let Some((lit, after)) = rust_string(arg) {
            out.push(lit);
            rest = after;
        }
    }
    out
}

/// The Rust string literal `s` starts with -- `"…"` or `r#"…"#` -- and what
/// follows it; `None` when it starts with something else.
fn rust_string(s: &str) -> Option<(String, &str)> {
    if let Some(raw) = s.strip_prefix('r') {
        let hashes = raw.bytes().take_while(|b| *b == b'#').count();
        let body = raw[hashes..].strip_prefix('"')?;
        let close = format!("\"{}", "#".repeat(hashes));
        let end = body.find(&close)?;
        return Some((body[..end].to_string(), &body[end + close.len()..]));
    }
    let body = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = body.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &body[i + 1..])),
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '0' => out.push('\0'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                'x' => {
                    let hex: String = (0..2)
                        .filter_map(|_| chars.next().map(|(_, h)| h))
                        .collect();
                    out.push(u8::from_str_radix(&hex, 16).ok()? as char);
                }
                'u' => {
                    chars.next(); // `{`
                    let mut hex = String::new();
                    for (_, h) in chars.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                // A line continued: the break and the next line's indentation
                // are not in the string.
                '\n' => {
                    while chars.peek().is_some_and(|(_, w)| w.is_whitespace()) {
                        chars.next();
                    }
                }
                other => {
                    out.push('\\');
                    out.push(other);
                }
            },
            c => out.push(c),
        }
    }
    None
}

/// `src` compiled with no library, as the glade cases are: its definitions,
/// entered at `main`.
fn compiled(src: &str) -> Result<core::Program, String> {
    let opts = meadow_compiler::Options::default().entry("result");
    let (pkg, diags) = meadow_compiler::compile_str_with("boot", src, opts);
    if !diags.is_empty() {
        return Err(diags
            .iter()
            .map(|d| d.msg.clone())
            .collect::<Vec<_>>()
            .join("; "));
    }
    let entry = pkg.value_entry;
    Ok(core::Program {
        defs: pkg.defs.clone(),
        entry,
        ctor_fields: pkg.ctor_fields.clone(),
        variants: pkg.variants.clone(),
        origins: Default::default(),
    })
}

/// What the Rust CEK machine answers for `p`, as a line: its value as the
/// machine displays it, or `error: why`.
fn cek(p: &core::Program) -> String {
    match meadow_eval::run(p) {
        Ok(v) => v.to_string(),
        Err(e) => format!("error: {}", e.msg),
    }
}

/// `p` as MeadowBoot's `eval` reads it: the program the CEK machine runs --
/// generic definitions copied per number type, and types gone -- written in
/// `CoreText`, the grammar in `bootstrap/src/Core.mw`. A word says what each
/// thing is and comes first, a list is in brackets, a number is a number (a
/// float its bits), and names and text are quoted, with `\xNN` for a control
/// byte, a backslash or a quote.
fn core_text(p: &core::Program) -> String {
    let p = core::erase::program(&core::specialize::program(p));
    let mut out = format!("program {}\ndefs", p.entry.map_or(-1, |v| v.0 as i64));
    for d in &p.defs {
        out.push_str(&format!("\n {} ", d.var.0));
        term(&d.term, &mut out);
    }
    out.push_str("\nfields");
    let mut fields: Vec<_> = p.ctor_fields.iter().collect();
    fields.sort_by_key(|(k, _)| k.to_string());
    for (ctor, fs) in fields {
        out.push_str(&format!(" {} [", quoted(ctor)));
        for f in fs {
            out.push_str(&format!(" {}", quoted(f)));
        }
        out.push_str(" ]");
    }
    out.push('\n');
    out
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        let n = c as u32;
        if n < 32 || n == 127 || c == '\\' || c == '"' {
            out.push_str(&format!("\\x{n:02X}"));
        } else {
            out.push(c);
        }
    }
    out.push('"');
    out
}

/// A literal, exactly: a float is its bits, since text would have to be parsed
/// back, and a parser rounds.
fn lit(l: &Lit, out: &mut String) {
    let s = match l {
        Lit::Int(i) | Lit::AnyInt(i, _) => format!("int {i}"),
        Lit::BigInt(i) => format!("bigint {i}"),
        Lit::Float(x) | Lit::AnyFloat(x, _) => format!("f64 {}", x.to_bits() as i64),
        Lit::Float32(x) => format!("f32 {}", x.to_bits()),
        Lit::Word(w, b) => format!("word {} {}", quoted(&format!("{w:?}")), *b as i64),
        Lit::Str(s) | Lit::Sym(s) => format!("str {}", quoted(s)),
        Lit::Char(c) => format!("char {}", *c as u32),
        Lit::Bool(b) => b.to_string(),
        Lit::Unit => "unit".to_string(),
    };
    out.push_str(&s);
}

fn pats(ps: &[Pat], out: &mut String) {
    out.push_str(" [");
    for q in ps {
        out.push(' ');
        pat(q, out);
    }
    out.push_str(" ]");
}

fn pat(p: &Pat, out: &mut String) {
    match p {
        Pat::Wild => out.push_str("wild"),
        Pat::Var(v, _) => out.push_str(&format!("pvar {}", v.0)),
        Pat::As(v, _, sub) => {
            out.push_str(&format!("pas {} ", v.0));
            pat(sub, out);
        }
        Pat::Lit(l) => {
            out.push_str("plit ");
            lit(l, out);
        }
        Pat::Tuple(ps) => {
            out.push_str("ptuple");
            pats(ps, out);
        }
        Pat::Array(ps) => {
            out.push_str("parray");
            pats(ps, out);
        }
        Pat::Ctor(name, ps) => {
            out.push_str(&format!("pctor {}", quoted(name)));
            pats(ps, out);
        }
        Pat::Record(fields) => {
            out.push_str("precord [");
            for (l, q) in fields {
                out.push_str(&format!(" {} ", quoted(l)));
                pat(q, out);
            }
            out.push_str(" ]");
        }
    }
}

/// `head`, then each of `ts`, a space before each.
fn node(head: &str, ts: &[&Term], out: &mut String) {
    out.push_str(head);
    for t in ts {
        out.push(' ');
        term(t, out);
    }
}

/// `head`, then `ts` in brackets.
fn list(head: &str, ts: &[Term], out: &mut String) {
    out.push_str(head);
    out.push_str(" [");
    for t in ts {
        out.push(' ');
        term(t, out);
    }
    out.push_str(" ]");
}

fn term(t: &Term, out: &mut String) {
    match t {
        Term::Var(v) => out.push_str(&format!("var {}", v.0)),
        Term::Lit(l) => {
            out.push_str("const ");
            lit(l, out);
        }
        Term::Loc(_, inner) | Term::TyLam(_, inner) | Term::TyApp(inner, _) => term(inner, out),
        Term::Lam(v, _, body) => node(&format!("lam {}", v.0), &[body], out),
        Term::App(f, a) => node("app", &[f, a], out),
        Term::Let(v, _, rhs, body) => node(&format!("let {}", v.0), &[rhs, body], out),
        Term::LetRec(binds, body) => {
            out.push_str("letrec [");
            for (v, _, rhs) in binds {
                node(&format!(" {}", v.0), &[rhs], out);
            }
            out.push_str(" ]");
            node("", &[body], out);
        }
        Term::If(c, a, b) => node("if", &[c, a, b], out),
        Term::Tuple(xs) => list("tuple", xs, out),
        Term::Array(xs, _) => list("array", xs, out),
        Term::Proj(x, i) => {
            node("proj", &[x], out);
            out.push_str(&format!(" {i}"));
        }
        Term::Record(fields) => {
            out.push_str("record [");
            for (l, x) in fields {
                node(&format!(" {}", quoted(l)), &[x], out);
            }
            out.push_str(" ]");
        }
        Term::Sel(x, l, _) => {
            node("sel", &[x], out);
            out.push_str(&format!(" {}", quoted(l)));
        }
        Term::Extend(x, l, v) => {
            node("extend", &[x], out);
            node(&format!(" {}", quoted(l)), &[v], out);
        }
        Term::Ctor(name, _, xs) => list(&format!("ctor {}", quoted(name)), xs, out),
        Term::Prim(op, xs, _) => list(&format!("prim {}", quoted(&format!("{op:?}"))), xs, out),
        Term::Case(s, arms, _) => {
            node("case", &[s], out);
            out.push_str(" [");
            for (p, g, b) in arms {
                out.push(' ');
                pat(p, out);
                if let Some(g) = g {
                    node(" when", &[g], out);
                }
                node("", &[b], out);
            }
            out.push_str(" ]");
        }
        Term::Perform(effect, op, arg, _) => node(
            &format!("perform {} {}", quoted(effect), quoted(op)),
            &[arg],
            out,
        ),
        Term::Handle {
            body, clauses, ret, ..
        } => {
            node("handle", &[body], out);
            out.push_str(" [");
            for c in clauses {
                node(
                    &format!(
                        " {} {} {} {}",
                        quoted(&c.effect),
                        quoted(&c.op),
                        c.param.0,
                        c.resume.0
                    ),
                    &[&c.body],
                    out,
                );
            }
            out.push_str(" ]");
            if let Some((v, _, b)) = ret {
                node(&format!(" return {}", v.0), &[b], out);
            }
        }
        Term::Join {
            var,
            params,
            rhs,
            body,
            ..
        } => {
            let ps: Vec<String> = params.iter().map(|(v, _)| format!(" {}", v.0)).collect();
            node(
                &format!("join {} [{} ]", var.0, ps.concat()),
                &[rhs, body],
                out,
            );
        }
        Term::Jump(j, args, _) => list(&format!("jump {}", j.0), args, out),
        Term::Error => out.push_str("error"),
    }
}

/// Programs with traits, which the glade cases -- compiled with no library
/// -- have none of: what dictionary passing has to get right. And one with
/// views in its patterns.
fn trait_programs() -> Vec<String> {
    [
        // A default, an `impl` that has its own, and a function of two
        // dictionaries.
        r#"trait Shape a {
  fun area : a -> Int
  fun twice : a -> Int
    | twice x = area x + area x
}

data Sq = Sq Int

data Rect = Rect Int Int

impl Shape Sq {
  fun area s = match s with | Sq n -> n * n
}

impl Shape Rect {
  fun area r = match r with | Rect w h -> w * h
  fun twice r = 0 - 1
}

fun total x y = area x + twice y

def result = (total (Sq 3) (Rect 2 5), twice (Sq 2), total (Rect 1 1) (Sq 1))
"#,
        // An `impl` with a `where`: a dictionary made of another.
        r#"trait Named a {
  fun name : a -> String
}

data Box a = Box a

data Dog = Dog

data Cat = Cat

impl Named Dog {
  fun name d = "dog"
}

impl Named Cat {
  fun name c = "cat"
}

impl Named (Box a) where Named a {
  fun name b = match b with | Box x -> concatStrings #["box of ", name x]
}

fun both x y = concatStrings #[name x, " and ", name y]

def result = (both (Box (Box Dog)) Cat, name (Box Cat))
"#,
        // A trait that requires one: the required trait's dictionary out of
        // the requiring one's.
        r#"trait Base a {
  fun base : a -> Int
}

trait Scaled a <: Base a {
  fun scale : a -> Int
}

data One = One

data Wrap a = Wrap a

impl Base One {
  fun base x = 7
}

impl Scaled One {
  fun scale x = 3
}

impl Base (Wrap a) where Base a {
  fun base w = match w with | Wrap x -> base x + 1
}

impl Scaled (Wrap a) where Scaled a {
  fun scale w = match w with | Wrap x -> scale x * 2
}

fun scaled x = base x * scale x

fun count n x = if n <= 0 then 0 else scaled x + count (n - 1) x

def result = (scaled One, scaled (Wrap (Wrap One)), count 3 (Wrap One))
"#,
        // Functions that call each other with one dictionary, and a method
        // as a value.
        r#"trait Step a {
  fun step : a -> a
  fun finished : a -> Bool
}

data Count = Count Int

impl Step Count {
  fun step c = match c with | Count n -> Count (n - 1)
  fun finished c = match c with | Count n -> n <= 0
}

fun evens x = if finished x then 0 else 1 + odds (step x)

fun odds x = if finished x then 0 else 1 + evens (step x)

fun apply f x = f x

def result = (evens (Count 5), match apply step (Count 3) with | Count n -> n)
"#,
        // Values that are not pointers through generic code: an `impl` at
        // `Int` and at `Float`, one generic in two types made of them, and a
        // local function used at two types.
        r#"trait Double a {
  fun double : a -> a
}

data Pair a b = Pair a b

impl Double Int {
  fun double n = n * 2
}

impl Double Float {
  fun double x = _primMulF x 2.0
}

impl Double (Pair a b) where Double a, Double b {
  fun double p = match p with | Pair x y -> Pair (double x) (double y)
}

fun quad x = double (double x)

fun first p = match p with | Pair x y -> x

fun both p = match p with | Pair x y -> (x, y)

def result =
  let same = \x -> x in
  (quad 3, first (quad (Pair 1 2.5)), both (quad (Pair 0.5 7)), same 4, same "s")
"#,
        // Views in patterns: one under a guard, and one whose function is
        // written with a name the pattern bound to its left.
        r#"use M.*

data M = N | J Int

fun half n = if n % 2 == 0 then J (n / 2) else N

fun f x = match x with
  | (half -> J k) if k > 10 -> k + 1000
  | (half -> J k) -> k
  | _ -> 0 - 1

fun g p = match p with
  | (k, (\n -> if n > k then J (n - k) else N) -> J d) -> d
  | _ -> 0

def result = (f 8, f 7, f 40, g (3, 10), g (3, 1))
"#,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Each glade case that compiles and has a `result`, and then each of
/// [`trait_programs`], written as a package of its own under `dir` -- no library, as the case is compiled -- with what
/// the Rust CEK machine answers for it: the file to run, and the answer.
fn run_cases(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let glade = glade_programs();
    let theirs = glade.len();
    let programs: Vec<String> = glade.into_iter().chain(trait_programs()).collect();
    for (i, src) in programs.iter().enumerate() {
        let p = match compiled(src) {
            Ok(p) => p,
            Err(why) if i >= theirs => panic!("a program with traits does not compile: {why}"),
            Err(_) => continue,
        };
        if p.entry.is_none() {
            continue;
        }
        let pkg = dir.join(format!("case{i:03}"));
        std::fs::create_dir_all(pkg.join("src")).expect("a package directory");
        std::fs::write(
            pkg.join("Meadow.toml"),
            "[package]\nname = \"boot\"\nversion = \"0.1.0\"\n",
        )
        .expect("a manifest");
        let file = pkg.join("src").join("Main.mw");
        std::fs::write(&file, src).expect("a source file");
        out.push((file, cek(&p)));
    }
    out
}

/// The cases of [`run_cases`] written where `MEADOWBOOT_CASES` says, each
/// with an `expected.txt` beside its manifest: to run a build of MeadowBoot
/// on by hand, without this test building one.
#[test]
#[ignore]
fn write_run_cases() {
    let dir = PathBuf::from(std::env::var("MEADOWBOOT_CASES").expect("MEADOWBOOT_CASES"));
    for (file, want) in run_cases(&dir) {
        let pkg = file.parent().and_then(Path::parent).expect("a package");
        std::fs::write(pkg.join("expected.txt"), format!("{want}\n")).expect("an answer");
    }
}

/// How many cases MeadowBoot has to compile and run to the Rust compiler's
/// answer: what its lowering to core does today, which is not yet all of
/// them. It goes up as the lowering learns more -- the copies a number's
/// type chooses between -- and a case that stops agreeing is a failure
/// whatever the count.
const RUN_CASES_AGREEING: usize = 101;

#[test]
fn glade_cases_compiled_by_meadowboot_evaluate_as_the_rust_compiler_has_them() {
    let dir = meadow_scratch::scratch!("meadowboot-run-{}", std::process::id());
    let cases = run_cases(&dir);
    let wants: std::collections::HashMap<PathBuf, String> = cases.iter().cloned().collect();
    let files: Vec<PathBuf> = cases.iter().map(|(f, _)| f.clone()).collect();
    let theirs = per_file("cek", &files);
    let bad = differences(&theirs, |p| format!("{}\n", wants[p]));
    let _ = std::fs::remove_dir_all(&dir);
    let agreeing = files.len() - bad.len();
    eprintln!("{agreeing} of {} cases agree", files.len());
    if std::env::var_os("MEADOWBOOT_VERBOSE").is_some() {
        for b in &bad {
            eprintln!("{b}\n");
        }
    }
    assert!(
        agreeing >= RUN_CASES_AGREEING,
        "{agreeing} of {} cases agree, and {RUN_CASES_AGREEING} did:\n\n{}",
        files.len(),
        bad.iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

/// A package the program of the next test depends on: a type, functions --
/// one generic in its type -- a value, a trait with a default and two
/// `impl`s, one of them of a type that takes one, an effect, and a record.
const SHAPES: &str = r#"use Shape.*
use Crate.*

@pub data Shape = Circle Int | Rect Int Int

@pub fun area s = match s with | Circle r -> 3 * r * r | Rect w h -> w * h

@pub fun twice f x = f (f x)

@pub def unitSquare = Rect 1 1

@pub trait Measure a {
  fun measure : a -> Int
  fun more : a -> Int
    | more x = measure x + 1
}

impl Measure Shape {
  fun measure s = area s
}

@pub data Crate a = Crate a

impl Measure (Crate a) where Measure a {
  fun measure b = match b with | Crate x -> measure x * 2
}

@pub effect Tick { tick : () -> Int }

@pub fun ticks u = tick () + tick ()

@pub record Point = { x : Int, y : Int }
"#;

/// A program of two units: everything `SHAPES` exports used from another
/// package, with an `impl` of its trait for a type of this one.
const APP: &str = r#"use Shapes (Shape, area, twice, unitSquare, Measure, measure, more, Crate, Tick, tick, ticks, Point)
use Shapes.Shape.*
use Shapes.Crate.*

data Mine = Mine

impl Measure Mine {
  fun measure m = 10
}

fun total x = measure x + more x

def result =
  (
    area (Rect 2 3),
    twice (\n -> n + 1) 5,
    area unitSquare,
    total (Rect 2 3),
    total (Crate Mine.Mine),
    more Mine.Mine,
    handle ticks () with { tick u k -> k 4 },
    (Point { x = 1, y = 2 }).y
  )

"#;

/// A program of more than one unit is lowered as one: each unit's
/// definitions under its own package's symbols, a mention of another unit's
/// by its symbol, and the declarations of the units before a unit before
/// its own. What the Rust compiler answers for this one -- built with the
/// standard library, which it uses nothing of -- is written here.
#[test]
fn a_program_of_two_units_lowered_by_meadowboot_answers_as_the_rust_compiler_has_it() {
    let dir = meadow_scratch::scratch!("meadowboot-units-{}", std::process::id());
    let package = |name: &str, manifest: &str, file: &str, text: &str| {
        let pkg = dir.join(name);
        std::fs::create_dir_all(pkg.join("src")).expect("a package directory");
        std::fs::write(pkg.join("Meadow.toml"), manifest).expect("a manifest");
        let path = pkg.join("src").join(file);
        std::fs::write(&path, text).expect("a source file");
        path
    };
    package(
        "Shapes",
        "[package]\nname = \"Shapes\"\nversion = \"0.1.0\"\n",
        "Lib.mw",
        SHAPES,
    );
    let main = package(
        "App",
        "[package]\nname = \"App\"\nversion = \"0.1.0\"\n\n[dependencies]\nShapes = { path = \"../Shapes\" }\n",
        "Main.mw",
        APP,
    );
    let lowered = per_file("lower", &[main]);
    let text = &lowered[0].1;
    let want = "(6, 7, 1, 13, 41, 11, 8, 2)";
    let (interpreted, on_axcut) = (cut_answer(text), axcut_answer(text));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(interpreted, want, "on the Cut interpreter:\n{text}");
    assert_eq!(on_axcut, want, "on the AxCut machine:\n{text}");
}

/// A program that uses the standard library: lowered with it, the whole of
/// the library's definitions before the program's.
const WITH_STD: &str = r#"use Std.Collections.Vector as V
use Std.Collections.HashMap as H
use Std.Maybe as M
use Std.String as S

fun double x = x * 2

def result =
  (
    V.map double [1, 2, 3],
    V.foldl (\a b -> a + b) 0 [1, 2, 3],
    M.map double (Just 4),
    "a" ++ "b",
    show 12,
    1 :: 2 :: Nil,
    H.lookup "b" (H.insert "b" 2 H.empty),
    S.join ", " (S.split "," "x,y"),
    "${show 3} and ${show True}"
  )
"#;

/// A program that uses the standard library is lowered with it and runs on
/// the AxCut machine: the library's traits as dictionaries, its generic
/// definitions given descriptors, and the runtime knowing its vector by the
/// roles the program declares. What the Rust compiler answers is written
/// here.
#[test]
fn a_program_with_the_standard_library_lowered_by_meadowboot_answers_as_the_rust_compiler_has_it() {
    let dir = meadow_scratch::scratch!("meadowboot-std-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"WithStd\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    let main = dir.join("src").join("Main.mw");
    std::fs::write(&main, WITH_STD).expect("a source file");
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .arg(&main)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        // With no macro expanded: what a macro of the library's writes is not
        // all lowered yet, and the program uses none of it.
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let text = stdout
        .split_once("\ncut 0\n")
        .map(|(_, rest)| format!("cut 0\n{rest}"))
        .unwrap_or_else(|| {
            panic!(
                "no program:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
    assert_eq!(
        axcut_answer(&text),
        r#"([2, 4, 6], 6, Just(8), "ab", "12", [1; 2], Just(2), "x, y", "3 and True")"#
    );
}

/// Two packages that do not know each other, each with an `impl`: the first
/// `impl` of each has the same binder in its own unit, the first below the
/// standard library's. A unit that depends on both must still tell the two
/// dictionaries apart. It took one for the other, and called `Banana`'s
/// `display` with an `Apple`, which no case of it matches.
#[test]
fn the_impls_of_two_packages_that_do_not_know_each_other_are_told_apart() {
    let dir = meadow_scratch::scratch!("meadowboot-siblings-{}", std::process::id());
    let package = |name: &str, deps: &str, file: &str, text: &str| {
        let pkg = dir.join(name);
        std::fs::create_dir_all(pkg.join("src")).expect("a package directory");
        std::fs::write(
            pkg.join("Meadow.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{deps}"),
        )
        .expect("a manifest");
        let path = pkg.join("src").join(file);
        std::fs::write(&path, text).expect("a source file");
        path
    };
    for fruit in ["Apple", "Banana"] {
        let lower = fruit.to_lowercase();
        package(
            fruit,
            "",
            "Lib.mw",
            &format!(
                "@pub data {fruit} = {fruit} Int\n\n\
                 impl Display {fruit} {{\n  \
                 fun display x = match x with | {fruit} n -> \"{lower} ${{show n}}\"\n}}\n\n\
                 @pub fun {lower} (n : Int) : {fruit} = {fruit} n\n"
            ),
        );
    }
    let main = package(
        "Bowl",
        "\n[dependencies]\nApple = { path = \"../Apple\" }\nBanana = { path = \"../Banana\" }\n",
        "Main.mw",
        "use Apple (apple)\nuse Banana (banana)\n\n\
         fun shown x = display x\n\n\
         def result = (shown (apple 1), display (banana 2), display (apple 3), shown (banana 4))\n",
    );
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .arg(&main)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let text = stdout
        .split_once("\ncut 0\n")
        .map(|(_, rest)| format!("cut 0\n{rest}"))
        .unwrap_or_else(|| {
            panic!(
                "no program:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
    assert_eq!(
        axcut_answer(&text),
        r#"("apple 1", "banana 2", "apple 3", "banana 4")"#
    );
}

/// A handler catches an effect whose name came to it through another
/// package's `@pub use`, in MeadowBoot as in the Rust compiler: `Rx` exports
/// `Fx`'s `Ask` and `Std.Random`'s `Entropy` again, and `App` handles both by
/// the names `Rx` gives them. MeadowBoot named the clause's effect by the
/// package it came through and the `perform` by the package that declares
/// it, so the two never met: `ask` went unhandled, and `secureToken` drew
/// fresh bytes from the operating system where the handler would have given
/// the same four every time.
///
/// A clause whose operation is not in scope answers the one effect the
/// package's dependencies declare with an operation of that name: `tell`,
/// `Fx`'s, and in `Plain`, which brings in `secureToken` and not `Entropy`,
/// `secureBytes`, the standard library's. `App`'s modules `Aaa` and `Zzz`
/// each declare an effect of their own with a `secureBytes` and handle it,
/// one first by name and one last, so that neither a name's spelling nor
/// the order of a hash map can pick one effect for another: each handler
/// catches its own effect and only that. `App` depends on `Fx` too because
/// the Rust compiler knows the effects only of the packages a unit depends
/// on itself.
///
/// A parameter or a `let` of the operation's name hides nothing from the
/// clause, which names an operation. The prelude's operations, `exit` among
/// them, count with the dependencies': one is the clause's where nothing
/// else has the name, and is no nearer than a dependency's that does. Where
/// two dependencies each declare an effect with the operation and the
/// module brings in neither, where it brings in both, or where no
/// dependency declares one, both compilers refuse the clause, saying why,
/// rather than pick one or leave it to the back end.
#[test]
fn a_handler_catches_an_effect_another_package_exports_again() {
    let root = meadow_scratch::scratch!("meadowboot-reexported-{}", std::process::id());
    let package = |name: &str, deps: &str, file: &str, text: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).expect("a package directory");
        std::fs::write(
            dir.join("Meadow.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{deps}"),
        )
        .expect("a manifest");
        std::fs::write(dir.join("src").join(file), text).expect("a source file");
        dir
    };
    let module = |dir: &Path, file: &str, text: &str| {
        std::fs::write(dir.join("src").join(file), text).expect("a module");
    };
    package(
        "Fx",
        "",
        "Lib.mw",
        "@pub effect Ask {\n  ask : Int -> Int,\n}\n\n\
         @pub effect Tell {\n  tell : Int -> Int,\n}\n\n\
         @pub fun askTwice (n : Int) : Int ! { Ask | e } = ask n + ask (n + 1)\n\n\
         @pub fun tellTwice (n : Int) : Int ! { Tell | e } = tell n + tell (n + 1)\n",
    );
    package(
        "Rx",
        "\n[dependencies]\nFx = { path = \"../Fx\" }\n",
        "Lib.mw",
        "@pub use Fx (Ask, Tell, askTwice, tellTwice)\n\
         @pub use Std.Random (Entropy, secureToken)\n",
    );
    let app = package(
        "App",
        "\n[dependencies]\nFx = { path = \"../Fx\" }\nRx = { path = \"../Rx\" }\n",
        "Main.mw",
        "mod Aaa\nmod Plain\nmod Zzz\n\n\
         use Rx (Ask, Entropy, askTwice, secureToken, tellTwice)\n\
         use App.Aaa (decoy)\n\
         use App.Plain (plain)\n\
         use App.Zzz (noise)\n\
         use Std.Test (assertEq)\n\n\
         fun asked () = handle askTwice 10 with { ask n k -> k (n * 100) }\n\n\
         fun told () = handle tellTwice 3 with { tell n k -> k (n + 1) }\n\n\
         fun drawn () = handle secureToken 4 with { secureBytes n k -> k #[1, 2, 3, 4] }\n\n\
         @test fun asks () = assertEq (asked ()) 2100 \"asked\"\n\n\
         @test fun tells () = assertEq (told ()) 9 \"told\"\n\n\
         @test fun draws () = assertEq (drawn ()) \"01020304\" \"drawn\"\n\n\
         @test fun decoys () = assertEq (decoy ()) 1 \"decoy\"\n\n\
         @test fun noises () = assertEq (noise ()) 2 \"noise\"\n\n\
         @test fun plainly () = assertEq (plain ()) \"0506\" \"plain\"\n\n\
         fun main () =\n  \
         let u = println (show (asked ())) in\n  \
         let v = println (show (told ())) in\n  \
         let w = println (show (decoy ())) in\n  \
         let x = println (show (noise ())) in\n  \
         let y = println (plain ()) in\n  \
         println (drawn ())\n",
    );
    module(
        &app,
        "Aaa.mw",
        "@pub effect Entropy {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
         @pub fun decoy () : Int = \
         handle arrayLen (secureBytes 2) with { secureBytes n k -> k #[9] }\n",
    );
    module(
        &app,
        "Zzz.mw",
        "@pub effect Entropy {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
         @pub fun noise () : Int = \
         handle arrayLen (secureBytes 3) with { secureBytes n k -> k #[9, 9] }\n",
    );
    module(
        &app,
        "Plain.mw",
        "use Rx (secureToken)\n\n\
         @pub fun plain () : String = \
         handle secureToken 2 with { secureBytes n k -> k #[5, 6] }\n",
    );
    let path = app.as_os_str();
    // The program's six lines come last, after what the build says.
    let last = |s: &str| {
        let lines: Vec<&str> = s.lines().collect();
        lines[lines.len().saturating_sub(6)..].join("\n")
    };
    let ((rust_code, rust), (boot_code, boot)) =
        both_say(&["run".as_ref(), "--offline".as_ref(), path]);
    assert_eq!(
        (rust_code, last(&rust).as_str()),
        (Some(0), "2100\n9\n1\n2\n0506\n01020304"),
        "meadow run:\n{rust}"
    );
    assert_eq!(
        (boot_code, last(&boot)),
        (rust_code, last(&rust)),
        "MeadowBoot run:\n{boot}"
    );
    let ((rust_code, rust), (boot_code, boot)) =
        both_say(&["test".as_ref(), "--offline".as_ref(), path]);
    assert!(
        rust.contains("test result: ok. 6 passed; 0 failed"),
        "meadow test:\n{rust}"
    );
    assert_eq!(
        (boot_code, test_report(&boot)),
        (rust_code, test_report(&rust)),
        "MeadowBoot test:\n{boot}"
    );

    // Refused: what each compiler says, on either stream.
    let refusal = |dir: &Path| {
        let all = |o: std::process::Output| {
            (
                o.status.success(),
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                ),
            )
        };
        let rust = plain_command(meadow())
            .args(["run", "--offline"])
            .arg(dir)
            .output()
            .expect("meadow runs");
        let boot = plain_command(meadowboot_exe())
            .args(["run", "--offline"])
            .arg(dir)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW_HOST", meadow_host())
            .env_remove("MEADOW")
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .output()
            .expect("MeadowBoot runs");
        (all(rust), all(boot))
    };
    for name in ["Ax", "Bx"] {
        package(
            name,
            "",
            "Lib.mw",
            &format!(
                "@pub effect Ask {{\n  ask : Int -> Int,\n}}\n\n\
                 @pub fun twice{name} (n : Int) : Int ! {{ Ask | e }} = ask n + ask (n + 1)\n"
            ),
        );
    }
    let two = package(
        "Two",
        "\n[dependencies]\nAx = { path = \"../Ax\" }\nBx = { path = \"../Bx\" }\n",
        "Main.mw",
        "use Ax (twiceAx)\n\n\
         fun main () = println (show (handle twiceAx 1 with { ask n k -> k (n * 10) }))\n",
    );
    package(
        "Px",
        "",
        "Lib.mw",
        "@pub effect Ask {\n  ask : Int -> Int,\n}\n\n\
         @pub fun askTwice (n : Int) : Int ! { Ask | e } = ask n + ask (n + 1)\n",
    );
    package(
        "Wx",
        "\n[dependencies]\nPx = { path = \"../Px\" }\n",
        "Lib.mw",
        "use Px (Ask, askTwice)\n\n\
         @pub fun viaW (n : Int) : Int ! { Ask | e } = askTwice n\n",
    );
    let far = package(
        "Far",
        "\n[dependencies]\nWx = { path = \"../Wx\" }\n",
        "Main.mw",
        "use Wx (viaW)\n\n\
         fun main () = println (show (handle viaW 10 with { ask n k -> k (n * 100) }))\n",
    );
    // Both operations in scope, from two `use`s: neither is the clause's.
    let crowded = package(
        "Crowded",
        "\n[dependencies]\nAx = { path = \"../Ax\" }\nBx = { path = \"../Bx\" }\n",
        "Main.mw",
        "use Ax (ask, twiceAx)\nuse Bx (ask, twiceBx)\n\n\
         fun main () = println (show (handle twiceBx 1 with { ask n k -> k (n * 10) }))\n",
    );
    // An operation of the module's own beside one it brings in, as two values
    // of one name are two meanings and neither shadows the other.
    let own_and_used = package(
        "OwnOp",
        "",
        "Main.mw",
        "@pub effect Fake {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
         @pub use Std.Random (Entropy, secureToken)\n\n\
         fun main () = println (handle secureToken 2 with { secureBytes n k -> k #[5, 6] })\n",
    );
    // An ordinary value of the operation's name, a parameter or a `let`,
    // does not hide the operation from the clause: the package's own, and a
    // dependency's brought in with `use` where another dependency declares
    // one of the name too.
    let own = "@pub effect Ask {\n  ask : Int -> Int,\n}\n\n\
               fun twice (n : Int) : Int ! { Ask | e } = ask n + ask (n + 1)\n\n";
    // A dependency's operation of a name the prelude's operations have too.
    package(
        "Uy",
        "",
        "Lib.mw",
        "@pub effect Quit {\n  exit : Int -> Int,\n}\n\n\
         @pub fun quitTwice (n : Int) : Int ! { Quit | e } = exit n + exit (n + 1)\n",
    );
    // A clause for it where the module brings in neither, nested in one
    // where the module brings in the dependency's: the prelude's is no
    // nearer than the dependency's, and the inner clause is refused rather
    // than quietly answering `Std.Process`'s.
    let silent = package(
        "Silent",
        "\n[dependencies]\nUy = { path = \"../Uy\" }\n",
        "Main.mw",
        "mod Inner\n\nuse Uy (exit)\nuse Silent.Inner (inner)\n\n\
         fun main () = println (show (handle inner () with { exit n k -> k n }))\n",
    );
    module(
        &silent,
        "Inner.mw",
        "use Uy (quitTwice)\n\n\
         @pub fun inner () : Int = handle quitTwice 1 with { exit n k -> k (n * 10) }\n",
    );
    let quits = package(
        "Quits",
        "\n[dependencies]\nUy = { path = \"../Uy\" }\n",
        "Main.mw",
        "use Uy (quitTwice)\n\n\
         fun main () = println (show (handle quitTwice 1 with { exit n k -> k (n * 10) }))\n",
    );
    // With no dependency's `exit`, the prelude's is the clause's.
    let prelude_only = package(
        "PreludeOnly",
        "",
        "Main.mw",
        "fun main () = println (handle (let u = exit 3 in \"went on\") with \
         { exit n k -> \"caught ${show n}\" })\n",
    );
    let ((rust_code, rust), (boot_code, boot)) = both_say(&[
        "run".as_ref(),
        "--offline".as_ref(),
        prelude_only.as_os_str(),
    ]);
    let tail = |s: &str| s.lines().last().unwrap_or_default().to_string();
    assert_eq!(
        (rust_code, tail(&rust)),
        (Some(0), "caught 3".to_string()),
        "meadow run:\n{rust}"
    );
    assert_eq!(
        (boot_code, tail(&boot)),
        (rust_code, tail(&rust)),
        "MeadowBoot run:\n{boot}"
    );
    let shadowed = [
        package(
            "ShadowOwn",
            "",
            "Main.mw",
            &format!(
                "{own}fun f (ask : Int) = handle twice ask with {{ ask n k -> k (n * 10) }}\n\n\
                 fun main () = println (show (f 1))\n"
            ),
        ),
        package(
            "ShadowLet",
            "",
            "Main.mw",
            &format!(
                "{own}fun main () =\n  let ask = 1 in\n  \
                 println (show (handle twice ask with {{ ask n k -> k (n * 10) }}))\n"
            ),
        ),
        package(
            "ShadowDep",
            "\n[dependencies]\nAx = { path = \"../Ax\" }\nBx = { path = \"../Bx\" }\n",
            "Main.mw",
            "use Ax (ask, twiceAx)\n\n\
             fun f (ask : Int) = handle twiceAx ask with { ask n k -> k (n * 10) }\n\n\
             fun main () = println (show (f 1))\n",
        ),
        // A dependency's `exit`, brought in: the prelude's `Std.Process` one
        // is not in the way.
        package(
            "QuitsUse",
            "\n[dependencies]\nUy = { path = \"../Uy\" }\n",
            "Main.mw",
            "use Uy (exit, quitTwice)\n\n\
             fun main () = println (show (handle quitTwice 1 with { exit n k -> k (n * 10) }))\n",
        ),
    ];
    for dir in &shadowed {
        let ((rust_code, rust), (boot_code, boot)) =
            both_say(&["run".as_ref(), "--offline".as_ref(), dir.as_os_str()]);
        let tail = |s: &str| s.lines().last().unwrap_or_default().to_string();
        assert_eq!(
            (rust_code, tail(&rust)),
            (Some(0), "30".to_string()),
            "meadow run:\n{rust}"
        );
        assert_eq!(
            (boot_code, tail(&boot)),
            (rust_code, tail(&rust)),
            "MeadowBoot run:\n{boot}"
        );
    }
    for (dir, why) in [
        (
            &two,
            "`ask` is an operation of more than one effect, `Ax.Ask` and `Bx.Ask`: \
             bring the one meant into scope with `use`",
        ),
        (
            &crowded,
            "`ask` is an operation of more than one effect in scope, `Ax.Ask` and `Bx.Ask`: \
             bring in only the one meant",
        ),
        (
            &silent,
            "`exit` is an operation of more than one effect, `Process` and `Uy.Quit`: \
             bring the one meant into scope with `use`",
        ),
        (
            &quits,
            "`exit` is an operation of more than one effect, `Process` and `Uy.Quit`: \
             bring the one meant into scope with `use`",
        ),
        (
            &own_and_used,
            "`secureBytes` is an operation of more than one effect in scope, `OwnOp.Fake` and \
             `Std.Random.Entropy`: bring in only the one meant",
        ),
        (&far, "unknown operation `ask`"),
    ] {
        let ((rust_ok, rust), (boot_ok, boot)) = refusal(dir);
        assert!(
            !rust_ok && rust.contains(why),
            "meadow, for `{why}`:\n{rust}"
        );
        assert!(
            !boot_ok && boot.contains(why),
            "MeadowBoot, for `{why}`:\n{boot}"
        );
        assert!(
            !boot.contains("program.cut"),
            "MeadowBoot's back end:\n{boot}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Functions written once for any number type, used at several: one that
/// calls itself, one that calls another, one over fractions, and one that
/// hands a function generic in its number to the standard library.
const WITH_NUMBERS: &str = r#"use Std.Collections.Vector as V

fun factorial n = if n == 0 then 1 else n * factorial (n - 1)

fun next n = n + 1

fun twiceNext n = next n + next 10

fun half x = x * 0.5

fun bumped xs = V.map (\x -> x + 300) xs

def result =
  (
    factorial 30,
    factorial (toBigInt 30),
    factorial (toUInt8 5),
    twiceNext (toBigInt 0),
    half (toFloat32 1.0),
    half 3.0,
    bumped [toUInt8 0, toUInt8 1],
    bumped [toBigInt 0]
  )
"#;

/// A definition generic in a number's type is copied for each number type it
/// is used at, so that a literal in it is of that type -- the `1` of
/// `factorial` a `BigInt` where its argument is one, and not the `Int` the
/// definition as it is written makes it. Without the copies the first of
/// these wraps and is right, and the rest are not numbers at all.
#[test]
fn a_function_generic_in_its_number_is_right_at_each_number_type_it_is_used_at() {
    let want = "(-8764578968847253504, 265252859812191058636308480000000, 120, 12, 0.5, 1.5, \
                [44, 45], [300])";
    for opt in ["O1", "O2", "O3"] {
        let cut = cut_of(&format!("numbers-{opt}"), WITH_NUMBERS, &["--opt", opt]);
        assert_eq!(axcut_answer(&cut), want, "at {opt}");
    }
}

/// Definitions that are functions without being written with their
/// parameters: another function by another name, one given some of its
/// arguments, one that is such a definition in its turn -- and one whose
/// argument is a call, which is run once where it stands and must stay so.
const WITH_ARITIES: &str = r#"fun add3 x y z = x + y + z

def plus = add3

fun from1 x = add3 1 x

def from12 = add3 1 2

def again = from12

fun next n = n + 1

def held = add3 (next 1) 2

def result = (plus 1 2 4, from1 3 5, again 9, (from1 2) 3, held 3)
"#;

/// A definition's arity is how many parameters the function it is takes, not
/// how many it happens to be written with: from O1 one that is a function in
/// sight given too few arguments, each a name or a literal, is written with
/// the parameters it is missing, and a call that gives them all is then a
/// direct one. O0 leaves a program as it was written. Every level answers
/// the same.
#[test]
fn a_definition_that_is_a_function_has_the_parameters_the_function_takes() {
    // Whether `symbol`'s definition of all its parameters is there, with `n`
    // -- after the name it is shown by, in a debug build.
    let entry = |cut: &str, n: usize| {
        cut.lines().any(|line| {
            line.starts_with("def meadow:Levels/d")
                && line.matches("v19000000").count() == n
                && (line.contains("f (") || line.contains("f @"))
        })
    };
    for opt in ["O0", "O1", "O2", "O3"] {
        let cut = cut_of(&format!("arities-{opt}"), WITH_ARITIES, &["--opt", opt]);
        assert_eq!(axcut_answer(&cut), "(7, 9, 12, 6, 7)", "at {opt}");
        if opt == "O0" {
            assert!(
                !cut.contains("v19000000"),
                "O0 gave a definition parameters"
            );
        }
        if opt == "O1" {
            // `plus` is given three, and `from1`, `from12` and `again` one.
            assert!(entry(&cut, 3), "no definition was given three parameters");
            assert!(entry(&cut, 1), "no definition was given one parameter");
        }
    }
}

/// A program each level does something to that the level under it does not:
/// an operator and `show` at a known type, a small function, and a function
/// that takes a dictionary and is too large to be copied for it below O3 --
/// its body is `show x` a hundred and sixty times over.
fn with_levels() -> String {
    format!(
        "use Std.Collections.Vector as V\n\nfun double x = x * 2\n\nfun big x = {}\n\n\
         def result = (V.map double [1, 2, 3], stringByteLength (big 7))\n",
        vec!["show x"; 160].join(" ++ ")
    )
}

/// What MeadowBoot's `lower` writes of the program `source`, told `args`: the
/// package is made in a directory named for `name`.
fn cut_of(name: &str, source: &str, args: &[&str]) -> String {
    let dir = meadow_scratch::scratch!("meadowboot-{name}-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]
name = \"Levels\"
version = \"0.1.0\"
",
    )
    .expect("a manifest");
    let main = dir.join("src").join("Main.mw");
    std::fs::write(&main, source).expect("a source file");
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .args(args)
        .arg(&main)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .split_once(
            "
cut 0
",
        )
        .map(|(_, rest)| {
            format!(
                "cut 0
{rest}"
            )
        })
        .unwrap_or_else(|| {
            panic!(
                "no program of {name}:
{stdout}
{}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
}

/// What MeadowBoot's `lower` writes of [`with_levels`] at level `opt`.
fn cut_at(opt: &str) -> String {
    cut_of(opt, &with_levels(), &["--opt", opt])
}

/// A build told `whole` optimises its units as one program at the link, where
/// each is otherwise optimised by itself: every unit is kept as it was
/// written, the link joins them, and what is made better is the program. It
/// answers as the program a unit at a time does, at the levels that do
/// anything, with the standard library and without a call of it left out.
#[test]
fn a_program_optimised_as_one_answers_as_one_optimised_a_unit_at_a_time() {
    for opt in ["O1", "O2", "O3"] {
        let cut = cut_of(
            &format!("whole-{opt}"),
            WITH_STD,
            &["--opt", opt, "--set", "whole=true"],
        );
        assert_eq!(
            axcut_answer(&cut),
            r#"([2, 4, 6], 6, Just(8), "ab", "12", [1; 2], Just(2), "x, y", "3 and True")"#,
            "at {opt}"
        );
    }
    let cut = cut_of(
        "whole-levels",
        &with_levels(),
        &["--opt", "O2", "--set", "whole=true"],
    );
    assert_eq!(axcut_answer(&cut), "([2, 4, 6], 160)");
}

/// Each level MeadowBoot optimises at is a level of its own: O0 leaves every
/// method to be asked of its dictionary, O1 reads the known ones, O2 copies
/// small functions to their calls, and O3 copies larger functions for the types
/// they are called at. So each writes a
/// program the level under it does not -- and all four answer the same.
#[test]
fn each_level_meadowboot_optimises_at_writes_its_own_program_and_the_same_answer() {
    let levels = ["O0", "O1", "O2", "O3"];
    let cuts: Vec<String> = levels.iter().map(|o| cut_at(o)).collect();
    for (level, cut) in levels.iter().zip(&cuts) {
        assert_eq!(axcut_answer(cut), "([2, 4, 6], 160)", "at {level}");
    }
    for pair in 0..levels.len() - 1 {
        assert_ne!(
            cuts[pair],
            cuts[pair + 1],
            "{} and {} write the same program",
            levels[pair],
            levels[pair + 1]
        );
    }
}

const WITH_CFG: &str = r#"@cfg(os = "linux")
def system = "linux"

@cfg(os = "macos")
def system = "macos"

@cfg(os = "windows")
def system = "windows"

@cfg(unix)
def family = "unix"

@cfg(windows)
def family = "windows"

@cfg(debug)
def build = "debug"

@cfg(release)
def build = "release"

@cfg(any(fast, feature = "quick"))
def speed = "fast"

@cfg(not(any(fast, feature = "quick")))
def speed = "slow"

@cfg(all(opt_level = "2", backend = "aot", not(test)))
def level = "two"

@cfg(not(all(opt_level = "2", backend = "aot", not(test))))
def level = "other"

-- A field is there or not as a declaration is, and a derive sees the record
-- that is left.
@derive(Debug)
record Shape = {
  @cfg(unix)
  round : Int,
  @cfg(windows)
  square : Int
}

@cfg(unix)
def shape = Shape { round = 1 }

@cfg(windows)
def shape = Shape { square = 2 }

def result = (system, family, build, speed, level, debug shape)
"#;

/// What MeadowBoot's `lower` answers of [`WITH_CFG`], told `args`.
fn cfg_answer(name: &str, args: &[&str]) -> String {
    let dir = meadow_scratch::scratch!("meadowboot-cfg-{name}-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"WithCfg\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    let main = dir.join("src").join("Main.mw");
    std::fs::write(&main, WITH_CFG).expect("a source file");
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .args(args)
        .arg(&main)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let text = stdout
        .split_once("\ncut 0\n")
        .map(|(_, rest)| format!("cut 0\n{rest}"))
        .unwrap_or_else(|| {
            panic!(
                "no program:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
    axcut_answer(&text)
}

/// What a `@cfg` holds of is the build's options: the system and processor
/// MeadowBoot was itself built for unless it is told another, the profile's
/// kind and level, and the flags of `--cfg`.
#[test]
fn a_cfg_is_decided_by_the_options_meadowboot_builds_with() {
    let os = std::env::consts::OS;
    let family = if os == "windows" { "windows" } else { "unix" };
    assert_eq!(
        cfg_answer("host", &[]),
        format!(
            r#"("{os}", "{family}", "debug", "slow", "other", "Shape({})")"#,
            if os == "windows" { 2 } else { 1 }
        )
    );
    assert_eq!(
        cfg_answer(
            "told",
            &[
                "--profile",
                "release",
                "--set",
                "os=windows",
                "--cfg",
                "fast"
            ]
        ),
        r#"("windows", "windows", "release", "fast", "two", "Shape(2)")"#
    );
    assert_eq!(
        cfg_answer(
            "flag",
            &[
                "--set",
                "os=linux,test=true",
                "--opt",
                "O2",
                "--cfg",
                "feature=quick"
            ]
        ),
        r#"("linux", "unix", "debug", "fast", "other", "Shape(1)")"#
    );
    // And the value the program answers is an option of the link's.
    assert_eq!(
        cfg_answer("entry", &["--set", "entry=speed", "--cfg", "fast"]),
        r#""fast""#
    );
}

/// A package of procedural macros: one that writes its argument twice, one
/// that leaves a number at compile time under the name it is given, and one
/// that reads it back.
const MACROS_LIB: &str = r#"use Std.Macro (TokenTree, Loc, Expand, Datum, lookup, define)
use Std.Macro.TokenTree.*
use Std.Macro.Loc.*
use Std.Macro.Delim.*
use Std.Collections.Vector as V
use Std.Maybe.Maybe.*

@macro
@pub fun twice (ts : [TokenTree]) : [TokenTree] ! { Expand | e } =
  V.concat [[Group Paren ts Nowhere], [Punct "+" Nowhere], [Group Paren ts Nowhere]]

@macro
@pub fun remember (ts : [TokenTree]) : [TokenTree] ! { Expand | e } =
  match V.get ts 0 with
  | Just (Word name _) -> (let u = define (name, Datum.Int 20) in [])
  | _ -> [Fail "remember! takes a name" Nowhere]

@macro
@pub fun recalled (ts : [TokenTree]) : [TokenTree] ! { Expand | e } =
  match V.get ts 0 with
  | Just (Word name _) ->
      (match lookup name with
       | Just (Datum.Int n) -> [Num (n + 1) Nowhere]
       | _ -> [Num 0 Nowhere])
  | _ -> [Fail "recalled! takes a name" Nowhere]
"#;

/// A program that calls them: `first` looks up what a call written after it
/// defines, so it waits a round.
const MACROS_APP: &str = r#"use Mac (twice!, remember!, recalled!)

def first = recalled!(kept)

remember!(kept)

def result = (twice!(first), twice!(1 + 2))
"#;

/// What [`MACROS_APP`] answers, compiled by MeadowBoot with its macros run
/// on `engine`.
fn macros_answer(engine: &str) -> String {
    let dir = meadow_scratch::scratch!("meadowboot-macros-{engine}-{}", std::process::id());
    for (pkg, manifest, file, text) in [
        (
            "Mac",
            "[package]\nname = \"Mac\"\nversion = \"0.1.0\"\n",
            "Lib.mw",
            MACROS_LIB,
        ),
        (
            "App",
            "[package]\nname = \"App\"\nversion = \"0.1.0\"\n\n[dependencies]\nMac = { path = \"../Mac\" }\n",
            "Main.mw",
            MACROS_APP,
        ),
    ] {
        std::fs::create_dir_all(dir.join(pkg).join("src")).expect("a package directory");
        std::fs::write(dir.join(pkg).join("Meadow.toml"), manifest).expect("a manifest");
        std::fs::write(dir.join(pkg).join("src").join(file), text).expect("a source file");
    }
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .arg("--set")
        .arg(format!("macros={engine}"))
        .arg(dir.join("App").join("src").join("Main.mw"))
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW", meadow())
        // Nothing recorded: what the macros write is what MeadowBoot runs
        // them to find out.
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let text = stdout
        .split_once("\ncut 0\n")
        .map(|(_, rest)| format!("cut 0\n{rest}"))
        .unwrap_or_else(|| {
            panic!(
                "no program:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
    axcut_answer(&text)
}

/// MeadowBoot runs a procedural macro itself -- a function of a package the
/// program depends on -- on its CEK machine, and as a program it compiles
/// and the back end runs on Glade: each answers what the Rust compiler does,
/// a call that waits for a compile-time binding among them.
#[test]
fn a_procedural_macro_is_run_by_meadowboot_on_either_engine() {
    assert_eq!(macros_answer("Cek"), "(42, 6)");
    assert_eq!(macros_answer("Glade"), "(42, 6)");
}

/// The macros every module has: the line a call is on, its argument written
/// back as text, and literals joined into one string -- as
/// `meadow_compiler::expand` answers them.
#[test]
fn the_built_in_macros_answer_in_meadowboot() {
    let dir = meadow_scratch::scratch!("meadowboot-builtin-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"BuiltIn\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    let main = dir.join("src").join("Main.mw");
    std::fs::write(
        &main,
        "def first = line!()\n\ndef result =\n  (first, line!(), stringify!(a + (b), [1, 2]), concat!(\"a\", 1, \"c\"))\n",
    )
    .expect("a source file");
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .arg(&main)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let text = stdout
        .split_once("\ncut 0\n")
        .map(|(_, rest)| format!("cut 0\n{rest}"))
        .unwrap_or_else(|| {
            panic!(
                "no program:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
    assert_eq!(axcut_answer(&text), r#"(1, 4, "a + (b), [1, 2]", "a1c")"#);
}

/// A built-in name of `@cfg` can only be compared with what it could be: a
/// value it never has is a mistake, said where it is written, and not a
/// condition that is quietly never true.
#[test]
fn a_cfg_that_could_never_hold_is_refused_by_meadowboot() {
    let dir = meadow_scratch::scratch!("meadowboot-cfg-never-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Never\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    let main = dir.join("src").join("Main.mw");
    std::fs::write(
        &main,
        "@cfg(os = \"linx\")\ndef only = 1\n\ndef result = 2\n",
    )
    .expect("a source file");
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .arg(&main)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        said.contains("`os` is never `\"linx\"`") && said.contains("not compiled"),
        "{said}"
    );
}

/// A `match` that misses a value is refused where the build is strict -- the
/// release profile, or `--strict` -- saying a value it misses, as the Rust
/// compiler says it; a build that is not strict compiles it. A guard covers
/// nothing, since it may fail, and a `match` that covers everything is not
/// refused, however its patterns are nested.
#[test]
fn a_match_that_misses_a_value_is_refused_where_the_build_is_strict() {
    let strict = ["--set", "strict=true"];
    let missed = [
        (
            "ctor",
            "data T = A | B | C

use T.*

fun f t = match t with | A -> 1 | B -> 2

def result = f C
",
            "Main.mw:5:11: non-exhaustive patterns: `C` is not matched",
        ),
        (
            "nested",
            "fun f m = match m with | Just (Just x) -> x | None -> 0

def result = f None
",
            "non-exhaustive patterns: `Just None` is not matched",
        ),
        (
            "tuple",
            "fun f p = match p with | (True, _) -> 1 | (_, False) -> 2

def result = f (True, True)
",
            "non-exhaustive patterns: `(False, True)` is not matched",
        ),
        (
            "number",
            "fun f n = match n with | 0 -> 1

def result = f 0
",
            "non-exhaustive patterns: `_` is not matched",
        ),
        (
            "guard",
            "fun f m = match m with | Just x if x > 0 -> x | None -> 0

def result = f None
",
            "non-exhaustive patterns: `Just _` is not matched",
        ),
    ];
    for (name, source, why) in missed {
        let said = said_of_with(&format!("strict-{name}"), source, &strict);
        assert!(
            said.contains(why) && said.contains("not compiled"),
            "{name}: {said}"
        );
        let lenient = said_of(&format!("lenient-{name}"), source);
        assert!(
            !lenient.contains("not compiled"),
            "{name}, not strict: {lenient}"
        );
    }
    let covered = said_of_with(
        "strict-covered",
        "fun f m = match m with | Just (Just x) -> x | Just None -> 1 | None -> 0

def result = f None
",
        &strict,
    );
    assert!(!covered.contains("not compiled"), "{covered}");
}

/// `meadowboot test` runs a package's `@test` functions -- the root module's
/// and another's, private ones too -- compiled by MeadowBoot, and says each
/// and what failed as `meadow test` says them; it fails when a test does, and
/// a filter after the package runs only the tests whose names have it.
#[test]
fn a_package_s_tests_are_run_by_meadowboot_as_meadow_test_runs_them() {
    let dir = meadow_scratch::scratch!("meadowboot-tests-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Tp\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        dir.join("src").join("Main.mw"),
        "mod Sums\n\nuse Std.Test (assert)\n\n@test fun addsUp () = assert (1 + 1 == 2) \"sums\"\n\n\
         @test fun isWrong () = assert (1 > 2) \"one is not more than two\"\n\n\
         fun main () = println \"hi\"\n",
    )
    .expect("the root module");
    std::fs::write(
        dir.join("src").join("Sums.mw"),
        "use Std.Test (assert)\n\nfun double x = x * 2\n\n@test fun doubles () = assert (double 4 == 8) \"doubles\"\n",
    )
    .expect("a module");
    let run = |more: &[&str]| {
        let out = plain_command(meadowboot_exe())
            .arg("test")
            .arg(&dir)
            .args(more)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .output()
            .expect("MeadowBoot runs");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let (code, said) = run(&[]);
    for line in [
        "running 3 tests",
        "test addsUp ... ok",
        "test isWrong ... FAILED",
        "test Sums.doubles ... ok",
        "---- isWrong ----\n\"one is not more than two\"",
        "test result: FAILED. 2 passed; 1 failed",
    ] {
        assert!(said.contains(line), "no `{line}` in:\n{said}");
    }
    assert_eq!(code, Some(1), "{said}");
    let (code, said) = run(&["Sums"]);
    assert!(
        said.contains("running 1 test\n") && said.contains("test result: ok. 1 passed; 0 failed"),
        "{said}"
    );
    assert_eq!(code, Some(0), "{said}");
}

/// A test may perform `St s` with no `runSt` around it -- a helper that
/// works on an `StRef` it is handed -- as `meadow test`, which calls each
/// test with `()` and checks nothing of what it performs, lets it. What runs
/// the tests is then generic in `s`, and MeadowBoot took it for a value
/// entry, not a `main`: every test stopped, "with status 0", on Glade and
/// Silo alike. It is run as a `main` is now, by what it is, and its tests
/// say what `meadow test` says of them on both.
#[test]
fn a_test_that_performs_st_runs_as_meadow_test_runs_it() {
    let dir = meadow_scratch::scratch!("meadowboot-test-st-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Ts\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        dir.join("src").join("Main.mw"),
        "use Std.St as St\nuse Std.Test (assert, assertEq)\n\n\
         fun bump (r : StRef s Int) : () ! { St s | e } = St.modifyRef r (\\x -> x + 1)\n\n\
         @test fun bumps () =\n  let r = St.newRef 1 in\n  let u = bump r in\n  \
         assertEq (St.getRef r) 2 \"bumped\"\n\n\
         @test fun isWrong () =\n  let r = St.newRef 0 in\n  \
         assertEq (St.getRef r) 1 \"zero is not one\"\n\n\
         @test fun plain () = assert (1 + 1 == 2) \"sums\"\n\n\
         fun main () = println \"hi\"\n",
    )
    .expect("the root module");
    let path = dir.as_os_str();
    let ((rust_code, rust), (boot_code, boot)) = both_say(&["test".as_ref(), path]);
    for line in [
        "running 3 tests",
        "test bumps ... ok",
        "test isWrong ... FAILED",
        "test plain ... ok",
        "test result: FAILED. 2 passed; 1 failed",
    ] {
        assert!(rust.contains(line), "no `{line}` in `meadow test`:\n{rust}");
    }
    assert_eq!(
        (rust_code, test_report(&rust)),
        (boot_code, test_report(&boot)),
        "on Glade"
    );
    let silo = plain_command(meadowboot_exe())
        .args(["test".as_ref(), "--runtime".as_ref(), "silo".as_ref(), path])
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW_HOST", meadow_host())
        .env_remove("MEADOW")
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let said = String::from_utf8_lossy(&silo.stdout).into_owned();
    assert_eq!(
        (rust_code, test_report(&rust)),
        (silo.status.code(), test_report(&said)),
        "on Silo:\n{said}{}",
        String::from_utf8_lossy(&silo.stderr)
    );
}

/// A build of a package while its tests run leaves the program they run
/// alone. The tests' program was linked where `build` and `run` link the
/// package's `main`, and each test is a run of its own that reads it again:
/// a build finishing while they ran -- the language server's, after a file
/// changed -- linked `main` there, and every test after that ran the
/// package's `main`, told where to write how it went, and failed. The test
/// had said `Fresh link`, as nothing it was built from had changed, and the
/// next one linked again only because the build had been the last to say
/// what was linked. Each test here waits for the build to finish before it
/// answers; then the tests and the build each say `Fresh link` of their own
/// link, and `Linked` once a test's file changes.
#[test]
fn a_build_while_the_tests_run_leaves_their_program_alone() {
    let dir = meadow_scratch::scratch!("meadowboot-test-tree-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Tw\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    let marker = |name: &str| dir.join(name).to_string_lossy().replace('\\', "/");
    let (go, started) = (marker("go"), marker("started"));
    std::fs::write(
        dir.join("src").join("Main.mw"),
        format!(
            "mod Sums\n\nuse Std.Test (assert)\nuse Std.Time (sleep)\n\n\
             fun waited (n : Int) =\n  if exists \"{go}\" then True\n  \
             else if n == 0 then False\n  else (let u = sleep 50 in waited (n - 1))\n\n\
             @test fun waits () =\n  let u = writeString (\"{started}\", \"\") in\n  \
             assert (waited 6000) \"the build finished\"\n\n\
             @test fun addsUp () = assert (waited 6000 and 1 + 1 == 2) \"sums\"\n\n\
             fun main () = println \"the package's own main\"\n"
        ),
    )
    .expect("the root module");
    let sums = "use Std.Test (assert)\n\nfun double x = x * 2\n\n\
                @test fun doubles () = assert (double 4 == 8) \"doubles\"\n";
    std::fs::write(dir.join("src").join("Sums.mw"), sums).expect("a module");
    let boot = |args: &[&str]| {
        let mut c = plain_command(meadowboot_exe());
        c.args(args)
            .arg(&dir)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        c
    };
    let said = |c: &mut Command| {
        let out = c.output().expect("MeadowBoot runs");
        (
            out.status.code(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    };
    let linked = |said: &str| said.lines().any(|l| l.trim_start().starts_with("Linked "));
    // The tests, once, answering at once.
    std::fs::write(&go, "").expect("the go-ahead");
    let (code, out) = said(&mut boot(&["test"]));
    assert!(
        code == Some(0) && linked(&out) && out.contains("3 passed"),
        "{out}"
    );
    // Again, nothing changed, each test waiting while the package is built.
    std::fs::remove_file(&go).expect("the go-ahead taken back");
    std::fs::remove_file(&started).expect("the first run's start forgotten");
    let tests = boot(&["test", "--test-threads", "1"])
        .spawn()
        .expect("MeadowBoot runs");
    let since = std::time::Instant::now();
    while !Path::new(&started).exists() {
        assert!(
            since.elapsed() < std::time::Duration::from_secs(300),
            "no test started"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (code, out) = said(&mut boot(&["build"]));
    assert!(code == Some(0) && linked(&out), "{out}");
    std::fs::write(&go, "").expect("the go-ahead");
    let out = tests.wait_with_output().expect("the tests ran");
    let ran = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success()
            && ran.contains("Fresh link")
            && ran.contains("test result: ok. 3 passed; 0 failed"),
        "{ran}"
    );
    // Each is fresh by its own link: the build linked over no test's program.
    let (code, out) = said(&mut boot(&["test"]));
    assert!(
        code == Some(0) && out.contains("Fresh link") && !linked(&out) && out.contains("3 passed"),
        "{out}"
    );
    let (code, out) = said(&mut boot(&["build"]));
    assert!(
        code == Some(0) && out.contains("Fresh link") && !linked(&out),
        "{out}"
    );
    // A test file changed is linked again, for the tests and for the build.
    std::fs::write(
        dir.join("src").join("Sums.mw"),
        format!("{sums}\n@test fun halves () = assert (double 4 / 2 == 4) \"halves\"\n"),
    )
    .expect("the module changed");
    let (code, out) = said(&mut boot(&["test"]));
    assert!(
        code == Some(0) && linked(&out) && out.contains("4 passed"),
        "{out}"
    );
    let (code, out) = said(&mut boot(&["build"]));
    assert!(code == Some(0) && linked(&out), "{out}");
}

/// What `meadow test` says, from `running N tests` on, set out so that two
/// runs can be compared whatever order their tests finished in: the line
/// saying how many, each test's line sorted, each failure -- its message and
/// what it wrote -- sorted, and the result. Tests run side by side are said
/// as they finish, and failures are listed as the tests are declared, which
/// two compilers may order differently across modules.
fn test_report(out: &str) -> String {
    let from = out.find("running ").map_or(out, |i| &out[i..]);
    let mut lines = from.lines();
    let head = lines.next().unwrap_or_default().to_string();
    let rest: Vec<&str> = lines.collect();
    let mut tests: Vec<&str> = rest
        .iter()
        .copied()
        .filter(|l| l.starts_with("test ") && l.contains(" ... "))
        .collect();
    tests.sort_unstable();
    let failures = from
        .split_once("\nfailures:\n")
        .map(|(_, f)| f.rsplit_once("\ntest result:").map_or(f, |(f, _)| f))
        .unwrap_or_default();
    let mut blocks: Vec<String> = Vec::new();
    for line in failures.lines() {
        if line.starts_with("---- ") && !line.ends_with(" output ----") {
            blocks.push(String::new());
        }
        if let Some(b) = blocks.last_mut() {
            b.push_str(line);
            b.push('\n');
        }
    }
    let mut blocks: Vec<String> = blocks.iter().map(|b| b.trim_end().to_string()).collect();
    blocks.sort_unstable();
    let result = from
        .lines()
        .rfind(|l| l.starts_with("test result:"))
        .unwrap_or_default();
    format!(
        "{head}\n{}\n\n{}\n\n{result}\n",
        tests.join("\n"),
        blocks.join("\n\n")
    )
}

/// A package with tests of every kind `meadow test` reports: passing and
/// failing, in the root module and in another, one that prints, one that
/// prints and fails, one stopped by a runtime error, and some that print in
/// between work, so that run side by side they overlap.
fn tested_package(name: &str) -> meadow_scratch::Scratch {
    let dir = meadow_scratch::scratch!("meadowboot-{name}-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Tq\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    let mut main = String::from(
        "mod Sums\n\nuse Std.Test (assert, assertEq)\n\n\
         fun fib (n : Int) : Int = if n < 2 then n else fib (n - 1) + fib (n - 2)\n\n\
         fun say (k : Int) = let u = println (\"line from \" ++ show k) in fib 15\n\n\
         @test fun addsUp () = assert (1 + 1 == 2) \"sums\"\n\n\
         @test fun isWrong () = let u = println \"about to fail\" in assert (1 > 2) \"one is not more than two\"\n\n\
         @test fun divides () = let z = 0 in assert (10 / z == 1) \"divides\"\n\n",
    );
    for k in 0..6 {
        let want = if k % 3 == 2 { 0 } else { 610 };
        main.push_str(&format!(
            "@test fun t{k} () = let u = say {k} in let v = say {k} in assertEq (say {k}) {want} \"t{k}\"\n\n"
        ));
    }
    main.push_str("fun main () = println \"hi\"\n");
    std::fs::write(dir.join("src").join("Main.mw"), main).expect("the root module");
    std::fs::write(
        dir.join("src").join("Sums.mw"),
        "use Std.Test (assert)\n\nfun double x = x * 2\n\n\
         @test fun doubles () = assert (double 4 == 8) \"doubles\"\n\n\
         @test fun halves () = assert (double 4 == 2) \"halves\"\n",
    )
    .expect("a module");
    dir
}

/// `args` run by the Rust `meadow`, and by MeadowBoot with the Rust `meadow`
/// in its own process as its back end: each one's status and standard output.
fn both_say(args: &[&std::ffi::OsStr]) -> ((Option<i32>, String), (Option<i32>, String)) {
    let rust = plain_command(meadow())
        .args(args)
        .output()
        .expect("meadow runs");
    let boot = plain_command(meadowboot_exe())
        .args(args)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW_HOST", meadow_host())
        .env_remove("MEADOW")
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let said = |o: &std::process::Output| {
        (
            o.status.code(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                if o.stdout.is_empty() {
                    String::from_utf8_lossy(&o.stderr).into_owned()
                } else {
                    String::new()
                }
            ),
        )
    };
    (said(&rust), said(&boot))
}

/// `meadowboot test` says of a package what `meadow test` says, flag for
/// flag: which tests passed, each failure with its message and -- unless
/// `--no-capture` let it through as it came -- what the test printed, a
/// runtime error as the test's failure and not the run's, a filter and
/// `--exact`, any number of `--test-threads`, and `--cek`, which MeadowBoot
/// runs on its own CEK machine. With one thread and nothing kept, what each
/// test prints comes before the line saying how it went, in the order the
/// tests are declared: compared as it is.
#[test]
fn meadowboot_test_says_what_meadow_test_says() {
    let dir = tested_package("test-flags");
    let path = dir.as_os_str();
    let runs: &[&[&str]] = &[
        &[],
        &["--test-threads", "1"],
        &["--test-threads", "4"],
        &["--cek"],
        &["t"],
        &["t1", "--exact"],
        &["Sums.halves", "--exact"],
        &["nothing-has-this"],
    ];
    let mut wrong = Vec::new();
    for more in runs {
        let mut args: Vec<&std::ffi::OsStr> = vec!["test".as_ref(), path];
        args.extend(more.iter().map(|a| std::ffi::OsStr::new(a)));
        let ((rust_code, rust), (boot_code, boot)) = both_say(&args);
        if rust_code != boot_code || test_report(&rust) != test_report(&boot) {
            wrong.push(format!(
                "`test {}`: meadow ({rust_code:?}) said\n{}\nMeadowBoot ({boot_code:?}) said\n{}",
                more.join(" "),
                test_report(&rust),
                test_report(&boot)
            ));
        }
    }
    // One module, so the order the tests are declared in is one order.
    std::fs::write(dir.join("src").join("Sums.mw"), "fun double x = x * 2\n").expect("a module");
    let args: Vec<&std::ffi::OsStr> = ["test", "--no-capture", "--test-threads", "1"]
        .iter()
        .map(|a| std::ffi::OsStr::new(a))
        .chain([path])
        .collect();
    let ((rust_code, rust), (boot_code, boot)) = both_say(&args);
    let from = |s: &str| {
        s.find("running ")
            .map_or(String::new(), |i| s[i..].to_string())
    };
    if rust_code != boot_code || from(&rust) != from(&boot) {
        wrong.push(format!(
            "`test --no-capture --test-threads 1`: meadow ({rust_code:?}) said\n{}\nMeadowBoot ({boot_code:?}) said\n{}",
            from(&rust),
            from(&boot)
        ));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// `meadowboot test --std` runs the standard library's own tests, compiled by
/// MeadowBoot, and they say what `meadow test --std` says of them; and with a
/// package, its tests beside them.
#[test]
fn meadowboot_runs_the_standard_library_s_tests() {
    let dir = tested_package("test-std");
    let elsewhere = meadow_scratch::scratch!("meadowboot-test-std-cwd-{}", std::process::id());
    std::fs::create_dir_all(&elsewhere).expect("a directory that is no package");
    let alone = |exe: PathBuf, boot: bool| {
        let mut c = plain_command(exe);
        c.args(["test", "--std"]).current_dir(&elsewhere);
        if boot {
            c.env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
                .env("MEADOW_HOST", meadow_host())
                .env_remove("MEADOW")
                .env_remove("MEADOWBOOT_EXPANSIONS");
        }
        let o = c.output().expect("it runs");
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
        )
    };
    let (rust_code, rust) = alone(meadow(), false);
    let (boot_code, boot) = alone(meadowboot_exe(), true);
    assert!(
        rust.contains("test result: ok."),
        "the Rust `meadow test --std`:\n{rust}"
    );
    assert_eq!(
        (rust_code, test_report(&rust)),
        (boot_code, test_report(&boot)),
        "the standard library's tests"
    );

    let ((rust_code, rust), (boot_code, boot)) =
        both_say(&["test".as_ref(), "--std".as_ref(), dir.as_os_str()]);
    assert!(rust.contains("test Sums.doubles ... ok"), "{rust}");
    assert_eq!(
        (rust_code, test_report(&rust)),
        (boot_code, test_report(&boot)),
        "a package's tests and the standard library's"
    );
}

/// `meadowboot __precompile-std` of the standard library at `library`, into
/// `out`.
fn precompile_std(library: &Path, out: &Path) {
    let made = plain_command(meadowboot_exe())
        .arg("__precompile-std")
        .arg(out)
        .env("MEADOWBOOT_STD", library)
        .env("MEADOW_HOST", meadow_host())
        .env_remove("MEADOW")
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    assert!(
        made.status.success() && out.is_file(),
        "{}{}",
        String::from_utf8_lossy(&made.stdout),
        String::from_utf8_lossy(&made.stderr)
    );
}

/// Where a build finds the standard library precompiled.
#[derive(Clone, Copy)]
enum Precompiled<'a> {
    /// Nowhere: it compiles the library.
    None,
    /// Where `MEADOWBOOT_PRECOMPILED_STD` says.
    At(&'a Path),
    /// As a release lays it out: `Std.mwstd` beside the library's sources.
    Beside,
}

/// A package at `dir` whose program sums with the standard library: the
/// same package wherever it is, named `Summed`.
fn summed_package(dir: &Path) {
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Summed\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        dir.join("src").join("Main.mw"),
        "use Std.Collections.Vector as V\n\nfun main () = println (V.foldl (\\a x -> a + x) 0 [1, 2, 3])\n",
    )
    .expect("the root module");
}

/// `meadowboot run` of the package at `dir`, with `args`, the standard
/// library's sources at `library` and its precompiled self where `precompiled`
/// says: from nothing, its `target/` gone first.
fn summed_run(dir: &Path, library: &Path, precompiled: Precompiled, args: &[&str]) {
    let _ = std::fs::remove_dir_all(dir.join("target"));
    let mut c = plain_command(meadowboot_exe());
    c.arg("run")
        .args(args)
        .arg(dir)
        .env("MEADOWBOOT_STD", library)
        .env("MEADOW_HOST", meadow_host())
        .env_remove("MEADOW")
        .env_remove("MEADOWBOOT_EXPANSIONS");
    match precompiled {
        Precompiled::None => c.env("MEADOWBOOT_PRECOMPILED_STD", dir.join("none.mwstd")),
        Precompiled::At(p) => c.env("MEADOWBOOT_PRECOMPILED_STD", p),
        Precompiled::Beside => c.env_remove("MEADOWBOOT_PRECOMPILED_STD"),
    };
    let o = c.output().expect("MeadowBoot runs");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(o.status.success(), "{said}");
    assert!(said.ends_with("6\n"), "{said}");
}

/// The standard library's unit in the build of `dir` as `profile`: the one
/// that wrote `Std.cut`, whatever the build named it by.
fn std_unit(dir: &Path, profile: &str) -> PathBuf {
    let units = dir.join("target").join(profile).join("units");
    std::fs::read_dir(&units)
        .expect("the build's units")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("Std.cut").is_file())
        .expect("the standard library's unit")
}

/// What the build of `dir` as `profile` linked.
fn summed_linked(dir: &Path, profile: &str) -> String {
    std::fs::read_to_string(
        dir.join("target")
            .join(profile)
            .join("link")
            .join("program.cut"),
    )
    .expect("the program linked")
}

/// `meadowboot __precompile-std` writes the standard library compiled, and a
/// build that finds it compiles none of the library and links what a build
/// that compiled it links; one that finds it made for other options compiles
/// the library itself.
#[test]
fn a_build_takes_the_standard_library_meadowboot_precompiled() {
    let scratch = meadow_scratch::scratch!("meadowboot-precompile-{}", std::process::id());
    let library = repo().join("lib").join("Std");
    let out = scratch.join("Std.mwstd");
    precompile_std(&library, &out);
    // Run on the JIT as `release` too: an executable needs a runtime library
    // to link, which is not what is tested here.
    for (profile, args) in [("debug", &[][..]), ("release", &["--release", "--jit"][..])] {
        // One package, built with the library compiled and then with it
        // taken: the same program, to the byte -- a debug build's `source`s,
        // which say where each file of the program is, the library's too.
        let dir = scratch.join(format!("Summed{profile}"));
        summed_package(&dir);
        summed_run(&dir, &library, Precompiled::None, args);
        let unit = std_unit(&dir, profile);
        assert!(
            unit.join("Std.key").exists(),
            "the library was taken as `{profile}`, where there was none to take"
        );
        let object = |name: &str| std::fs::read_to_string(unit.join(name)).expect("its object");
        let (fresh, fresh_index, fresh_linked) = (
            object("Std.cut"),
            object("Std.idx"),
            summed_linked(&dir, profile),
        );
        summed_run(&dir, &library, Precompiled::At(&out), args);
        // Taken, the library's unit has no record of having been compiled:
        // the compile writes what it was compiled as, and taking it writes
        // nothing but what was precompiled.
        assert!(
            !unit.join("Std.key").exists(),
            "the library was compiled as `{profile}`, not taken"
        );
        assert_eq!(
            (fresh, fresh_index),
            (object("Std.cut"), object("Std.idx")),
            "the library compiled, and taken precompiled, as `{profile}`"
        );
        assert_eq!(
            fresh_linked,
            summed_linked(&dir, profile),
            "the program linked with the library compiled, and taken precompiled, as `{profile}`"
        );
    }
    // For options it holds no compile for, the library is compiled.
    let other = scratch.join("Other");
    summed_package(&other);
    summed_run(&other, &library, Precompiled::At(&out), &["-O", "0"]);
    assert!(
        std_unit(&other, "debug").join("Std.key").exists(),
        "the library was taken for `-O 0`, which it holds no compile for"
    );
    // Made by another compiler, though one of the same size, the library is
    // compiled: the file names its compiler by its size and a hash of it
    // (`T<n>:<size>-<hash>`, after the layout), whose last digit is changed.
    let mut theirs = std::fs::read(&out).expect("the precompiled library");
    let after = |from: usize, what: &[u8]| {
        from + theirs[from..]
            .windows(what.len())
            .position(|w| w == what)
            .expect("the file's header")
    };
    let text = after(after(0, b"meadowboot-std"), b";T") + 2;
    let colon = after(text, b":");
    let n: usize = std::str::from_utf8(&theirs[text..colon])
        .ok()
        .and_then(|n| n.parse().ok())
        .expect("the compiler's length");
    let last = colon + n;
    theirs[last] = if theirs[last] == b'1' { b'2' } else { b'1' };
    let theirs_at = scratch.join("Theirs.mwstd");
    std::fs::write(&theirs_at, &theirs).expect("another compiler's library");
    let another = scratch.join("Another");
    summed_package(&another);
    summed_run(&another, &library, Precompiled::At(&theirs_at), &[]);
    assert!(
        std_unit(&another, "debug").join("Std.key").exists(),
        "the library another compiler of the same size made was taken"
    );
}

/// The standard library precompiled in one place and used from another -- a
/// release's `lib/Std` and `lib/Std.mwstd`, made on the machine that built
/// the release and unpacked wherever its user puts it -- is taken there, and
/// says that each of the library's files is where it is now: what a debugger
/// stepping into the library opens.
#[test]
fn a_precompiled_standard_library_moved_says_where_its_files_are_now() {
    let scratch = meadow_scratch::scratch!("meadowboot-precompile-moved-{}", std::process::id());
    // The library as a release lays it out, precompiled where it was made.
    let made = scratch.join("Made");
    copy_tree(
        &repo().join("lib").join("Std"),
        &made.join("lib").join("Std"),
    );
    precompile_std(
        &made.join("lib").join("Std"),
        &made.join("lib").join("Std.mwstd"),
    );
    // Then moved: nothing is where it was made any more.
    let unpacked = scratch.join("Unpacked");
    std::fs::rename(&made, &unpacked).expect("the release moved");
    let library = unpacked.join("lib").join("Std");

    let dir = scratch.join("Summed");
    summed_package(&dir);
    summed_run(&dir, &library, Precompiled::Beside, &[]);
    assert!(
        !std_unit(&dir, "debug").join("Std.key").exists(),
        "the library beside its sources was not taken"
    );
    let linked = summed_linked(&dir, "debug");
    let root = std::fs::canonicalize(&library).expect("the library's directory");
    let files: Vec<&str> = linked
        .lines()
        .filter(|l| l.starts_with("source meadow:Std/"))
        .filter_map(|l| l.split_once(" = \"").map(|(_, p)| p.trim_end_matches('"')))
        .collect();
    assert!(
        !files.is_empty(),
        "a debug build says where the library's files are:\n{linked}"
    );
    for f in &files {
        let at = std::fs::canonicalize(f).unwrap_or_else(|e| panic!("{f}: {e}"));
        assert!(at.starts_with(&root), "{f} is not in {}", library.display());
    }
    // And the program is the one a build that compiled the library there
    // links.
    summed_run(&dir, &library, Precompiled::None, &[]);
    assert_eq!(
        linked,
        summed_linked(&dir, "debug"),
        "the program linked with the library moved, and compiled where it is"
    );
}

/// The files under `from`, copied to `to`, but for what a build left there.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("a directory to copy into");
    for e in std::fs::read_dir(from)
        .expect("a directory to copy")
        .flatten()
    {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            if e.file_name() != "target" {
                copy_tree(&src, &dst);
            }
        } else {
            std::fs::copy(&src, &dst).expect("a file copied");
        }
    }
}

/// `meadowboot dis` is MeadowBoot's build listed by the back end: the
/// bytecode Glade runs, in the form `meadow dis` writes it, and with `--asm`
/// the machine code.
#[test]
fn meadowboot_disassembles_what_it_builds() {
    let dir = tested_package("dis");
    let ((rust_code, rust), (boot_code, boot)) = both_say(&["dis".as_ref(), dir.as_os_str()]);
    assert_eq!(rust_code, Some(0), "{rust}");
    assert_eq!(boot_code, Some(0), "{boot}");
    // The first line of a listing says what it is the same way, whatever
    // compiler made the bytecode.
    let first = |s: &str| {
        s.lines()
            .find(|l| !l.starts_with("   ") && !l.starts_with("meadow:"))
            .unwrap_or_default()
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(
        first(&rust),
        first(&boot),
        "meadow:\n{rust}\nMeadowBoot:\n{boot}"
    );
    let ((_, rust), (boot_code, boot)) =
        both_say(&["dis".as_ref(), "--asm".as_ref(), dir.as_os_str()]);
    assert_eq!(boot_code, Some(0), "{boot}");
    assert_eq!(
        first(&rust),
        first(&boot),
        "meadow:\n{rust}\nMeadowBoot:\n{boot}"
    );
}

/// `meadow-host`, the Rust `meadow` as a library, built beside the `meadow`
/// this test runs -- or the one `MEADOWBOOT_HOST` names.
fn meadow_host() -> PathBuf {
    if let Some(given) = std::env::var_os("MEADOWBOOT_HOST") {
        return PathBuf::from(given);
    }
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let dir = meadow().parent().expect("meadow's directory").to_path_buf();
            let mut c = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
            c.args(["build", "-q", "-p", "meadow-host", "--manifest-path"])
                .arg(repo().join("buildtools").join("Cargo.toml"));
            if dir.file_name().is_some_and(|n| n == "release") {
                c.arg("--release");
            }
            let out = c.output().expect("cargo runs");
            assert!(
                out.status.success(),
                "meadow-host did not build:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            dir.join(format!(
                "{}meadow_host{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ))
        })
        .clone()
}

/// MeadowBoot with the Rust `meadow` loaded into its own process rather than
/// run as a program: `MEADOW_HOST` names the library and nothing names a
/// `meadow` to run. A package is built and run -- its output and its exit
/// status MeadowBoot's -- and commands MeadowBoot does not have, `fmt` and
/// `fmt --check`, are answered by the library: a file set out badly is said
/// to be, is set out, and then is not.
#[test]
fn meadowboot_calls_the_back_end_in_its_own_process() {
    let dir = meadow_scratch::scratch!("meadowboot-host-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Hosted\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        dir.join("src").join("Main.mw"),
        "use Std.Process (exit)\n\nfun main () =\n  let u = println \"from the program\" in\n  exit 3\n",
    )
    .expect("the root module");
    let host = meadow_host();
    let run = |args: &[&std::ffi::OsStr]| {
        let out = plain_command(meadowboot_exe())
            .args(args)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW_HOST", &host)
            .env_remove("MEADOW")
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .output()
            .expect("MeadowBoot runs");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (code, out, err) = run(&["run".as_ref(), "--offline".as_ref(), dir.as_os_str()]);
    // After what the build says it compiled, which is on standard output.
    assert!(out.ends_with("\nfrom the program\n"), "{out}{err}");
    assert_eq!(code, Some(3), "{out}{err}");

    let main = dir.join("src").join("Main.mw");
    std::fs::write(&main, "fun main ()   =   println \"x\"\n").expect("a file set out badly");
    let check = || run(&["fmt".as_ref(), "--check".as_ref(), main.as_os_str()]);
    let (code, out, err) = check();
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(format!("{out}{err}").contains("Main.mw"), "{out}{err}");
    let (code, out, err) = run(&["fmt".as_ref(), main.as_os_str()]);
    assert_eq!(code, Some(0), "{out}{err}");
    let set_out = std::fs::read_to_string(&main).unwrap_or_default();
    let (code, out, err) = check();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(set_out, "fun main () = println \"x\"\n");
    assert_eq!(code, Some(0), "{out}{err}");
}

/// `args` run by the Rust `meadow` and by MeadowBoot, as [`both_say`] runs
/// them: each one's status, standard output and standard error.
fn both_said(args: &[&std::ffi::OsStr]) -> [(Option<i32>, String, String); 2] {
    let rust = plain_command(meadow())
        .args(args)
        .output()
        .expect("meadow runs");
    let boot = plain_command(meadowboot_exe())
        .args(args)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW_HOST", meadow_host())
        .env_remove("MEADOW")
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    [rust, boot].map(|o| {
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    })
}

/// A library -- a package with a `src/Lib.mw` and no `main`, exporting
/// nothing to C -- built from nothing by MeadowBoot as `meadow` builds it:
/// compiled and checked, and nothing more, with no program linked and no
/// error, built again the same way, and with nothing to run. MeadowBoot
/// handed the back end a `program.cut` its link never wrote, and failed with
/// a path that was not there. What the library's tests link is a program,
/// and a build of the library after them leaves it alone.
#[test]
fn a_library_with_no_main_is_built_by_meadowboot_as_meadow_builds_it() {
    let dir = meadow_scratch::scratch!("meadowboot-lib-build-{}", std::process::id());
    let lib = dir.join("Shelf");
    std::fs::create_dir_all(lib.join("src")).expect("a package directory");
    std::fs::write(
        lib.join("Meadow.toml"),
        "[package]\nname = \"Shelf\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        lib.join("src").join("Lib.mw"),
        "fun twice (x : Int) : Int = x * 2\n",
    )
    .expect("the library's module");
    let program = |root: &Path| root.join("target/debug/link/program.cut");
    let offline: &std::ffi::OsStr = "--offline".as_ref();
    for round in ["fresh", "again"] {
        let [(rust_code, _, rust_err), (boot_code, boot_out, boot_err)] =
            both_said(&["build".as_ref(), offline, lib.as_os_str()]);
        assert_eq!(rust_code, Some(0), "{round}: meadow:\n{rust_err}");
        assert_eq!(
            boot_code,
            Some(0),
            "{round}: MeadowBoot:\n{boot_out}{boot_err}"
        );
        assert!(
            !boot_err.contains("error") && !boot_err.contains("meadowboot:"),
            "{round}: MeadowBoot:\n{boot_out}{boot_err}"
        );
        assert!(
            !program(&lib).exists(),
            "{round}: a library links no program"
        );
    }
    let [(rust_code, _, rust_err), (boot_code, boot_out, boot_err)] =
        both_said(&["run".as_ref(), offline, lib.as_os_str()]);
    assert_eq!(rust_code, Some(1), "meadow:\n{rust_err}");
    assert_eq!(boot_code, Some(1), "MeadowBoot:\n{boot_out}{boot_err}");
    assert!(
        rust_err.ends_with("program has no entry point\n"),
        "meadow:\n{rust_err}"
    );
    assert!(
        boot_err.ends_with("program has no entry point\n"),
        "MeadowBoot:\n{boot_out}{boot_err}"
    );

    // What the library's tests linked -- a program, entered at what runs
    // them, in the tests' own tree -- is left in place by a build of the
    // library after them, which may be running beside them.
    let tested = lib.join("target/test/link/program.cut");
    let [(rust_code, _, rust_err), (code, out, err)] =
        both_said(&["test".as_ref(), offline, lib.as_os_str()]);
    assert_eq!(rust_code, Some(0), "meadow:\n{rust_err}");
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(tested.exists(), "the tests link a program");
    let [_, (code, out, err)] = both_said(&["build".as_ref(), offline, lib.as_os_str()]);
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(tested.exists(), "a build leaves what the tests linked");
    assert!(
        !program(&lib).exists(),
        "a build of the library after its tests links no program"
    );
}

/// What a build of a program package makes, as MeadowBoot and the Rust
/// `meadow` each build it -- on Glade's JIT, ahead of time on Glade, and on
/// Silo, debug and release -- is in the same place under the same name: the
/// image at `target/<profile>/bytecode/<Package>.mbc`, and the executable at
/// `target/<profile>/native/` (Silo's under `native/silo/`), named for the
/// package, as each says it is, and it runs. MeadowBoot's went under its
/// link's own directory, `target/<profile>/link/target/release/...`, named
/// `program`.
#[test]
fn a_program_meadowboot_builds_is_where_meadow_puts_it() {
    let dir = meadow_scratch::scratch!("meadowboot-placed-{}", std::process::id());
    // One copy of the package for each compiler, so that neither finds what
    // the other made.
    let package = |at: &Path| {
        std::fs::create_dir_all(at.join("src")).expect("a package directory");
        std::fs::write(
            at.join("Meadow.toml"),
            "[package]\nname = \"Placed\"\nversion = \"0.1.0\"\n",
        )
        .expect("a manifest");
        std::fs::write(
            at.join("src").join("Main.mw"),
            "fun main () = println \"placed\"\n",
        )
        .expect("the root module");
        std::fs::canonicalize(at).expect("the package")
    };
    let ours = package(&dir.join("Boot"));
    let theirs = package(&dir.join("Rust"));
    let exe = format!("Placed{}", std::env::consts::EXE_SUFFIX);
    let modes: [(&[&str], &str, Option<&str>); 4] = [
        (&[], "debug", None),
        (&["--release"], "release", Some("native")),
        (&["--runtime", "silo"], "debug", Some("native/silo")),
        (
            &["--release", "--runtime", "silo"],
            "release",
            Some("native/silo"),
        ),
    ];
    for (flags, profile, native) in modes {
        let run = |boot: bool, root: &Path| {
            let _ = std::fs::remove_dir_all(root.join("target"));
            let mut c = plain_command(if boot { meadowboot_exe() } else { meadow() });
            c.arg("build").arg("--offline").args(flags).arg(root);
            if boot {
                c.env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
                    .env("MEADOW_HOST", meadow_host())
                    .env_remove("MEADOW")
                    .env_remove("MEADOWBOOT_EXPANSIONS");
            }
            let o = c.output().expect("a compiler runs");
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            assert!(o.status.success(), "{flags:?}:\n{said}");
            said
        };
        let rust = run(false, &theirs);
        let boot = run(true, &ours);
        let image = |root: &Path| {
            root.join("target")
                .join(profile)
                .join("bytecode")
                .join("Placed.mbc")
        };
        assert!(image(&theirs).is_file(), "{flags:?}: meadow:\n{rust}");
        assert!(image(&ours).is_file(), "{flags:?}: MeadowBoot:\n{boot}");
        assert!(
            !ours
                .join("target")
                .join(profile)
                .join("link")
                .join("target")
                .join("release")
                .join("native")
                .exists(),
            "{flags:?}: MeadowBoot built under its link:\n{boot}"
        );
        // Where each says the executable is, under its package.
        let said_at = |said: &str, root: &Path| {
            said.lines()
                .find_map(|l| l.trim_start().strip_prefix("Executable "))
                .map(|at| {
                    let at = std::fs::canonicalize(at.trim()).unwrap_or_else(|_| PathBuf::from(at));
                    at.strip_prefix(root)
                        .unwrap_or(&at)
                        .to_string_lossy()
                        .replace('\\', "/")
                })
        };
        let Some(native) = native else {
            assert_eq!(said_at(&rust, &theirs), None, "{rust}");
            assert_eq!(said_at(&boot, &ours), None, "{boot}");
            continue;
        };
        let want = format!("target/{profile}/{native}/{exe}");
        assert_eq!(said_at(&rust, &theirs).as_deref(), Some(&*want), "{rust}");
        assert_eq!(said_at(&boot, &ours).as_deref(), Some(&*want), "{boot}");
        assert!(
            !boot.lines().any(|l| l.trim_start().starts_with("Built ")),
            "{flags:?}: MeadowBoot said what its link built:\n{boot}"
        );
        let ran = Command::new(ours.join(&want))
            .output()
            .expect("the executable runs");
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout),
            "placed\n",
            "{flags:?}"
        );
    }
}

/// A constructor written through the module a `use … as` names, as MeadowBoot
/// builds it: `A.App` where one of the module's types has that constructor,
/// and `A.Term.Var` where two do -- in a pattern and in an expression -- with
/// the answer the Rust compiler gives.
#[test]
fn a_constructor_is_written_through_the_module_an_alias_names() {
    let root = meadow_scratch::scratch!("meadowboot-ctor-alias-{}", std::process::id());
    std::fs::create_dir_all(root.join("src")).expect("a package directory");
    std::fs::write(
        root.join("Meadow.toml"),
        "[package]\nname = \"Alias\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        root.join("src").join("Ast.mw"),
        "@pub data Term = Var Int | App Term Term\n\n@pub data Ty = Var Int\n",
    )
    .expect("the module");
    std::fs::write(
        root.join("src").join("Main.mw"),
        "mod Ast\n\nuse Alias.Ast as A\n\n\
         fun size (t : A.Term) : Int = match t with | A.Term.Var _ -> 1 | A.App f x -> size f + size x\n\n\
         fun ty (t : A.Ty) : Int = match t with | A.Ty.Var n -> n\n\n\
         fun main () = println (show (size (A.App (A.Term.Var 1) (A.Term.Var 2)) + ty (A.Ty.Var 40)))\n",
    )
    .expect("the root module");
    let run = |exe: &Path| {
        let out = plain_command(exe)
            .args(["run", "--offline"])
            .arg(&root)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .output()
            .expect("it runs");
        (
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    let (theirs, why) = run(&meadow());
    assert!(theirs.contains("42"), "{theirs}{why}");
    let _ = std::fs::remove_dir_all(root.join("target"));
    let (ours, why) = run(&meadowboot_exe());
    let _ = std::fs::remove_dir_all(&root);
    assert!(ours.contains("42"), "{ours}{why}");
}

/// `Std.Random.secureBytes` compiled by MeadowBoot: `Entropy` is one of the
/// effects it binds to the runtime's operations, so Glade -- its JIT and its
/// executable -- and Silo each answer it from the operating system, no seed
/// makes it repeat, two runs never agree, and a negative count stops the
/// program.
#[test]
fn meadowboot_compiles_secure_bytes_for_each_runtime() {
    let root = meadow_scratch::scratch!("meadowboot-secure-{}", std::process::id());
    let package = |name: &str, main: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).expect("a package directory");
        std::fs::write(
            dir.join("Meadow.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        )
        .expect("a manifest");
        std::fs::write(dir.join("src").join("Main.mw"), main).expect("the root module");
        dir
    };
    let draws = package(
        "Draws",
        "use Std.Random (secureBytes, secureToken, withSeed)\n\n\
         fun main () =\n  \
         let same = withSeed 42 (\\u -> secureToken 16) == withSeed 42 (\\u -> secureToken 16) in\n  \
         let u = println \"${arrayLen (secureBytes 16)} ${arrayLen (secureBytes 0)} ${arrayLen (secureBytes 1048576)} ${same}\" in\n  \
         println (secureToken 32)\n",
    );
    let negative = package(
        "Negative",
        "use Std.Random (secureBytes)\n\n\
         fun main () =\n  \
         let u = println \"before\" in\n  \
         let b = secureBytes (0 - 1) in\n  \
         println \"after ${arrayLen b}\"\n",
    );
    let run = |dir: &Path, flags: &[&str]| {
        plain_command(meadowboot_exe())
            .args(flags)
            .arg(dir)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .output()
            .expect("it runs")
    };
    for flags in [
        &["run", "--offline"][..],
        &["run", "--offline", "--release"],
        &["run", "--offline", "--runtime", "silo"],
    ] {
        let mut tokens = Vec::new();
        for _ in 0..2 {
            let out = run(&draws, flags);
            let said = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(
                out.status.success(),
                "{flags:?}: {said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            // The program's two lines come last, after what the build says.
            let lines: Vec<&str> = said.lines().collect();
            let [.., checked, token] = lines[..] else {
                panic!("{flags:?}: {said}");
            };
            assert_eq!(checked, "16 0 1048576 False", "{flags:?}: {said}");
            assert_eq!(token.len(), 64, "{flags:?}: {said}");
            tokens.push(token.to_string());
        }
        assert_ne!(tokens[0], tokens[1], "{flags:?}");
        let out = run(&negative, flags);
        let said = String::from_utf8_lossy(&out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{flags:?} went on: {said}{err}");
        assert!(!said.contains("after"), "{flags:?} went on: {said}");
        assert!(err.contains("cannot be negative"), "{flags:?}: {said}{err}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// What both compilers say of a handler of `Std.Random.Entropy` outside a
/// test in the package being built.
const ENTROPY_SAID: &str = "this handles `Std.Random.Entropy` outside a test, so every secure \
                            byte asked for under it is what the handler answers: say \
                            `@handlesEntropy` on the declaration if that is meant";

/// What both say of one in the dependency `Dep`.
const ENTROPY_DEP_SAID: &str = "the dependency `Dep` handles `Std.Random.Entropy` outside a \
                                test, so every secure byte asked for under it is what its \
                                handler answers: only `Dep`'s author can change that, or say it \
                                is meant with `@handlesEntropy`";

/// In what [`entropy_case`] is to say, at least once.
const SOME: usize = usize::MAX;
/// Each way a dependency might name a `@test` from ordinary code, and what is
/// said of it: `(name, the dependency's files, what is said)`.
const TEST_PATHS: &[(&str, &[(&str, &str)], &str)] = &[
    // A package with no visibility anywhere exports everything -- but never a
    // test, which the package using it names here.
    (
        "novis",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\n\n\
             @test fun answering u = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n\n\
             fun two (u : ()) : Int = 2\n",
        )],
        "answering",
    ),
    // Qualified by its module.
    (
        "tqual",
        &[
            (
                "Lib.mw",
                "use Std.Random (Entropy, secureToken)\n\nmod T\n\n\
                 @pub fun weak (u : ()) : String = T.answering () #[1, 2] (\\v -> secureToken 2)\n",
            ),
            ("T.mw", TEST_T),
        ],
        "a `@test` takes no visibility",
    ),
    // Qualified through an alias of its module.
    (
        "talias",
        &[
            (
                "Lib.mw",
                "use Std.Random (Entropy, secureToken)\nuse T as Q\n\nmod T\n\n\
                 @pub fun weak (u : ()) : String = Q.answering () #[1, 2] (\\v -> secureToken 2)\n",
            ),
            ("T.mw", TEST_T),
        ],
        "`answering` is a `@test`",
    ),
    // Re-exported.
    (
        "reexp",
        &[
            (
                "Lib.mw",
                "mod T\n\n@pub use T (answering)\n\n@pub fun two (u : ()) : Int = 2\n",
            ),
            ("T.mw", TEST_T),
        ],
        "`answering` is a `@test`",
    ),
    // `@test` on what is not a function.
    (
        "tdef",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\n\n\
             @test def answering = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n\n\
             @pub fun weak (u : ()) : String = answering #[1, 2] (\\v -> secureToken 2)\n",
        )],
        "`@test` must be a function of one argument",
    ),
    (
        "timpl",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\nuse Std.Display (Display, display)\n\n\
             data Box = Box\n\n\
             @test\nimpl Display Box {\n  \
             fun display b = handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n}\n\n\
             @pub fun weak (u : ()) : String = display Box\n",
        )],
        "`@test` must be a function of one argument",
    ),
    (
        "ttrait",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\n\n\
             @test\ntrait Weak a {\n  fun weakly : a -> String\n    \
             | weakly x = handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n}\n\n\
             data Box = Box\n\nimpl Weak Box {}\n\n\
             @pub fun weak (u : ()) : String = weakly Box\n",
        )],
        "`@test` must be a function of one argument",
    ),
];

/// A module of one `@test`, given a visibility it may not have.
const TEST_T: &str = "use Std.Random (Entropy, secureToken)\n\n\
                      @pub(pkg) @test fun answering u = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n";

/// However a dependency names a `@test` -- through the package's exports,
/// qualified, through an alias, re-exported, or one that is no function --
/// both compilers refuse it, saying why.
#[test]
fn every_way_of_naming_a_test_is_refused_by_meadowboot_as_by_meadow() {
    let novis = "use Dep (answering)\nuse Std.Random (Entropy, secureToken)\n\n\
                 fun main () = println (answering () #[1, 2] (\\v -> secureToken 2))\n";
    for (name, files, said) in TEST_PATHS {
        let main = if *name == "novis" { novis } else { ENTROPY_APP };
        let mut all: Vec<(&str, &str, &str)> = files.iter().map(|(f, t)| ("Dep", *f, *t)).collect();
        all.push(("App", "Main.mw", main));
        entropy_case(name, &all, false, "build", false, &[(said, SOME)]);
    }
}

/// The library `Dep`'s `weak`, which answers every secure byte with
/// `#[1, 2]`, under `attr` (a line, or nothing).
fn entropy_weak(attr: &str) -> String {
    format!(
        "use Std.Random (Entropy, secureToken)\n\n\
         {attr}@pub fun weak (u : ()) : String =\n  \
         handle secureToken 2 with {{ secureBytes n k -> k #[1, 2], return x -> x }}\n"
    )
}

const ENTROPY_APP: &str = "use Dep (weak)\n\nfun main () = println (weak ())\n";

/// Packages `App` and perhaps `Dep`, of `files` -- `(package, file, text)` --
/// in a workspace of the two where `workspace`, built by `command` with both
/// compilers: each has to agree on whether it builds, and say each of
/// `said` as many times as it is paired with.
fn entropy_case(
    name: &str,
    files: &[(&str, &str, &str)],
    workspace: bool,
    command: &str,
    builds: bool,
    said: &[(&str, usize)],
) {
    let root = meadow_scratch::scratch!("meadowboot-entropy-{name}-{}", std::process::id());
    let _ = std::fs::remove_dir_all(&root);
    for (pkg, file, text) in files {
        let dir = root.join(pkg);
        std::fs::create_dir_all(dir.join("src")).expect("a package directory");
        let deps = if *pkg == "App" && files.iter().any(|f| f.0 == "Dep") {
            "\n[dependencies]\nDep = { path = \"../Dep\" }\n"
        } else {
            ""
        };
        std::fs::write(
            dir.join("Meadow.toml"),
            format!("[package]\nname = \"{pkg}\"\nversion = \"0.1.0\"\n{deps}"),
        )
        .expect("a manifest");
        std::fs::write(dir.join("src").join(file), text).expect("a source file");
    }
    if workspace {
        std::fs::write(
            root.join("Meadow.toml"),
            "[workspace]\nmembers = [\"App\", \"Dep\"]\n",
        )
        .expect("a workspace");
    }
    let app = root.join("App");
    let rust = plain_command(meadow())
        .env("NO_COLOR", "1")
        .args([command, "--offline"])
        .arg(&app)
        .output()
        .expect("meadow runs");
    let ours = plain_command(meadowboot_exe())
        .env("NO_COLOR", "1")
        .args([command, "--offline"])
        .arg(&app)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW", meadow())
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&root);
    for (who, out) in [("meadow", &rust), ("MeadowBoot", &ours)] {
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.success(), builds, "{name}, {who}: {text}");
        for (what, times) in said {
            if *times == SOME {
                assert!(text.contains(what), "{name}, {who}, {what}: {text}");
                continue;
            }
            assert_eq!(
                text.matches(what).count(),
                *times,
                "{name}, {who}, {what}: {text}"
            );
        }
    }
}

/// A handler of `Std.Random.Entropy` outside a test, said by MeadowBoot as
/// the Rust compiler says it, in the same words: a warning in the package
/// built and the members of its workspace, an error naming the dependency
/// it is in, a note where a dependency says `@handlesEntropy`, nothing in
/// test code or of an effect of another name whose operation is also called
/// `secureBytes`; and a `@test` named by anything but test code refused.
/// (`tests/entropy_handlers.rs` has more of the Rust compiler's.)
#[test]
fn a_handler_of_entropy_is_said_by_meadowboot_as_by_meadow() {
    let own = "use Std.Random (Entropy, secureToken)\n\n\
               fun token () : String =\n  \
               handle secureToken 2 with { secureBytes n k -> k #[3, 4], return x -> x }\n\n\
               fun main () = println (token ())\n";
    let fake = "effect Fake {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
                @pub fun weak (u : ()) : String =\n  \
                show (arrayLen (handle secureBytes 3 with { secureBytes n k -> k #[1], return x -> x }))\n";
    let tested = "use Std.Random (Entropy, secureToken)\nuse Std.Test (assertEq)\n\n\
                  @cfg(test)\nmod Tests\n\n\
                  @cfg(test)\n\
                  fun answering (b : #[UInt8]) (u : ()) : String =\n  \
                  handle secureToken 1 with { secureBytes n k -> k b, return x -> x }\n\n\
                  @test fun aTest () = assertEq (answering #[9] ()) \"09\" \"nine\"\n\n\
                  fun main () = println \"main\"\n";
    let tests = "use Std.Random (Entropy, secureToken)\nuse Std.Test (assertEq)\n\n\
                 fun eight (u : ()) : String =\n  \
                 handle secureToken 1 with { secureBytes n k -> k #[8], return x -> x }\n\n\
                 @test fun fromTests () = assertEq (eight ()) \"08\" \"eight\"\n";
    // A `@test` handing back a handler, called by the library's own code.
    let named = "use Std.Random (Entropy, secureToken)\n\n\
                 @test fun answering u = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n\n\
                 @pub fun weak (u : ()) : String = answering () #[1, 2] (\\v -> secureToken 2)\n";
    // A test-only module the library uses all the same: not in its build.
    let test_only = "@cfg(test)\nmod Tests\n\nuse Tests (weakT)\n\n\
                     @pub fun weak (u : ()) : String = weakT ()\n";
    let weak_t = "use Std.Random (Entropy, secureToken)\n\n\
                  @pub fun weakT (u : ()) : String =\n  \
                  handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n";
    let meant = entropy_weak("@handlesEntropy\n");
    let plain = entropy_weak("");
    let note = "the dependency `Dep` says `@handlesEntropy` on `weak`";
    let mention = "`answering` is a `@test`, which only test code may name";
    entropy_case(
        "root",
        &[("App", "Main.mw", own)],
        false,
        "build",
        true,
        &[(ENTROPY_SAID, 1)],
    );
    entropy_case(
        "dependency",
        &[("Dep", "Lib.mw", &plain), ("App", "Main.mw", ENTROPY_APP)],
        false,
        "build",
        false,
        &[(ENTROPY_DEP_SAID, 1), (ENTROPY_SAID, 0)],
    );
    entropy_case(
        "workspace",
        &[("Dep", "Lib.mw", &plain), ("App", "Main.mw", ENTROPY_APP)],
        true,
        "build",
        true,
        &[(ENTROPY_SAID, 1), (ENTROPY_DEP_SAID, 0)],
    );
    entropy_case(
        "meant",
        &[("Dep", "Lib.mw", &meant), ("App", "Main.mw", ENTROPY_APP)],
        false,
        "build",
        true,
        &[(note, 1), (ENTROPY_SAID, 0), (ENTROPY_DEP_SAID, 0)],
    );
    entropy_case(
        "fake",
        &[("Dep", "Lib.mw", fake), ("App", "Main.mw", ENTROPY_APP)],
        false,
        "build",
        true,
        &[("Std.Random.Entropy", 0)],
    );
    entropy_case(
        "tested",
        &[("App", "Main.mw", tested), ("App", "Tests.mw", tests)],
        false,
        "test",
        true,
        &[("Std.Random.Entropy", 0)],
    );
    entropy_case(
        "named",
        &[("Dep", "Lib.mw", named), ("App", "Main.mw", ENTROPY_APP)],
        false,
        "build",
        false,
        &[(mention, 1)],
    );
    entropy_case(
        "testonly",
        &[
            ("Dep", "Lib.mw", test_only),
            ("Dep", "Tests.mw", weak_t),
            ("App", "Main.mw", ENTROPY_APP),
        ],
        false,
        "build",
        false,
        &[(ENTROPY_DEP_SAID, 0)],
    );
}

/// A dependency that declares an operation `secureBytes` of its own and
/// brings in the standard library's too: a clause of it could be either, and
/// is refused as such by both compilers -- never taken for the one that is
/// not `Entropy` and let through.
#[test]
fn a_clause_of_an_operation_two_effects_have_is_refused_by_both() {
    let dep = "use Std.Random (Entropy, secureToken)\n\n\
     effect Fake {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
     @pub fun weak (u : ()) : String =\n  \
     handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n";
    entropy_case(
        "crowded",
        &[("Dep", "Lib.mw", dep), ("App", "Main.mw", ENTROPY_APP)],
        false,
        "build",
        false,
        &[(
            "`secureBytes` is an operation of more than one effect in scope",
            SOME,
        )],
    );
}

/// The effect is known by what it is, in both compilers: a dependency that
/// declares an effect of its own called `Entropy`, beside a handler of the
/// standard library's, is refused for the one and not the other.
#[test]
fn an_effect_called_entropy_is_told_from_the_standard_library_s() {
    let decoy = "@pub effect Entropy {\n  secureBytes : Int -> #[UInt8],\n}\n";
    let lib = "mod Aaa\nuse Std.Random (Entropy, secureToken)\n\n\
               @pub fun weak (u : ()) : String =\n  \
               handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n";
    entropy_case(
        "decoy",
        &[
            ("Dep", "Aaa.mw", decoy),
            ("Dep", "Lib.mw", lib),
            ("App", "Main.mw", ENTROPY_APP),
        ],
        false,
        "build",
        false,
        &[(ENTROPY_DEP_SAID, 1)],
    );
    let own = "mod Zzz\n\n@pub use Zzz (weak)\n";
    let zzz = "@pub effect Entropy {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
               @pub fun weak (u : ()) : String =\n  \
               show (arrayLen (handle secureBytes 3 with { secureBytes n k -> k #[1], return x -> x }))\n";
    entropy_case(
        "own",
        &[
            ("Dep", "Lib.mw", own),
            ("Dep", "Zzz.mw", zzz),
            ("App", "Main.mw", ENTROPY_APP),
        ],
        false,
        "build",
        true,
        &[("Std.Random.Entropy", 0)],
    );
}

/// `Std.Exn.abort` compiled by MeadowBoot: the program stops where it is
/// called, with the message alone on standard error and status 1, on Glade's
/// JIT, its executable, Silo and MeadowBoot's own CEK machine; in a thread
/// (but on the CEK machine, which has none), `await` of it fails with the
/// message; and a handler of `Entropy`
/// answering the wrong count stops `secureInt` with it.
#[test]
fn meadowboot_compiles_abort_for_each_runtime() {
    let root = meadow_scratch::scratch!("meadowboot-abort-{}", std::process::id());
    let package = |name: &str, main: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).expect("a package directory");
        std::fs::write(
            dir.join("Meadow.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        )
        .expect("a manifest");
        std::fs::write(dir.join("src").join("Main.mw"), main).expect("the root module");
        dir
    };
    let stops = package(
        "Stops",
        "use Std.Exn (abort)\n\n\
         fun main () =\n  \
         let u = println \"before\" in\n  \
         let n = 1 + abort \"stopped: on purpose\" in\n  \
         println \"after ${n}\"\n",
    );
    let threaded = package(
        "Threaded",
        "use Std.Exn (abort)\nuse Std.Thread (spawn, await)\n\n\
         fun main () =\n  \
         let t = spawn (\\u -> 1 + abort \"in a thread\") in\n  \
         let u = println \"before\" in\n  \
         let r = await t in\n  \
         println \"after ${r}\"\n",
    );
    let wrong = package(
        "Wrong",
        "use Std.Random (Entropy, secureInt)\n\n\
         fun main () =\n  \
         let u = println \"before\" in\n  \
         println (show (handle secureInt () with { secureBytes n k -> k #[1, 2, 3], return x -> x }))\n",
    );
    let run = |dir: &Path, flags: &[&str]| {
        let out = plain_command(meadowboot_exe())
            .args(flags)
            .arg(dir)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .output()
            .expect("it runs");
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            out.status.code(),
        )
    };
    for flags in [
        &["run", "--offline"][..],
        &["run", "--offline", "--release"],
        &["run", "--offline", "--runtime", "silo"],
        &["run", "--offline", "--cek"],
    ] {
        for (dir, message) in [
            (&stops, "stopped: on purpose"),
            (&threaded, "in a thread"),
            (
                &wrong,
                "Random.secureInt: a handler of Entropy answered 3 bytes where 8 were asked for",
            ),
        ] {
            // MeadowBoot's CEK machine has no threads yet: it says so, and
            // that is not what this is about.
            if flags.contains(&"--cek") && message == "in a thread" {
                continue;
            }
            let (out, err, status) = run(dir, flags);
            assert_eq!(status, Some(1), "{flags:?}: {out}{err}");
            // What the build says comes first on standard output.
            assert!(out.ends_with("before\n"), "{flags:?}: {out}{err}");
            // The program's failure, as a runtime says it: not `error: `,
            // which is the compiler's.
            assert!(err.lines().any(|l| l == message), "{flags:?}: {err}");
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A function written `@export` is one C can call: a package of them is
/// built by MeadowBoot as a library -- native, through Silo -- and each is a
/// C function of the C types its Meadow types are. What calls them here is a
/// Meadow program through `Std.Ffi`, as a C host would: an `int32_t`, a
/// `double`, a `float` and two `int64_t`s go in, under the function's own
/// name or the one `@export(name)` gives it, and the answers come back.
#[test]
fn a_function_meadowboot_exports_is_called_from_c() {
    exports_are_called_from_c("silo", &[&["run", "--offline"]]);
}

/// The same library built by Glade, with `--runtime glade`: its functions are
/// C's as Silo's are, and a program of either runtime calls them -- on
/// Glade's JIT, as Glade's executable, and as Silo's -- so that Silo's code
/// can call Glade's.
#[test]
fn a_library_glade_builds_is_called_from_glade_and_from_silo() {
    exports_are_called_from_c(
        "glade",
        &[
            &["run", "--offline"],
            &["run", "--offline", "--release"],
            &["run", "--offline", "--runtime", "silo"],
        ],
    );
}

/// Build the library of [`a_function_meadowboot_exports_is_called_from_c`]
/// with `runtime`, and call it from a Meadow program run by `meadow` with
/// each of `hosts`' arguments.
fn exports_are_called_from_c(runtime: &str, hosts: &[&[&str]]) {
    let root = meadow_scratch::scratch!("meadowboot-exports-{runtime}-{}", std::process::id());
    // A dependency's exports are the library's too.
    let dep = root.join("Dep");
    std::fs::create_dir_all(dep.join("src")).expect("a package directory");
    std::fs::write(
        dep.join("Meadow.toml"),
        "[package]\nname = \"Dep\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        dep.join("src").join("Lib.mw"),
        "@export\nfun dep_three () : Int = 3\n",
    )
    .expect("the dependency's source");
    let lib = root.join("Lib");
    std::fs::create_dir_all(lib.join("src")).expect("a package directory");
    std::fs::write(
        lib.join("Meadow.toml"),
        "[package]\nname = \"Lib\"\nversion = \"0.1.0\"\n\n[dependencies]\nDep = { path = \"../Dep\" }\n",
    )
    .expect("a manifest");
    std::fs::write(
        lib.join("src").join("Main.mw"),
        "use Std.Ffi as Ffi\nuse Std.Ffi (Arg)\nuse Std.Collections.Vector as V\n\n\
         @export\nfun twice (x : Int32) : Int32 = x * 2\n\n\
         @export(lib_half)\nfun half (x : Float) : Float = x * 0.5\n\n\
         @export\nfun same32 (x : Float32) : Float32 = x\n\n\
         @export\nfun add (a : Int) (b : Int) : Int = a + b\n\n\
         @export\nfun broken (x : Int) : Int = x / (x - x)\n\n\
         @export\nfun second (p : Ffi.Ptr) : Ffi.Ptr = Ffi.offset p 8\n\n\
         @export\nfun summed (n : Int) (p : Ffi.Ptr) : Int ! Process =\n  \
         match Ffi.readInts p 8 n with | Ok xs -> V.sum xs | Err _ -> 0 - 1\n\n\
         @export\nfun guarded (x : Int) : Int ! Process =\n  \
         match Ffi.own () with\n  \
         | Err _ -> 0\n  \
         | Ok l ->\n      \
         (match Ffi.function l \"broken\" with\n       \
         | Err _ -> 0\n       \
         | Ok f ->\n           \
         (let r = Ffi.callInt f [Arg.Int x] in\n            \
         match Ffi.failure () with | Just _ -> 1 | None -> 2))\n",
    )
    .expect("the library's source");
    let built = plain_command(meadowboot_exe())
        .arg("build")
        .args(["--runtime", runtime])
        .arg(&lib)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW", meadow())
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    // Named for its package, and where `meadow build` puts a native program
    // of the runtime's: Silo's beside Glade's.
    let name = if cfg!(windows) {
        "Lib.dll"
    } else if cfg!(target_os = "macos") {
        "libLib.dylib"
    } else {
        "libLib.so"
    };
    let native = lib.join("target/debug/native");
    let library = if runtime == "glade" {
        native.join(name)
    } else {
        native.join("silo").join(name)
    };
    assert!(
        library.exists(),
        "no library at {}:\n{}{}",
        library.display(),
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    // What calls it is a Meadow program, through `Std.Ffi`.
    let host = root.join("Host");
    std::fs::create_dir_all(host.join("src")).expect("a package directory");
    std::fs::write(
        host.join("Meadow.toml"),
        "[package]\nname = \"Host\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        host.join("src").join("Main.mw"),
        format!(
            "use Std.Ffi as Ffi\nuse Std.Ffi (Arg)\nuse Std.Result as R\n\n\
             fun call name args = match Ffi.open {path:?} with\n  \
             | Err why -> Err why\n  \
             | Ok l -> (match Ffi.function l name with | Err why -> Err why | Ok f -> Ok f)\n\n\
             fun main () =\n  let shown = (\n    \
             R.andThen (\\f -> Ffi.callInt f [Arg.Int 21]) (call \"twice\" []),\n    \
             R.andThen (\\f -> Ffi.callFloat f [Arg.Float 3.0]) (call \"lib_half\" []),\n    \
             R.andThen (\\f -> Ffi.callFloat32 f [Arg.Float32 0.25]) (call \"same32\" []),\n    \
             R.andThen (\\f -> Ffi.callInt f [Arg.Int 40, Arg.Int 2]) (call \"add\" [])\n  )\n  \
             in\n  \
             let failing = (\n    \
             R.andThen (\\f -> Ffi.callInt f [Arg.Int 7]) (call \"broken\" []),\n    \
             R.andThen (\\f -> Ffi.callInt f [Arg.Int 21]) (call \"twice\" []),\n    \
             R.andThen (\\f -> Ffi.callInt f [Arg.Int 7]) (call \"guarded\" []),\n    \
             R.andThen (\\f -> Ffi.callInt f []) (call \"dep_three\" [])\n  )\n  \
             in\n  \
             let u = println \"${{shown:?}}\" in\n  \
             println \"${{failing:?}}\"\n",
            path = library.to_string_lossy().replace('\\', "/")
        ),
    )
    .expect("the host's source");
    for args in hosts {
        let out = plain_command(meadow())
            .args(*args)
            .arg(&host)
            .output()
            .expect("meadow runs");
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            said.contains("(Ok(42), Ok(1.5), Ok(0.25), Ok(42))"),
            "meadow {args:?}: {said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // A call that fails answers zero, and C goes on: the library's next
        // call is answered, and one of its functions calling another through
        // C gets control back and is told why that one failed. And the
        // dependency's function is called as the library's own are.
        assert!(
            said.contains("(Ok(0), Ok(42), Ok(1), Ok(3))"),
            "meadow {args:?}: {said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[cfg(unix)]
    c_host_is_told_why_a_call_failed(&root, &library);
}

/// An `@export` C could not call is refused by name: one answering what C
/// cannot take, one taking what C cannot pass, and one under a name every
/// library keeps for its host.
#[test]
fn an_export_c_cannot_take_or_under_a_hosts_name_is_refused() {
    let root = meadow_scratch::scratch!("meadowboot-exports-refused-{}", std::process::id());
    let lib = root.join("Lib");
    std::fs::create_dir_all(lib.join("src")).expect("a package directory");
    std::fs::write(
        lib.join("Meadow.toml"),
        "[package]\nname = \"Lib\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    std::fs::write(
        lib.join("src").join("Main.mw"),
        "@export\nfun meadow_failed () : Int = 1\n\n\
         @export(meadow_failure_message)\nfun message (x : Int) : Int = x\n\n\
         @export\nfun named () : String = \"no\"\n\n\
         @export\nfun takes (n : Int) (s : String) : Int = n\n\n\
         @export(fine)\nfun ok (x : Int) : Int = x\n",
    )
    .expect("the library's source");
    let built = plain_command(meadowboot_exe())
        .arg("build")
        .arg(&lib)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW", meadow())
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    assert!(!built.status.success(), "{said}");
    for name in ["meadow_failed", "meadow_failure_message"] {
        assert!(
            said.contains(&format!(
                "`@export` of `{name}`: every library has a C function of that name for its host"
            )),
            "{said}"
        );
    }
    assert!(
        said.contains("`@export` of `named`: what it answers is not something C can take"),
        "{said}"
    );
    // A parameter C cannot pass is refused too, where it was left out of
    // the library without a word.
    assert!(
        said.contains("`@export` of `takes`: its parameter 2 is not something C can pass"),
        "{said}"
    );
    assert!(!said.contains("parameter 1"), "{said}");
    assert!(!said.contains("`fine`"), "{said}");
}

/// What a C host such as an engine does with a library of Meadow functions:
/// load it, call a function that fails, and ask the library -- not the Meadow
/// code in it -- whether the call failed and why, through the C functions
/// every library has for its host; then have failures not said on standard
/// error, as a host that logs them itself would.
#[cfg(unix)]
fn c_host_is_told_why_a_call_failed(root: &Path, library: &Path) {
    let source = root.join("host.c");
    std::fs::write(
        &source,
        r#"#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef int64_t (*int_fn)(int64_t);
typedef int64_t (*int2_fn)(int64_t, int64_t);
typedef int32_t (*failed_fn)(void);
typedef size_t (*message_fn)(char *, size_t);
typedef void (*quiet_fn)(int32_t);
typedef void *(*ptr_fn)(void *);
typedef int64_t (*sum_fn)(int64_t, void *);

int main(int argc, char **argv) {
    void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!lib) { printf("no library: %s\n", dlerror()); return 1; }
    int_fn broken = (int_fn)dlsym(lib, "broken");
    int2_fn add = (int2_fn)dlsym(lib, "add");
    failed_fn failed = (failed_fn)dlsym(lib, "meadow_failed");
    message_fn message = (message_fn)dlsym(lib, "meadow_failure_message");
    quiet_fn quiet = (quiet_fn)dlsym(lib, "meadow_failures_quiet");
    if (!broken || !add || !failed || !message || !quiet) { printf("missing\n"); return 1; }

    /* A pointer goes in as the address it is, and comes back as one. */
    ptr_fn second = (ptr_fn)dlsym(lib, "second");
    sum_fn summed = (sum_fn)dlsym(lib, "summed");
    if (!second || !summed) { printf("missing pointers\n"); return 1; }
    int64_t xs[3] = {40, 1, 1};
    printf("pointers %d %lld\n", second(&xs[0]) == (void *)&xs[1], (long long)summed(3, xs));

    printf("before %d\n", failed());
    int64_t r = broken(7);
    size_t n = message(NULL, 0);
    char whole[512];
    char small[8];
    size_t m = message(whole, sizeof whole);
    message(small, sizeof small);
    printf("broken %lld failed %d same %d whole %s small %zu %s\n", (long long)r, failed(),
           n == m && n == strlen(whole), whole, strlen(small), small);
    /* Asked again, it is still there: it lasts until the next call. */
    printf("again %d\n", failed());
    /* A call that returns says it did not fail. */
    r = add(40, 2);
    printf("add %lld failed %d length %zu\n", (long long)r, failed(), message(NULL, 0));
    fflush(stdout);
    /* Quiet: a failure is not on stderr, and is still told. */
    quiet(1);
    r = broken(7);
    printf("quiet %lld failed %d\n", (long long)r, failed());
    return 0;
}
"#,
    )
    .expect("the C host's source");
    let exe = root.join("host");
    let built = Command::new("cc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .arg("-ldl")
        .output()
        .expect("cc runs");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let out = Command::new(&exe)
        .arg(library)
        .output()
        .expect("the C host runs");
    let said = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    let line = |start: &str| {
        said.lines()
            .find(|l| l.starts_with(start))
            .unwrap_or_else(|| panic!("no `{start}` line in:\n{said}{err}"))
            .to_string()
    };
    // Meadow read the C array through the pointer, and gave back the
    // address of its second element.
    assert_eq!(line("pointers"), "pointers 1 42", "{said}{err}");
    assert_eq!(line("before"), "before 0", "{said}{err}");
    let broken = line("broken");
    assert!(
        broken.starts_with("broken 0 failed 1 same 1 whole "),
        "{broken}\n{err}"
    );
    let whole = broken
        .split_once(" whole ")
        .and_then(|(_, w)| w.split_once(" small "))
        .map(|(w, _)| w.to_string())
        .unwrap();
    assert!(!whole.is_empty(), "{broken}");
    // Cut to fit seven bytes and a NUL.
    let small: String = whole.chars().take(7).collect();
    assert!(broken.ends_with(&format!(" small 7 {small}")), "{broken}");
    assert_eq!(line("again"), "again 1");
    assert_eq!(line("add"), "add 42 failed 0 length 0");
    assert_eq!(line("quiet"), "quiet 0 failed 1");
    // Said on stderr once, before the host made failures quiet.
    assert_eq!(err.matches(whole.as_str()).count(), 1, "{err}");
}

/// What a program prints when it is asked for help, on either stream.
fn help_of(exe: &Path, args: &[&str]) -> String {
    let out = plain_command(exe)
        .args(args)
        .output()
        .expect("the program runs");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The flags a help text declares: each `--name`, and each `-x` beside one,
/// where a line starts with it. A flag named in passing, in what another
/// flag's help says, is not one.
fn flags_in(help: &str) -> std::collections::BTreeSet<String> {
    let mut flags = std::collections::BTreeSet::new();
    for line in help.lines() {
        let line = line.trim_start();
        if !line.starts_with('-') {
            continue;
        }
        for word in line.split([' ', ',']).take(3) {
            let word = word.trim_end_matches(',');
            let dashed = word.starts_with("--") && word.len() > 2;
            let short = word.len() == 2 && word.starts_with('-') && word != "--";
            if dashed || short {
                flags.insert(word.to_string());
            }
        }
        // `[alias: --all]`, `[aliases: --a, --b]`.
        if let Some(at) = line.find("[alias") {
            for word in line[at..].split([' ', ',', ']']) {
                if word.starts_with("--") {
                    flags.insert(word.to_string());
                }
            }
        }
    }
    flags.remove("--help");
    flags.remove("-h");
    flags
}

/// MeadowBoot's command line is `meadow`'s: every command `meadow` has,
/// MeadowBoot has, taking the same flags by the same names, letters and
/// other names. Whoever runs one runs the other the same way, so nothing
/// changes for them when a tool the Rust compiler is built on is one
/// MeadowBoot is; and a flag added to one and not the other fails here.
/// What MeadowBoot has besides -- each pass's output, for these tests, and
/// `repl`, which `meadow` alone is -- is its own.
#[test]
fn a_command_takes_what_meadow_s_takes() {
    let meadow_exe = meadow();
    let boot = meadowboot_exe();
    let top = help_of(&meadow_exe, &["--help"]);
    let commands: Vec<String> = top
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .filter(|c| c != "help")
        .collect();
    assert!(commands.len() >= 14, "{commands:?}");
    assert_eq!(
        flags_in(&top),
        flags_in(&help_of(&boot, &["--help"])),
        "what every command takes"
    );
    let mut wrong = Vec::new();
    for command in &commands {
        let theirs = flags_in(&help_of(&meadow_exe, &[command, "--help"]));
        let ours = flags_in(&help_of(&boot, &[command, "--help"]));
        if theirs != ours {
            let missing: Vec<_> = theirs.difference(&ours).collect();
            let extra: Vec<_> = ours.difference(&theirs).collect();
            wrong.push(format!(
                "`{command}`: MeadowBoot lacks {missing:?} and has {extra:?} besides"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // And the version is said the same way. Its number, that is: which
    // channel a `meadow` is -- `-dev` from a checkout, nothing for a release
    // -- is decided where it is built, which MeadowBoot is not told, and asks
    // of the back end where one is beside it (the next test). The name is
    // `meadowboot`'s own, or the back end's.
    let number = |s: &str| {
        let rest = s.split_whitespace().nth(1).unwrap_or("").to_string();
        rest.split(['-', ' ']).next().unwrap_or("").to_string()
    };
    let said = help_of(&boot, &["--version"]);
    let theirs = help_of(&meadow_exe, &["--version"]);
    assert_eq!(number(&said), number(&theirs));
}

/// With the back end beside it, as a release ships them, MeadowBoot's
/// `--version` is the back end's: the release's channel, and a nightly's day
/// and commit, which the Rust `meadow` is built to say and MeadowBoot is not
/// told.
#[test]
fn meadowboot_says_the_version_its_back_end_was_built_to() {
    let stdout = |c: &mut Command| {
        let out = c.output().expect("the program runs");
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let theirs = stdout(plain_command(meadow()).arg("--version"));
    for flag in ["--version", "-V"] {
        let said = stdout(
            plain_command(meadowboot_exe())
                .arg(flag)
                .env("MEADOW_HOST", meadow_host())
                .env_remove("MEADOW"),
        );
        assert_eq!(said, theirs, "{flag}");
    }
}

/// What MeadowBoot's `lower` says of the program `source`, on either stream:
/// the package is made in a directory named for `name`.
fn said_of(name: &str, source: &str) -> String {
    said_of_with(name, source, &[])
}

/// The same, MeadowBoot told `args` besides.
fn said_of_with(name: &str, source: &str, args: &[&str]) -> String {
    let dir = meadow_scratch::scratch!("meadowboot-{name}-{}", std::process::id());
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        "[package]\nname = \"Wrong\"\nversion = \"0.1.0\"\n",
    )
    .expect("a manifest");
    let main = dir.join("src").join("Main.mw");
    std::fs::write(&main, source).expect("a source file");
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .args(args)
        .arg(&main)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let _ = std::fs::remove_dir_all(&dir);
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A program that is wrong is not compiled, and MeadowBoot says what is wrong
/// with it: a name, a type or a constructor nothing declares, where it is
/// written, and types that do not agree, as the Rust compiler words them. It
/// wrote a program of every one of these before, which failed when it ran or
/// answered regardless.
#[test]
fn a_program_that_is_wrong_is_refused_by_meadowboot_with_what_is_wrong() {
    let wrong = [
        (
            "name",
            "def result = nope 1\n",
            "Main.mw:1:14: undefined variable: nope",
        ),
        (
            "constructor",
            "def result = Nope 1\n",
            "Main.mw:1:14: unknown constructor `Nope`",
        ),
        (
            "type",
            "fun f (x : Nope) = x\n\ndef result = 1\n",
            "Main.mw:1:12: unknown type `Nope`",
        ),
        (
            "number",
            "def result = 1 + \"a\"\n",
            "type mismatch: `String` is not an integer type",
        ),
        (
            "signature",
            "fun f (x : Int) : String = x\n\ndef result = 1\n",
            "type mismatch: `String` vs `Int`",
        ),
        (
            "itself",
            "fun f x = x x\n\ndef result = 1\n",
            "infinite type: `a` occurs in `a`",
        ),
        (
            "tuple",
            "def result = match (1, 2) with | (a, b, c) -> a\n",
            "type mismatch: `(a, b, c)` vs `(a, b)`",
        ),
        (
            "twice",
            "fun f (x : Int) : Int = x\n\ndef f = 3\n\ndef result = 1\n",
            "Main.mw:3:5: `f` is already defined in this module",
        ),
        (
            "module",
            "use Std.Nope as N\n\ndef result = 1\n",
            "Main.mw:1:5: no module `Std.Nope`",
        ),
        (
            "method",
            "trait Named a { fun name : a -> String }\n\nimpl Named Int {}\n\ndef result = name 1\n",
            "this `impl Named` is missing `name`",
        ),
        (
            "effect",
            "fun f x = let u = print \"a\" in x\n\ndef result = f 1\n",
            "a top-level `def` cannot perform effects, and this one performs `Console`",
        ),
        // A record's labels, built, updated and matched: one it does not
        // have, one left out, one twice. The first two built a record
        // without the field, which failed when it was matched.
        (
            "label",
            "record P = { x : Int }\n\ndef result = P { x = 1, z = 2 }\n",
            "Main.mw:3:25: `P` has no field `z`",
        ),
        (
            "unlabelled",
            "record P = { x : Int, y : Int }\n\ndef result = P { x = 1 }\n",
            "Main.mw:3:14: missing field `y` for `P`",
        ),
        (
            "label-twice",
            "record P = { x : Int }\n\ndef result = P { x = 1, x = 2 }\n",
            "Main.mw:3:25: field `x` given twice",
        ),
        (
            "update-label",
            "record P = { x : Int }\n\nfun f (p : P) : P = { p | z = 1 }\n\ndef result = 1\n",
            "Main.mw:3:27: `P` has no field `z`",
        ),
        (
            "update-twice",
            "record P = { x : Int }\n\nfun f (p : P) : P = { p | x = 1, x = 2 }\n\ndef result = 1\n",
            "Main.mw:3:34: field `x` is updated twice",
        ),
        (
            "pattern-label",
            "record P = { x : Int }\n\nfun f (p : P) : Int = match p with | P { z = a } -> 1\n\ndef result = 1\n",
            "Main.mw:3:42: `P` has no field `z`",
        ),
        (
            "pattern-twice",
            "record P = { x : Int }\n\nfun f (p : P) : Int = match p with | P { x = a, x = b } -> a\n\ndef result = 1\n",
            "Main.mw:3:49: field `x` bound twice",
        ),
    ];
    for (name, source, why) in wrong {
        let said = said_of(&format!("wrong-{name}"), source);
        assert!(
            said.contains(why) && said.contains("not compiled"),
            "{name}: {said}"
        );
    }
    // And one that is right is compiled: a built-in type is not an unknown one.
    let right = said_of(
        "wrong-none",
        "fun f (x : Int) (s : String) (u : ()) : [Int] = [x]\n\ndef result = f 1 \"a\" ()\n",
    );
    assert!(
        right.contains("\ncut 0\n") && !right.contains("not compiled"),
        "{right}"
    );
}

/// What each compiler says is wrong in a build, each where it is: the line,
/// the column and the message -- the Rust `meadow`'s from its reports, each
/// `Error: <message>` over the place it is, and MeadowBoot's from its lines,
/// `<file>:<line>:<column>: <message>`.
fn build_errors(rust: &str, boot: &str) -> [std::collections::BTreeSet<(String, String)>; 2] {
    let mut theirs = std::collections::BTreeSet::new();
    let lines: Vec<&str> = rust.lines().collect();
    for (k, line) in lines.iter().enumerate() {
        let Some(message) = line.strip_prefix("Error: ") else {
            continue;
        };
        let place = lines
            .get(k + 1)
            .and_then(|l| l.trim_end().strip_suffix(" ]"))
            .and_then(|l| {
                let mut parts = l.rsplitn(3, ':');
                let column = parts.next()?;
                let line = parts.next()?;
                Some(format!("{line}:{column}"))
            })
            .unwrap_or_default();
        theirs.insert((place, message.to_string()));
    }
    let mut ours = std::collections::BTreeSet::new();
    for line in boot.lines() {
        let Some(at) = line.find("Main.mw:") else {
            continue;
        };
        let mut parts = line[at + "Main.mw:".len()..].splitn(3, ':');
        if let (Some(l), Some(c), Some(message)) = (parts.next(), parts.next(), parts.next())
            && l.parse::<u32>().is_ok()
            && c.parse::<u32>().is_ok()
        {
            ours.insert((format!("{l}:{c}"), message.trim_start().to_string()));
        }
    }
    [theirs, ours]
}

/// A record built, updated or matched with labels it does not have, with
/// one twice, or built without one, is refused by MeadowBoot as the Rust
/// `meadow` refuses it: the same messages, at the same places. MeadowBoot
/// refused none of the construction's or the pattern's, and built a record
/// without the field, which failed when it was matched.
#[test]
fn a_record_s_labels_are_checked_by_meadowboot_as_by_meadow() {
    let programs = [
        (
            "built",
            "record Point = { z : Float, y : Float }\n\
             \n\
             fun x0 (p : Point) : Float = p.z\n\
             \n\
             fun mk () : Point = Point { x = 1.0, y = 2.0, y = 3.0 }\n\
             \n\
             fun main () = println (x0 (mk ()))\n",
        ),
        (
            "updated",
            "record Point = { x : Float, y : Float }\n\
             \n\
             fun up (p : Point) : Point = { p | z = 3.0, x = 1.0, x = 2.0 }\n\
             \n\
             fun main () = println 1\n",
        ),
        (
            "matched",
            "record Point = { x : Float, y : Float }\n\
             \n\
             fun f (p : Point) : Float =\n\
             \x20 match p with\n\
             \x20 | Point { z = a, x = b, x = c } -> b\n\
             \n\
             fun main () = println 1\n",
        ),
        // What is bound under a label the record does not have, or under
        // one bound again, is bound all the same: the arm's body using it
        // is not said to name something undefined.
        (
            "matched-and-used",
            "record Point = { x : Float, y : Float }\n\
             \n\
             fun f (p : Point) : Float =\n\
             \x20 match p with\n\
             \x20 | Point { z = a } -> a\n\
             \n\
             fun g (p : Point) : Float =\n\
             \x20 match p with\n\
             \x20 | Point { x = a, x = b } -> b\n\
             \n\
             fun main () = println 1\n",
        ),
        // And a value under such a label is resolved all the same: a name
        // in it that nothing declares is said to be undefined.
        (
            "built-of-undefined",
            "record Point = { x : Float, y : Float }\n\
             \n\
             fun mk () : Point = Point { x = 1.0, x = zz, y = 2.0 }\n\
             \n\
             fun mk2 () : Point = Point { x = 1.0, y = 2.0, w = ww }\n\
             \n\
             fun main () = println 1\n",
        ),
        // A type of two constructors has no one record to update, said
        // where the value updated is.
        (
            "updated-of-two",
            "data S = A { x : Int } | B { x : Int }\n\
             \n\
             fun up (s : S) : S = { s | x = 1 }\n\
             \n\
             fun main () = println 1\n",
        ),
    ];
    let dir = meadow_scratch::scratch!("meadowboot-labels-{}", std::process::id());
    let offline: &std::ffi::OsStr = "--offline".as_ref();
    for (name, main) in programs {
        let root = dir.join(name);
        std::fs::create_dir_all(root.join("src")).expect("a package directory");
        std::fs::write(
            root.join("Meadow.toml"),
            "[package]\nname = \"Labels\"\nversion = \"0.1.0\"\n",
        )
        .expect("a manifest");
        std::fs::write(root.join("src").join("Main.mw"), main).expect("a source");
        let [(rust_code, _, rust_err), (boot_code, boot_out, boot_err)] =
            both_said(&["build".as_ref(), offline, root.as_os_str()]);
        assert_ne!(rust_code, Some(0), "{name}: meadow built it:\n{rust_err}");
        assert_ne!(
            boot_code,
            Some(0),
            "{name}: MeadowBoot built it:\n{boot_out}{boot_err}"
        );
        let [theirs, ours] = build_errors(&rust_err, &format!("{boot_out}{boot_err}"));
        assert!(!theirs.is_empty(), "{name}: nothing read from:\n{rust_err}");
        assert_eq!(
            ours, theirs,
            "{name}:\nmeadow:\n{rust_err}\nMeadowBoot:\n{boot_out}{boot_err}"
        );
    }
}

/// A program of record patterns that leave fields out: the first, one in the
/// middle, the last, all but one, with `| _` and without, of records of one
/// to four fields, of a field that is itself a record matched the same way,
/// of a generic record, matched at a type and in a function generic in it;
/// and a constructor two modules declare, which a pattern's labels pick.
const RECORD_PATTERNS: &str = r#"use Shapes.Flat
use Shapes.Line

record One = { a : Int }

record Two = { a : Int, b : Int }

record Three = { a : Int, b : String, c : Int }

record Four = { a : Int, b : Float, c : Two, d : Int }

record Outer = { inner : Two, tag : Int, rest : Three }

record Box t = { item : t, count : Int }

fun oneA (r : One) : Int = match r with | One { a } -> a

fun twoA (r : Two) : Int = match r with | Two { a } -> a

fun twoB (r : Two) : Int = match r with | Two { b = n } -> n

fun twoOpen (r : Two) : Int = match r with | Two { a = n | _ } -> n

fun twoLit (r : Two) : Int = match r with | Two { a = 0 } -> 0 | Two { b } -> b

fun threeA (r : Three) : Int = match r with | Three { a } -> a

fun threeB (r : Three) : String = match r with | Three { b } -> b

fun threeC (r : Three) : Int = match r with | Three { c = n } -> n

fun threeAC (r : Three) : Int = match r with | Three { a, c } -> a + c

fun fourD (r : Four) : Int = match r with | Four { d } -> d

fun fourC (r : Four) : Int = match r with | Four { c = Two { b } } -> b

fun fourAC (r : Four) : Int = match r with | Four { a, c = Two { a = x } } -> a + x

fun outerTag (o : Outer) : Int = match o with | Outer { tag } -> tag

fun outerDeep (o : Outer) : String = match o with | Outer { rest = Three { b } } -> b

fun outerBoth (o : Outer) : Int = match o with | Outer { inner = Two { a }, rest = Three { c } } -> a + c

fun boxItem (b : Box Int) : Int = match b with | Box { item } -> item

fun countOf (b : Box t) : Int = match b with | Box { count } -> count

fun along p = match p with | Point { a = n } -> n

fun across p = match p with | Point { y } -> y

fun main () =
  let two = Two { a = 100, b = 200 } in
  let three = Three { a = 300, b = "three", c = 400 } in
  let four = Four { a = 500, b = 1.5, c = Two { a = 600, b = 700 }, d = 800 } in
  let outer = Outer { inner = two, tag = 900, rest = three } in
  let words = Box { item = "box", count = 10 } in
  let u1 = println (oneA (One { a = 2 })) in
  let u2 = println (twoA two) in
  let u3 = println (twoA two) in
  let u4 = println (twoA (Two { a = 102, b = 202 })) in
  let u5 = println (twoB two) in
  let u6 = println (twoB (Two { a = 104, b = 204 })) in
  let u7 = println (twoOpen two) in
  let u8 = println (twoLit two) in
  let u9 = println (twoLit (Two { a = 0, b = 4 })) in
  let u10 = println (threeA three) in
  let u11 = println (threeB three) in
  let u12 = println (threeC three) in
  let u13 = println (threeAC three) in
  let u14 = println (fourD four) in
  let u15 = println (fourC four) in
  let u16 = println (fourAC four) in
  let u17 = println (outerTag outer) in
  let u18 = println (outerDeep outer) in
  let u19 = println (outerBoth outer) in
  let u20 = println (boxItem (Box { item = 12, count = 14 })) in
  let u21 = println (countOf words) in
  let u22 = println (countOf words) in
  let u23 = println (countOf (Box { item = 16, count = 18 })) in
  let u24 = println (along (Point { a = 20 })) in
  let u25 = println (across (Point { x = 22, y = 24 })) in
  let u26 = println (twoA two + threeA three + fourD four) in
  println (threeB three)
"#;

/// [`RECORD_PATTERNS`] built and run by MeadowBoot answers as the Rust
/// `meadow` has it answer, on Silo, debug and release, and on Glade. Each
/// value matched is matched again after, so that what the first match did to
/// it shows. MeadowBoot represented a field a pattern left out as a pointer,
/// whatever its type, so on Silo an `Int` left out was counted as one when the
/// value was taken apart, and the program was ended by an access violation
/// (an odd number, which Silo takes for no pointer, got by); and of the two
/// `Point`s it refused the pattern as having no field `a`.
#[test]
fn a_record_pattern_that_leaves_fields_out_runs_as_meadow_runs_it() {
    let expected = "2\n100\n100\n102\n200\n204\n100\n200\n0\n300\nthree\n400\n700\n800\n\
                    700\n1100\n900\nthree\n500\n12\n10\n10\n18\n20\n24\n1200\nthree\n";
    let dir = meadow_scratch::scratch!("meadowboot-record-patterns-{}", std::process::id());
    // One copy of the package for each compiler, so that neither finds what
    // the other made.
    let package = |at: &Path| {
        std::fs::create_dir_all(at.join("src")).expect("a package directory");
        std::fs::write(
            at.join("Meadow.toml"),
            "[package]\nname = \"Shapes\"\nversion = \"0.1.0\"\n",
        )
        .expect("a manifest");
        let put = |name: &str, text: &str| {
            std::fs::write(at.join("src").join(name), text).expect("a source file")
        };
        put("Main.mw", RECORD_PATTERNS);
        put("Flat.mw", "@pub record Point = { x : Int, y : Int }\n");
        put("Line.mw", "@pub record Point = { a : Int }\n");
        std::fs::canonicalize(at).expect("the package")
    };
    let ours = package(&dir.join("Boot"));
    let theirs = package(&dir.join("Rust"));
    let modes: [&[&str]; 3] = [
        &["--runtime", "silo"],
        &["--release", "--runtime", "silo"],
        &[],
    ];
    for flags in modes {
        let run = |boot: bool, root: &Path| {
            let _ = std::fs::remove_dir_all(root.join("target"));
            let mut c = Command::new(if boot { meadowboot_exe() } else { meadow() });
            c.arg("run").arg("--offline").args(flags).arg(root);
            if boot {
                c.env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
                    .env("MEADOW_HOST", meadow_host())
                    .env_remove("MEADOW")
                    .env_remove("MEADOWBOOT_EXPANSIONS");
            }
            let o = c.output().expect("a compiler runs");
            (
                o.status.code(),
                String::from_utf8_lossy(&o.stdout).into_owned(),
                String::from_utf8_lossy(&o.stderr).into_owned(),
            )
        };
        let (code, out, err) = run(false, &theirs);
        assert_eq!(code, Some(0), "{flags:?}: meadow:\n{out}{err}");
        assert_eq!(out, expected, "{flags:?}: meadow:\n{err}");
        // After what the build says it compiled, which is on standard output.
        let (code, out, err) = run(true, &ours);
        assert_eq!(code, Some(0), "{flags:?}: MeadowBoot:\n{out}{err}");
        assert!(
            out.ends_with(&format!("\n{expected}")),
            "{flags:?}: MeadowBoot:\n{out}{err}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A package for `includeStr`, its `src/Main.mw` being `main`: beside it
/// `src/note.txt`, in `src/Deep` a module of its own with a `note.txt` of
/// its own, and outside `src` the files `notes/far.txt` and `notes/odd.txt`,
/// the last of characters a string literal escapes. Each compiler shows those
/// in an answer its own way, so a program compares them with a literal.
fn embedding(name: &str, main: &str) -> meadow_scratch::Scratch {
    let dir = meadow_scratch::scratch!("meadowboot-embed-{name}-{}", std::process::id());
    let put = |rel: &str, text: &str| {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().expect("a directory")).expect("a directory");
        std::fs::write(path, text).expect("a file");
    };
    put(
        "Meadow.toml",
        "[package]\nname = \"Embed\"\nversion = \"0.1.0\"\n",
    );
    put("src/Main.mw", main);
    put("src/note.txt", "beside the module");
    put(
        "src/Deep.mw",
        "@pub def deep = includeStr \"Deep/note.txt\"\n",
    );
    put(
        "src/Deep/Inner.mw",
        "@pub def inner = includeStr \"note.txt\"\n",
    );
    put("src/Deep/note.txt", "deeper");
    put("notes/far.txt", "outside src");
    put(
        "notes/odd.txt",
        "\"quoted\", a \\ and\na new line\r\n\tand é\n",
    );
    dir
}

/// What the Rust compiler answers of the package at `root`, or its
/// diagnostics' messages.
fn rust_embedding(root: &Path) -> Result<String, Vec<String>> {
    let out = meadow::pipeline::build(root, as_meadowboot_builds());
    if !out.diagnostics.is_empty() {
        return Err(out.diagnostics.iter().map(|d| d.msg.clone()).collect());
    }
    let linked = out.linked.expect("a linked program");
    Ok(meadow_eval::run(&linked.program)
        .expect("the program runs")
        .to_string())
}

/// What MeadowBoot answers of the package at `root`, lowered to Cut and run
/// by the AxCut machine -- or, where it compiled nothing, all it said.
fn boot_embedding(root: &Path) -> Result<String, String> {
    let out = plain_command(meadowboot_exe())
        .arg("lower")
        .arg(root.join("src").join("Main.mw"))
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .output()
        .expect("MeadowBoot runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    match stdout.split_once("\ncut 0\n") {
        Some((_, rest)) => Ok(axcut_answer(&format!("cut 0\n{rest}"))),
        None => Err(format!("{stdout}{}", String::from_utf8_lossy(&out.stderr))),
    }
}

/// `includeStr` answers in MeadowBoot what it answers in the Rust compiler:
/// the file beside the module that wrote it, wherever that module is; a file
/// outside `src`, or named from the root of the file system; and, where a
/// binding of that name is in scope, the binding, which wins.
#[test]
fn a_file_meadowboot_embeds_answers_as_the_rust_compiler_has_it() {
    let far = |root: &Path| {
        let full = root.join("notes").join("far.txt");
        let full = full.to_string_lossy().replace('\\', "/");
        full.trim_start_matches("//?/").to_string()
    };
    let cases: [(&str, String); 9] = [
        ("beside", "def result = includeStr \"note.txt\"\n".into()),
        (
            "exact",
            "def result = (includeStr \"../notes/odd.txt\" == \
             \"\\\"quoted\\\", a \\\\ and\\na new line\\r\\n\\tand é\\n\", \
             stringByteLength (includeStr \"../notes/odd.txt\"))\n"
                .into(),
        ),
        (
            "outside",
            "def result = includeStr \"../notes/far.txt\"\n".into(),
        ),
        (
            "parenthesised",
            "def result = includeStr (\"note.txt\")\n".into(),
        ),
        ("absolute", String::new()),
        (
            "modules",
            "use Embed.Deep (deep)\nuse Embed.Deep.Inner (inner)\n\n\
             def result = (deep, inner, includeStr \"note.txt\")\n"
                .into(),
        ),
        (
            "twice",
            "def a = includeStr \"note.txt\"\n\ndef result = a ++ includeStr \"note.txt\"\n".into(),
        ),
        (
            "own",
            "fun includeStr s = \"mine: ${s}\"\n\ndef result = includeStr \"note.txt\"\n".into(),
        ),
        (
            "local",
            "def result = let includeStr = \\s -> \"local: ${s}\" in includeStr \"note.txt\"\n"
                .into(),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, main) in cases {
        let dir = embedding(name, "def result = 1\n");
        let main = if main.is_empty() {
            format!("def result = includeStr \"{}\"\n", far(&dir))
        } else {
            main
        };
        std::fs::write(dir.join("src").join("Main.mw"), main).expect("a source");
        let rust = rust_embedding(&dir).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        if name == "exact" {
            assert!(rust.starts_with("(True, "), "{name}: {rust}");
        }
        let boot = boot_embedding(&dir);
        if boot.as_ref() != Ok(&rust) {
            wrong.push(format!(
                "{name}: the Rust compiler {rust}, MeadowBoot {boot:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What `includeStr` refuses, MeadowBoot refuses with the Rust compiler's
/// words, where it is written: a file that is not there, a path that is not
/// written out, and more than the one argument.
#[test]
fn what_meadowboot_cannot_embed_is_said_as_the_rust_compiler_says_it() {
    let cases = [
        (
            "missing",
            "def result = includeStr \"nope.txt\"\n",
            "Main.mw:1:25: ",
        ),
        (
            "computed",
            "def place = \"note.txt\"\n\ndef result = includeStr place\n",
            "Main.mw:3:25: ",
        ),
        (
            "arity",
            "def result = includeStr \"note.txt\" \"more.txt\"\n",
            "Main.mw:1:14: ",
        ),
    ];
    for (name, main, at) in cases {
        let dir = embedding(&format!("refused-{name}"), main);
        let rust = rust_embedding(&dir).expect_err(name);
        let said = boot_embedding(&dir).expect_err(name);
        assert_eq!(rust.len(), 1, "{name}: {rust:?}");
        let rust = rust[0].as_str();
        let line = said
            .lines()
            .find(|l| l.contains(at))
            .unwrap_or_else(|| panic!("{name}: nothing at {at}:\n{said}"));
        let boot = &line[line.find(at).expect("the place") + at.len()..];
        if name == "missing" {
            // The path is the file's, written as each compiler writes a
            // path; what the system said of it is the same.
            let reason = |s: &str| {
                s.strip_prefix("cannot embed `")
                    .and_then(|s| s.rsplit_once("`: "))
                    .map(|(path, why)| (path.ends_with("nope.txt"), why.to_string()))
            };
            assert_eq!(reason(boot), reason(rust), "{name}: {boot} / {rust}");
            assert_eq!(reason(boot).map(|r| r.0), Some(true), "{name}: {boot}");
        } else {
            assert_eq!(boot, rust, "{name}");
        }
        assert!(said.contains("not compiled"), "{name}: {said}");
    }
}

/// A file a package embeds is an input of its build: edited, the package is
/// compiled again, though none of its modules changed, and the program has
/// the file as it is now. MeadowBoot keeps what it built between runs, as the
/// Rust compiler does; without the embedded file among what a build is
/// fingerprinted by, the second run would answer what the first did.
#[test]
fn editing_a_file_meadowboot_embedded_is_a_rebuild() {
    let dir = embedding(
        "rebuild",
        "def result = (includeStr \"note.txt\", includeStr \"../notes/far.txt\")\n",
    );
    let rust = || rust_embedding(&dir).map_err(|e| e.join("\n"));
    std::fs::write(dir.join("src").join("note.txt"), "first").expect("a note");
    let first = boot_embedding(&dir);
    assert_eq!(first, rust());
    std::fs::write(dir.join("src").join("note.txt"), "second").expect("a note");
    let second = boot_embedding(&dir);
    assert_eq!(second, rust());
    std::fs::write(dir.join("notes").join("far.txt"), "further").expect("a note");
    let third = boot_embedding(&dir);
    assert_eq!(third, rust());
    assert!(
        first != second && second != third && third.as_ref().is_ok_and(|t| t.contains("further")),
        "{first:?} / {second:?} / {third:?}"
    );
    // And a file that was not there is embedded once it is.
    std::fs::write(
        dir.join("src").join("Main.mw"),
        "def result = includeStr \"later.txt\"\n",
    )
    .expect("a source");
    assert!(boot_embedding(&dir).is_err());
    std::fs::write(dir.join("src").join("later.txt"), "here now").expect("a note");
    assert_eq!(boot_embedding(&dir), rust());
}

/// How many glade cases MeadowBoot has to lower to Cut so that the reference
/// interpreter answers as the Rust compiler does. The rest wait on primitives
/// the interpreter does not have -- the sized integers', the floats', `show`
/// -- more than on the lowering. A case that stops agreeing is a failure
/// whatever the count.
const CUT_CASES_AGREEING: usize = 64;

/// What the reference interpreter prints of the Cut program `text`, or why
/// it printed nothing. On a thread of its own with room to spare: the
/// interpreter's closures hold all that was in scope where they were made,
/// and letting go of a long chain of them is as deep as the chain is long.
fn cut_answer(text: &str) -> String {
    let text = text.to_string();
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(move || {
            let program = match meadow_cut::parse(&text) {
                Ok(p) => p,
                Err(e) => return format!("does not read: {e}"),
            };
            match meadow_cut::interp::run(&program, &meadow_cut::interp::Options::default()) {
                Ok(out) => out.output,
                Err((e, _)) => format!("fails: {e}"),
            }
        })
        .expect("a thread")
        .join()
        .unwrap_or_else(|_| "the interpreter panicked".to_string())
}

/// How many of them answer so once that Cut is lowered to AxCut and run by
/// its machine, which has every primitive the runtimes have and checks how
/// each value is represented. The rest are a function generic in what it
/// takes, whose values MeadowBoot calls a `ptr` whatever they are.
const AXCUT_CASES_AGREEING: usize = 101;

/// What the AxCut machine answers of the Cut program `text` once it is
/// lowered, or why it answered nothing.
fn axcut_answer(text: &str) -> String {
    use meadow_axcut::machine::{Machine, Value};
    let program = match meadow_cut::parse(text) {
        Ok(p) => p,
        Err(e) => return format!("does not read: {e}"),
    };
    let lowered = match meadow_cut::lower::lower(&program) {
        Ok(l) => l,
        Err(e) => return format!("not lowered: {e}"),
    };
    // On a thread of its own, with room: the machine recurses as deep as
    // the program does, past what a test's thread is given.
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || match Machine::run(&lowered, 500_000_000) {
            Ok(Value::Str(s)) => s.to_string(),
            Ok(v) => format!("answered {v}, not a string"),
            Err(e) => format!("fails: {e:?}"),
        })
        .expect("a thread")
        .join()
        .unwrap_or_else(|_| "the machine panicked".to_string())
}

#[test]
fn glade_cases_lowered_to_cut_by_meadowboot_answer_as_the_rust_compiler_has_them() {
    let dir = meadow_scratch::scratch!("meadowboot-cut-{}", std::process::id());
    let cases = run_cases(&dir);
    let wants: std::collections::HashMap<PathBuf, String> = cases.iter().cloned().collect();
    let files: Vec<PathBuf> = cases.iter().map(|(f, _)| f.clone()).collect();
    let lowered = per_file("lower", &files);
    let answers: Vec<(PathBuf, String)> = lowered
        .iter()
        .map(|(p, text)| (p.clone(), format!("{}\n", cut_answer(text))))
        .collect();
    let bad = differences(&answers, |p| format!("{}\n", wants[p]));
    let on_axcut: Vec<(PathBuf, String)> = lowered
        .iter()
        .map(|(p, text)| (p.clone(), format!("{}\n", axcut_answer(text))))
        .collect();
    let bad_on_axcut = differences(&on_axcut, |p| format!("{}\n", wants[p]));
    let agreeing_on_axcut = files.len() - bad_on_axcut.len();
    eprintln!(
        "{agreeing_on_axcut} of {} cases agree on the AxCut machine",
        files.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
    let agreeing = files.len() - bad.len();
    eprintln!("{agreeing} of {} cases agree", files.len());
    if std::env::var_os("MEADOWBOOT_VERBOSE").is_some() {
        for b in &bad {
            eprintln!("{b}\n");
        }
    }
    assert!(
        agreeing >= CUT_CASES_AGREEING,
        "{agreeing} of {} cases agree, and {CUT_CASES_AGREEING} did:\n\n{}",
        files.len(),
        bad.iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    assert!(
        agreeing_on_axcut >= AXCUT_CASES_AGREEING,
        "{agreeing_on_axcut} of {} cases agree on the AxCut machine, and {AXCUT_CASES_AGREEING} did:\n\n{}",
        files.len(),
        bad_on_axcut
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

#[test]
fn every_glade_case_evaluates_as_the_cek_machine_evaluates_it() {
    let dir = meadow_scratch::scratch!("meadowboot-cek-{}", std::process::id());
    let mut files = Vec::new();
    let mut wants = std::collections::HashMap::new();
    for (i, src) in glade_programs().iter().enumerate() {
        let p = match compiled(src) {
            Ok(p) => p,
            Err(e) => {
                if std::env::var_os("MEADOWBOOT_VERBOSE").is_some() {
                    eprintln!("case {i} does not compile: {e}\n{src}\n");
                }
                continue;
            }
        };
        if p.entry.is_none() {
            continue;
        }
        let path = dir.join(format!("case{i:03}.core"));
        std::fs::write(&path, core_text(&p)).expect("a core file");
        wants.insert(path.clone(), cek(&p));
        files.push(path);
    }
    assert!(
        files.len() > 90,
        "only {} glade cases compiled",
        files.len()
    );
    let theirs = per_file("eval", &files);
    let bad = differences(&theirs, |p| format!("{}\n", wants[p]));
    // `MEADOWBOOT_KEEP` keeps the core files, to run MeadowBoot on by hand.
    if std::env::var_os("MEADOWBOOT_KEEP").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    } else {
        eprintln!("the core files are in {}", dir.display());
    }
    assert!(
        bad.is_empty(),
        "{} of {} cases evaluate differently:\n\n{}",
        bad.len(),
        files.len(),
        bad.iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

// --- colour ----------------------------------------------------------------------

/// How a colour test runs MeadowBoot: into a pipe, as every other test here
/// does; told to colour anyway, with `CLICOLOR_FORCE`, which stands in for a
/// terminal a test does not have; or told so and told `NO_COLOR` as well,
/// which wins.
#[derive(Clone, Copy, Debug)]
enum Colour {
    Piped,
    Forced,
    Refused,
}

/// `s` without its colour: every escape `ESC [ … m` taken out.
fn uncoloured(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find("\x1b[") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        match after.find('m') {
            Some(end) => rest = &after[end + 1..],
            None => {
                rest = after;
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// MeadowBoot, to run on `args`, coloured as `colour` says.
fn coloured_command(args: &[&str], colour: Colour) -> Command {
    let mut c = plain_command(meadowboot_exe());
    c.args(args)
        .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
        .env("MEADOW", meadow())
        .env_remove("MEADOWBOOT_EXPANSIONS")
        .env_remove("CLICOLOR");
    match colour {
        Colour::Piped => {}
        Colour::Forced => {
            c.env("CLICOLOR_FORCE", "1");
        }
        Colour::Refused => {
            c.env("CLICOLOR_FORCE", "1").env("NO_COLOR", "1");
        }
    }
    c
}

/// MeadowBoot run on `args`, coloured as `colour` says, with `input` for its
/// standard input where there is any: how it ended, its standard output and
/// its standard error.
fn coloured_run(
    args: &[&str],
    colour: Colour,
    input: Option<&Path>,
) -> (Option<i32>, String, String) {
    let mut c = coloured_command(args, colour);
    match input {
        Some(file) => {
            c.stdin(std::fs::File::open(file).expect("the input"));
        }
        None => {
            c.stdin(std::process::Stdio::null());
        }
    }
    let out = c.output().expect("MeadowBoot runs");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

/// A package at `dir`, named `name`, whose root module is `main`.
fn colour_package(dir: &Path, name: &str, main: &str) {
    std::fs::create_dir_all(dir.join("src")).expect("a package directory");
    std::fs::write(
        dir.join("Meadow.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
    )
    .expect("a manifest");
    std::fs::write(dir.join("src").join("Main.mw"), main).expect("the root module");
}

/// What `meadow test` coloured, MeadowBoot's `test` colours as it did: each
/// test's `ok` green and `FAILED` red on standard output, and its `Finished`
/// and `Running` lines' verbs bold green on standard error -- the same text
/// under the colour. Into a pipe, or with `NO_COLOR`, there is none, which is
/// what every test comparing MeadowBoot's output with the Rust compiler's
/// relies on.
#[test]
fn meadowboot_s_tests_are_coloured_where_meadow_s_were() {
    let dir = meadow_scratch::scratch!("meadowboot-colour-tests-{}", std::process::id());
    colour_package(
        &dir,
        "Tc",
        "use Std.Test (assert)\n\n@test fun addsUp () = assert (1 + 1 == 2) \"sums\"\n\n\
         @test fun isWrong () = assert (1 > 2) \"one is not more than two\"\n\n\
         fun main () = println \"hi\"\n",
    );
    let at = dir.to_string_lossy().into_owned();
    // What the tests said, in whatever order they finished in, without what
    // the build said of itself on the way (`Compiled`, then `Fresh`).
    let lines = |s: &str| {
        let mut v: Vec<String> = s
            .lines()
            .filter(|l| !l.starts_with("   ") && !l.starts_with("meadow: "))
            .map(str::to_string)
            .collect();
        v.sort();
        v
    };
    let (code, out, err) = coloured_run(&["test", &at], Colour::Forced, None);
    assert_eq!(code, Some(1), "{out}{err}");
    for want in [
        "test addsUp ... \x1b[32mok\x1b[0m",
        "test isWrong ... \x1b[31mFAILED\x1b[0m",
        "test result: \x1b[31mFAILED\x1b[0m. 1 passed; 1 failed",
    ] {
        assert!(out.contains(want), "no {want:?} in:\n{out:?}");
    }
    for want in [
        "\x1b[1;32m    Finished\x1b[0m `test` profile",
        "\x1b[1;32m     Running\x1b[0m 2 tests",
    ] {
        assert!(err.contains(want), "no {want:?} in:\n{err:?}");
    }
    let (_, plain_out, plain_err) = coloured_run(&["test", &at], Colour::Piped, None);
    assert!(
        !plain_out.contains('\x1b') && !plain_err.contains('\x1b'),
        "{plain_out:?}{plain_err:?}"
    );
    assert_eq!(lines(&uncoloured(&out)), lines(&plain_out));
    let (_, refused_out, refused_err) = coloured_run(&["test", &at], Colour::Refused, None);
    assert!(
        !refused_out.contains('\x1b') && !refused_err.contains('\x1b'),
        "{refused_out:?}{refused_err:?}"
    );
}

/// An error a build draws under its source is drawn in the colours the Rust
/// compiler drew one in -- `Error:` and the span it is about in red, as
/// ariadne has them -- and is otherwise the drawing a pipe gets, which has
/// none. A mistake on the command line is said as clap said it: `error:`
/// bold red, the value yellow and the flag bold.
#[test]
fn meadowboot_s_errors_are_coloured_where_meadow_s_were() {
    let dir = meadow_scratch::scratch!("meadowboot-colour-errors-{}", std::process::id());
    // `==` takes no side, so two of them in a row cannot be grouped.
    colour_package(
        &dir,
        "Te",
        "fun main () = println (show (1 == 1 == True))\n",
    );
    let at = dir.to_string_lossy().into_owned();
    // The drawing alone: from its `Error:` to the corner that closes it.
    let drawing = |err: &str| {
        let plain = uncoloured(err);
        let from = plain
            .find("Error:")
            .unwrap_or_else(|| panic!("no drawing in:\n{plain}"));
        let to = plain[from..].find('╯').map_or(plain.len(), |k| from + k);
        plain[from..to].to_string()
    };
    let (code, _, err) = coloured_run(&["build", &at], Colour::Forced, None);
    assert_ne!(code, Some(0), "{err}");
    assert!(
        err.contains("\x1b[31mError:\x1b[0m"),
        "no red `Error:` in:\n{err:?}"
    );
    let (_, _, plain) = coloured_run(&["build", &at], Colour::Piped, None);
    assert!(!plain.contains('\x1b'), "{plain:?}");
    assert_eq!(drawing(&err), drawing(&plain));
    let (_, _, refused) = coloured_run(&["build", &at], Colour::Refused, None);
    assert!(!refused.contains('\x1b'), "{refused:?}");

    let (code, _, err) = coloured_run(&["build", &at, "--emit", "nonsense"], Colour::Forced, None);
    assert_eq!(code, Some(2), "{err}");
    assert!(
        err.contains(
            "\x1b[1;31merror:\x1b[0m invalid value '\x1b[33mnonsense\x1b[0m' for '\x1b[1m--emit <KIND>\x1b[0m'"
        ),
        "{err:?}"
    );
    let (_, _, plain) = coloured_run(&["build", &at, "--emit", "nonsense"], Colour::Piped, None);
    assert!(
        plain.contains("error: invalid value 'nonsense' for '--emit <KIND>'"),
        "{plain:?}"
    );
    assert_eq!(uncoloured(&err), plain);
}

/// MeadowBoot's prompt colours what the Rust prompt coloured: the banner's
/// logo bold green and its commands bold cyan, what an entry binds with its
/// name bold and its type cyan, `:help`'s commands, `:time`'s total bold and
/// its parts dim, and what is wrong drawn in red. Into a pipe, or with
/// `NO_COLOR`, none of it.
#[test]
fn meadowboot_s_prompt_is_coloured_where_meadow_s_was() {
    let dir = meadow_scratch::scratch!("meadowboot-colour-prompt-{}", std::process::id());
    std::fs::create_dir_all(&dir).expect("a directory");
    let typed = dir.join("typed.txt");
    std::fs::write(
        &typed,
        "def answer = 41\nanswer + \"one\"\n:help\n:time answer + 1\n:q\n",
    )
    .expect("the input");
    // The prompt is what runs with no command.
    let (_, out, err) = coloured_run(&[], Colour::Forced, Some(&typed));
    for want in [
        "\x1b[1;32m      __",
        "\x1b[1;36m:help\x1b[0m commands and keys",
        "\x1b[1manswer\x1b[0m : \x1b[36mInt\x1b[0m",
        "\x1b[1;36m:help            \x1b[0m  this",
        "\x1b[1mtime: ",
        "\x1b[0m \x1b[2m(check ",
    ] {
        assert!(out.contains(want), "no {want:?} in:\n{out:?}");
    }
    assert!(
        err.contains("\x1b[31mError:\x1b[0m"),
        "no red `Error:` in:\n{err:?}"
    );
    for colour in [Colour::Piped, Colour::Refused] {
        let (_, out, err) = coloured_run(&[], colour, Some(&typed));
        assert!(out.contains("answer : Int"), "{colour:?}: {out:?}");
        assert!(out.contains("time: "), "{colour:?}: {out:?}");
        assert!(
            !out.contains('\x1b') && !err.contains('\x1b'),
            "{colour:?}: {out:?}{err:?}"
        );
    }
}

/// MeadowBoot's prompt, started with no command in a scratch directory of
/// its own, `dir` -- so that the standard library is built for it from its
/// sources, which takes seconds -- its input, output and errors piped. Each
/// of the two outputs is read on a thread of its own, into a channel, so
/// that nothing the test waits for can block the prompt.
struct ColdPrompt {
    child: std::process::Child,
    out: std::sync::mpsc::Receiver<Vec<u8>>,
    err: std::sync::mpsc::Receiver<Vec<u8>>,
    said: Vec<u8>,
    deadline: std::time::Instant,
}

impl ColdPrompt {
    fn start(dir: &Path) -> ColdPrompt {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).expect("a directory");
        Self::started_in(dir, dir, &[])
    }

    /// The prompt started in `cwd`, its scratch directory `tmp` -- which is
    /// left as it is, with whatever an earlier prompt built there -- and
    /// `env` set besides.
    fn started_in(tmp: &Path, cwd: &Path, env: &[(&str, &std::ffi::OsStr)]) -> ColdPrompt {
        use std::process::Stdio;
        let mut command = plain_command(meadowboot_exe());
        command
            .current_dir(cwd)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .env_remove("MEADOWBOOT_EXPANSIONS")
            // Nothing is fetched unless a test asks: a `use` of a package
            // that is not there must never reach the network.
            .env("MEADOW_REPL_FETCH", "0")
            .env_remove("MEADOWBOOT_TEST_ORG_DIR")
            .env("TEMP", tmp)
            .env("TMP", tmp)
            .env("TMPDIR", tmp);
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the prompt starts");
        let out = Self::drained(child.stdout.take().expect("its output"));
        let err = Self::drained(child.stderr.take().expect("its errors"));
        ColdPrompt {
            child,
            out,
            err,
            said: Vec::new(),
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(600),
        }
    }

    fn drained(
        mut from: impl std::io::Read + Send + 'static,
    ) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = from.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        rx
    }

    /// The prompt stopped, and the test failed with `why`.
    fn fail(&mut self, why: String) -> ! {
        let _ = self.child.kill();
        let _ = self.child.wait();
        panic!("{why}\noutput: {:?}", String::from_utf8_lossy(&self.said));
    }

    /// `line` typed, the input left open for more.
    fn type_line(&mut self, line: &[u8]) {
        use std::io::Write;
        let written = match self.child.stdin.as_mut() {
            Some(stdin) => stdin.write_all(line).and_then(|()| stdin.flush()),
            None => Ok(()),
        };
        if let Err(e) = written {
            self.fail(format!("the input was not taken: {e}"));
        }
    }

    /// What it writes, up to the first `needle` in it.
    fn wait_for(&mut self, needle: &str) {
        while !String::from_utf8_lossy(&self.said).contains(needle) {
            let left = self
                .deadline
                .saturating_duration_since(std::time::Instant::now());
            match self.out.recv_timeout(left) {
                Ok(bytes) => self.said.extend(bytes),
                Err(_) => self.fail(format!("no {needle:?}")),
            }
        }
    }

    /// What it writes, up to the banner's last line, which names `:help`.
    fn banner(&mut self) {
        while !String::from_utf8_lossy(&self.said).contains(":help") {
            let left = self
                .deadline
                .saturating_duration_since(std::time::Instant::now());
            match self.out.recv_timeout(left) {
                Ok(bytes) => self.said.extend(bytes),
                Err(_) => self.fail("no banner".into()),
            }
        }
    }

    /// `lines` typed and the input closed; then how it ended, everything it
    /// wrote and everything it said on standard error -- or the test failed
    /// if it took past the deadline, or left its output open after.
    fn typed(mut self, lines: &[u8]) -> (std::process::ExitStatus, String, String) {
        use std::io::Write;
        use std::time::{Duration, Instant};
        let mut stdin = self.child.stdin.take().expect("its input");
        if let Err(e) = stdin.write_all(lines) {
            self.fail(format!("the input was not taken: {e}"));
        }
        drop(stdin);
        let ended = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < self.deadline => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Ok(None) => self.fail("the prompt did not end".into()),
                Err(e) => self.fail(format!("the prompt could not be waited for: {e}")),
            }
        };
        // Its output closes as it ends: nothing it started holds it open.
        let mut collect = |from: &std::sync::mpsc::Receiver<Vec<u8>>, into: &mut Vec<u8>| loop {
            match from.recv_timeout(Duration::from_secs(30)) {
                Ok(bytes) => into.extend(bytes),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return true,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return false,
            }
        };
        let mut said = std::mem::take(&mut self.said);
        let mut err = Vec::new();
        let closed = collect(&self.out, &mut said) && collect(&self.err, &mut err);
        let said = String::from_utf8_lossy(&said).replace("\r\n", "\n");
        let err = String::from_utf8_lossy(&err).replace("\r\n", "\n");
        assert!(
            closed,
            "its output stayed open after it ended:\n{said}\n{err}"
        );
        (ended, said, err)
    }
}

/// Whether the standard library's interface has been written for the
/// prompt's scratch package in `dir`: whether its build has finished.
fn prompt_std_built(dir: &Path) -> bool {
    std::fs::read_dir(dir.join("meadowboot-repl/target/debug/interfaces"))
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("Std"))
        })
        .unwrap_or(false)
}

/// MeadowBoot's prompt writes its banner without waiting for the standard
/// library: building it for the prompt's scratch package and reading its
/// interface back happen in a thread, which the first entry waits for. With
/// a scratch directory of its own the library is built from its sources,
/// which takes seconds, so the banner comes while the library's interface
/// is not there yet -- and the entry after it is still compiled against the
/// whole library. A prompt that waited for the library first, as it once
/// did on every start, would have written that interface before the banner.
#[test]
fn meadowboot_s_prompt_starts_before_its_library_is_built() {
    let dir = meadow_scratch::scratch!("meadowboot-prompt-start-{}", std::process::id());
    let mut prompt = ColdPrompt::start(&dir);
    prompt.banner();
    if prompt_std_built(&dir) {
        prompt.fail("the banner waited for the standard library to be built".into());
    }
    let (ended, out, err) = prompt.typed(b"def answer = 41 + 1\n:q\n");
    assert!(ended.success(), "{ended:?}\n{out}\n{err}");
    assert!(out.contains("answer : Int"), "{out:?}\n{err:?}");
    assert!(!err.contains("could not be loaded"), "{err:?}");
}

/// A prompt that ends while the standard library is still being built for
/// it says so and waits for the build, rather than leaving it to die
/// writing to nobody -- after which the next prompt would build it all
/// again -- and its output closes when it ends, with nothing it started
/// still holding it.
#[test]
fn meadowboot_s_prompt_finishes_its_library_s_build_when_it_ends_early() {
    let dir = meadow_scratch::scratch!("meadowboot-prompt-quit-{}", std::process::id());
    let mut prompt = ColdPrompt::start(&dir);
    prompt.banner();
    if prompt_std_built(&dir) {
        prompt.fail("the banner waited for the standard library to be built".into());
    }
    let (ended, out, err) = prompt.typed(b":q\n");
    assert!(ended.success(), "{ended:?}\n{out}\n{err}");
    assert!(
        err.contains("finishing the standard library's build"),
        "{err:?}"
    );
    assert!(prompt_std_built(&dir), "the build was not kept\n{err}");
}

/// `git` run in `dir` on `args`, as nobody in particular, with nothing of
/// the developer's configuration that could sign or hook a commit.
fn org_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=meadow",
            "-c",
            "user.email=meadow@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "init.defaultBranch=master",
            "-c",
            "core.hooksPath=",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository `name` under the stand-in organisation `org`, holding
/// `files`, committed -- and tagged `tag`, where there is one.
fn org_repo(org: &Path, name: &str, files: &[(&str, &str)], tag: Option<&str>) {
    let dir = org.join(name);
    std::fs::create_dir_all(&dir).expect("a repository");
    if !dir.join(".git").exists() {
        org_git(&dir, &["init", "-q"]);
    }
    org_commit(&dir, files, tag);
}

/// `files` written into the repository at `dir` and committed, and the
/// commit tagged `tag` where there is one.
fn org_commit(dir: &Path, files: &[(&str, &str)], tag: Option<&str>) {
    for (path, text) in files {
        let at = dir.join(path);
        std::fs::create_dir_all(at.parent().expect("a parent")).expect("its directory");
        std::fs::write(at, text).expect("a file");
    }
    org_git(dir, &["add", "-A"]);
    org_git(dir, &["commit", "-q", "-m", "a change"]);
    if let Some(t) = tag {
        org_git(dir, &["tag", t]);
    }
}

/// A package's manifest, `name` and what it depends on.
fn org_manifest(name: &str, deps: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n{deps}")
}

/// MeadowBoot's prompt fetches a package of the meadow-lang organisation the
/// first time an entry `use`s it -- here from local repositories standing in
/// for the organisation, through the test-only `MEADOWBOOT_TEST_ORG_DIR`,
/// so that nothing reaches the network. What it fetched stays in its scratch
/// package and lock, for the next prompt to use with fetching off and the
/// repositories gone; a package another one depends on comes with it; a
/// name that is no package, or no package's shape, is said to be so and the
/// prompt goes on; `:deps`, `:update` and `:drop` keep them; and a prompt
/// started inside a project leaves the project's manifest alone.
#[test]
fn meadowboot_s_prompt_fetches_what_an_entry_uses_from_meadow_lang() {
    let root = meadow_scratch::scratch!("meadowboot-prompt-org-{}", std::process::id());
    let _ = std::fs::remove_dir_all(&root);
    let tmp = root.join("tmp");
    let home = root.join("home");
    let org = root.join("org");
    for d in [&tmp, &home, &org] {
        std::fs::create_dir_all(d).expect("a directory");
    }
    std::fs::write(org.join(".meadowboot-test-org"), "").expect("the marker");
    let org_url = org.to_string_lossy().replace('\\', "/");
    org_repo(
        &org,
        "Greet",
        &[
            ("Meadow.toml", &org_manifest("Greet", "")),
            (
                "src/Lib.mw",
                "@pub fun greet (n : String) : String = \"hello, ${n}\"\n",
            ),
        ],
        Some("v0.1.0"),
    );
    let shout = |bang: &str| {
        format!(
            "use Greet (greet)\nuse Std.String as S\n\n\
             @pub fun shout (n : String) : String = S.toUpper (greet n) ++ \"{bang}\"\n"
        )
    };
    let shout_manifest = org_manifest(
        "Shout",
        &format!("Greet = {{ git = \"{org_url}/Greet\", version = \"0.1.0\" }}\n"),
    );
    org_repo(
        &org,
        "Shout",
        &[("Meadow.toml", &shout_manifest), ("src/Lib.mw", &shout(""))],
        Some("v0.1.0"),
    );
    org_repo(
        &org,
        "Untagged",
        &[
            ("Meadow.toml", &org_manifest("Untagged", "")),
            ("src/Lib.mw", "@pub def answer : Int = 42\n"),
        ],
        None,
    );
    org_repo(
        &org,
        "Broken",
        &[
            ("Meadow.toml", &org_manifest("Broken", "")),
            ("src/Lib.mw", "@pub def broken : Int = \"not a number\"\n"),
        ],
        Some("v0.1.0"),
    );
    org_repo(
        &org,
        "Renamed",
        &[
            ("Meadow.toml", &org_manifest("Other", "")),
            ("src/Lib.mw", "@pub def other : Int = 1\n"),
        ],
        Some("v0.1.0"),
    );
    org_repo(
        &org,
        "NotAPackage",
        &[("README.md", "nothing to build\n")],
        None,
    );

    let prompt = |cwd: &Path, extra: &[(&str, &std::ffi::OsStr)], typed: &str| {
        let mut env: Vec<(&str, &std::ffi::OsStr)> = vec![
            ("MEADOW_HOME", home.as_os_str()),
            ("MEADOW_REPL_FETCH", std::ffi::OsStr::new("1")),
            ("MEADOWBOOT_TEST_ORG_DIR", org.as_os_str()),
        ];
        env.extend_from_slice(extra);
        let started = std::time::Instant::now();
        let (ended, out, err) = ColdPrompt::started_in(&tmp, cwd, &env).typed(typed.as_bytes());
        assert!(ended.success(), "{ended:?}\n{out}\n{err}");
        eprintln!("{typed:?}: {:.1?}", started.elapsed());
        (out, err)
    };
    let scratch = tmp.join("meadowboot-repl");
    let manifest = || std::fs::read_to_string(scratch.join("Meadow.toml")).unwrap_or_default();

    // The first `use`: fetched at its newest release, with what it depends
    // on, and said so.
    let (out, err) = prompt(&tmp, &[], "use Shout\nshout \"meadow\"\n:deps\n:q\n");
    assert!(
        err.contains(&format!("fetching Shout 0.1.0 from {org_url}/Shout")),
        "{err:?}"
    );
    assert!(out.contains("HELLO, MEADOW"), "{out:?}\n{err:?}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("Shout") && l.contains("0.1.0") && l.contains("/Shout")),
        "{out:?}"
    );
    assert!(
        manifest().contains(&format!(
            "Shout = {{ git = \"{org_url}/Shout\", version = \"0.1.0\" }}"
        )),
        "{}",
        manifest()
    );
    let lock = std::fs::read_to_string(scratch.join("Meadow.lock")).expect("a lock");
    assert!(lock.contains("name = \"Greet\""), "{lock}");
    let fetched = manifest();

    // Two prompts at once: one started before the other fetched a package
    // uses what that one fetched, without fetching it again, and leaves it
    // where it is.
    let both = vec![
        ("MEADOW_HOME", home.as_os_str()),
        ("MEADOWBOOT_TEST_ORG_DIR", org.as_os_str()),
        ("MEADOW_REPL_FETCH", std::ffi::OsStr::new("1")),
    ];
    let mut first_prompt = ColdPrompt::started_in(&tmp, &tmp, &both);
    first_prompt.type_line(b"1 + 1\n");
    first_prompt.wait_for("= 2");
    let (_, err) = prompt(&tmp, &[], "use Greet\n:q\n");
    assert!(err.contains("fetching Greet 0.1.0"), "{err:?}");
    assert!(manifest().contains("Greet = {"), "{}", manifest());
    let (ended, out, err) = first_prompt.typed(b"use Greet\ngreet \"b\"\n:deps\n:drop Greet\n:q\n");
    assert!(ended.success(), "{ended:?}\n{out}\n{err}");
    assert!(out.contains("hello, b"), "{out:?}\n{err:?}");
    assert!(!err.contains("fetching Greet"), "{err:?}");
    assert!(!err.contains("another name"), "{err:?}");
    assert!(out.contains("(dropped Greet)"), "{out:?}");
    assert_eq!(manifest(), fetched);

    // What is no package, or no package's name, is said so; nothing is
    // written; and the prompt goes on.
    let (out, err) = prompt(
        &tmp,
        &[],
        "use Nope\nuse Nope\nuse Bad'\nuse NotAPackage\nuse Broken\nuse Renamed\n1 + 1\n\
         :drop ../Evil\n:update Greet\n:q\n",
    );
    assert!(err.contains("no package `Nope` in meadow-lang"), "{err:?}");
    // A name found missing is not looked for again in the session.
    assert!(
        err.contains("looked for earlier in this session"),
        "{err:?}"
    );
    // A package that does not build, and one that is named otherwise than
    // its repository, are taken out again.
    assert!(err.contains("the packages did not build"), "{err:?}");
    assert!(err.contains("holds a package with another name"), "{err:?}");
    // A name the lexer takes for a module's, but no package has.
    assert!(err.contains("`Bad'` is not a name"), "{err:?}");
    assert!(
        err.contains(
            "no package `NotAPackage` in meadow-lang: its repository has no `Meadow.toml`"
        ),
        "{err:?}"
    );
    assert!(out.contains("= 2"), "{out:?}\n{err:?}");
    assert!(out.contains("`../Evil` is not a name"), "{out:?}");
    assert!(
        out.contains("`Greet` is not one of the prompt's packages"),
        "{out:?}"
    );
    assert_eq!(
        manifest(),
        fetched,
        "a failed fetch left the manifest changed"
    );

    // The next prompt uses what was fetched with fetching off and the
    // repositories gone: nothing is looked up for it.
    let away = root.join("org-away");
    std::fs::rename(&org, &away).expect("the repositories moved away");
    let off = std::ffi::OsStr::new("0");
    let (out, err) = prompt(
        &tmp,
        &[("MEADOW_REPL_FETCH", off)],
        "use Shout\nshout \"again\"\nuse Untagged\n:q\n",
    );
    std::fs::rename(&away, &org).expect("the repositories back");
    assert!(out.contains("HELLO, AGAIN"), "{out:?}\n{err:?}");
    assert!(!err.contains("fetching Shout"), "{err:?}");
    assert!(
        err.contains("fetching from meadow-lang is off (`MEADOW_REPL_FETCH=0`)"),
        "{err:?}"
    );

    // A repository with no release is pinned at its commit.
    // A lock left by a prompt that ended without giving it back -- its
    // process is gone -- is taken from it at once.
    let lock = scratch.join(".packages.lock");
    std::fs::create_dir_all(&lock).expect("a lock");
    // This machine's name as the prompt has it (`Org.hostName`).
    let host = std::env::var("COMPUTERNAME")
        .ok()
        .map(|h| h.trim().to_string())
        .or_else(|| {
            std::fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .map(|h| h.trim().to_string())
        })
        .or_else(|| {
            Command::new("uname")
                .arg("-n")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .unwrap_or_default();
    std::fs::write(lock.join("owner"), format!("999999999 {host}")).expect("its owner");
    let first = org_git(&org.join("Untagged"), &["rev-parse", "HEAD"]);
    let (out, err) = prompt(&tmp, &[], "use Untagged\nanswer\n:q\n");
    assert!(
        !err.contains("another prompt"),
        "a dead prompt's lock was waited for: {err:?}"
    );
    assert!(!lock.exists(), "the lock was not given back");
    assert!(
        err.contains(&format!("fetching Untagged {} from", &first[..9])),
        "{err:?}"
    );
    assert!(out.contains("= 42"), "{out:?}\n{err:?}");
    assert!(
        manifest().contains(&format!("rev = \"{first}\"")),
        "{}",
        manifest()
    );

    // `:update` moves each to its newest, `:drop` takes one out.
    org_commit(
        &org.join("Shout"),
        &[("src/Lib.mw", &shout("!"))],
        Some("v0.2.0"),
    );
    org_commit(
        &org.join("Untagged"),
        &[("src/Lib.mw", "@pub def answer : Int = 43\n")],
        None,
    );
    let second = org_git(&org.join("Untagged"), &["rev-parse", "HEAD"]);
    let (out, err) = prompt(
        &tmp,
        &[],
        "use Shout\n:update Shout\nuse Shout\nshout \"x\"\n:update\nuse Untagged\nanswer\n\
         :drop Untagged\n:drop Untagged\n:deps\n:q\n",
    );
    assert!(
        out.contains("updated Shout 0.1.0 -> 0.2.0"),
        "{out:?}\n{err:?}"
    );
    assert!(out.contains("the entries so far were forgotten"), "{out:?}");
    assert!(out.contains("HELLO, X!"), "{out:?}\n{err:?}");
    assert!(
        out.contains(&format!(
            "updated Untagged {} -> {}",
            &first[..9],
            &second[..9]
        )),
        "{out:?}\n{err:?}"
    );
    assert!(out.contains("= 43"), "{out:?}\n{err:?}");
    assert!(out.contains("(dropped Untagged)"), "{out:?}");
    assert!(
        out.contains("`Untagged` is not one of the prompt's packages"),
        "{out:?}"
    );
    let deps: Vec<&str> = out.lines().filter(|l| l.contains(&org_url)).collect();
    assert!(
        deps.len() == 1 && deps[0].starts_with("Shout") && deps[0].contains("0.2.0"),
        "{deps:?}\n{out}"
    );
    assert!(!manifest().contains("Untagged"), "{}", manifest());

    // A prompt started inside a project fetches into its own scratch
    // package, never into the project.
    let project = root.join("Project");
    colour_package(&project, "Project", "fun main () = println \"mine\"\n");
    let before = std::fs::read_to_string(project.join("Meadow.toml")).expect("its manifest");
    let (out, err) = prompt(&project, &[], "use Shout\nshout \"p\"\nuse Hex\n:q\n");
    assert!(out.contains("HELLO, P!"), "{out:?}\n{err:?}");
    assert!(err.contains("no package `Hex` in meadow-lang"), "{err:?}");
    assert_eq!(
        std::fs::read_to_string(project.join("Meadow.toml")).expect("its manifest"),
        before
    );
    assert!(!project.join("Meadow.lock").exists());
}

/// What `meadowboot dap`, told `CLICOLOR_FORCE`, writes for a session that
/// launches the package at `root` -- initialized, launched and, unless the
/// launch is refused, run to its end -- before it is told to disconnect.
fn dap_session(root: &Path) -> String {
    use std::io::{Read, Write};
    let message = |seq: u32, command: &str, arguments: serde_json::Value| {
        let body = serde_json::json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": arguments,
        })
        .to_string();
        format!("Content-Length: {}\r\n\r\n{body}", body.len())
    };
    // The program runs on Glade, through `meadow-host`, as an editor's
    // session runs it: the CEK machine's debugger has no `Process` to ask.
    let mut child = coloured_command(&["dap"], Colour::Forced)
        .env("MEADOW_HOST", meadow_host())
        .env_remove("MEADOW")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the adapter starts");
    let mut stdout = child.stdout.take().expect("its output");
    let (tx, said) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0
                || tx
                    .send(String::from_utf8_lossy(&buf[..n]).into_owned())
                    .is_err()
            {
                return;
            }
        }
    });
    let mut stdin = child.stdin.take().expect("its input");
    let requests = [
        message(
            1,
            "initialize",
            serde_json::json!({ "adapterID": "meadow", "linesStartAt1": true }),
        ),
        message(
            2,
            "launch",
            serde_json::json!({ "program": root.display().to_string(), "stopOnEntry": false }),
        ),
        message(3, "configurationDone", serde_json::json!({})),
    ]
    .concat();
    stdin.write_all(requests.as_bytes()).expect("the requests");
    stdin.flush().expect("the requests");
    // Until the program ends, stops or is refused a launch: the input stays
    // open meanwhile, since an adapter whose input ends stops what it runs.
    let mut out = String::new();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(900);
    while !(out.contains("\"terminated\"")
        || out.contains("\"stopped\"")
        || out.contains("\"success\":false"))
    {
        let left = until.saturating_duration_since(std::time::Instant::now());
        match said.recv_timeout(left) {
            Ok(text) => out.push_str(&text),
            Err(_) => break,
        }
    }
    let _ = stdin.write_all(message(4, "disconnect", serde_json::json!({})).as_bytes());
    drop(stdin);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let _ = child.kill();
    let _ = child.wait();
    while let Ok(text) = said.try_recv() {
        out.push_str(&text);
    }
    out
}

/// A debug adapter writes for an editor, which draws no escapes: under
/// `CLICOLOR_FORCE` too, what it says -- here the error a launch is refused
/// with, which is the build's own drawing, made by another run of MeadowBoot
/// -- has no colour in it, raw or escaped as JSON writes it. And that is the
/// run's to be told, not the program's: what is debugged runs in the
/// adapter's process, and sees the environment it was started with, as it
/// does under `meadow run`.
#[test]
fn a_debug_adapter_says_nothing_coloured_whatever_it_is_told() {
    let dir = meadow_scratch::scratch!("meadowboot-colour-dap-{}", std::process::id());
    let refused = dir.join("Td");
    colour_package(
        &refused,
        "Td",
        "fun main () = println (show (1 == 1 == True))\n",
    );
    let out = dap_session(&refused);
    assert!(out.contains("did not compile"), "no refusal in:\n{out}");
    assert!(out.contains("does not group"), "no drawing in:\n{out}");
    assert!(
        !out.contains('\x1b') && !out.to_lowercase().contains("\\u001b"),
        "colour in what the adapter said:\n{out:?}"
    );

    let told = dir.join("Tv");
    colour_package(
        &told,
        "Tv",
        "use Std.Process (getEnv)\n\n\
         fun main () = println \"force=${show (getEnv \"CLICOLOR_FORCE\")} no=${show (getEnv \"NO_COLOR\")}\"\n",
    );
    let out = dap_session(&told);
    assert!(
        out.contains(r#"force=Just(\"1\")"#),
        "the program was not told CLICOLOR_FORCE:\n{out}"
    );
    assert!(
        out.contains("no=None"),
        "the program was told NO_COLOR:\n{out}"
    );
}

// --- the syntax tree, as JSON ---------------------------------------------------

/// `meadowboot syntax --json`: one source's lossless syntax tree, as the
/// `meadow-syntax/1` format `bootstrap/src/Outline.mw` describes, for an
/// editor that shows a file as it is. What is checked here is what that
/// format promises: every byte of every source in the repository is in
/// exactly one leaf, in order; the spans nest and follow on; the ids of the
/// top-level declarations are what their syntax says; and what is wrong in a
/// source is said, the tree still written.
mod syntax_json {
    use super::{meadow, meadowboot_exe, plain_command, repo};
    use serde_json::Value;
    use std::collections::{BTreeSet, HashSet};
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Output, Stdio};

    /// The kinds the format has besides the grammar's rules and tokens.
    const OWN_KINDS: &[&str] = &["whitespace", "comment", "Unknown", "ErrorNode"];

    /// The format's version, which goes up whenever `PINNED` changes: the
    /// two are pinned together, the list by its fingerprint, so that one
    /// changed without the other fails `syntax_kinds_are_pinned`.
    const FORMAT: &str = "meadow-syntax/1";
    const PINNED_FINGERPRINT: (&str, u64) = ("meadow-syntax/1", 0x576221e8e755b8ff);

    /// Every rule and token name of `bootstrap/src/Syntax.mw`, as of
    /// `meadow-syntax/1`. A tree's kinds are these names, and whoever reads
    /// the output matches on them: renaming one is a new version of the
    /// format. When this list has to change, raise `syntaxFormat` in
    /// `Outline.mw` and `FORMAT` above with it.
    const PINNED: &str = "\
AndE AndTail AnySeg Annot Arg ArgPath ArgSeg Arm ArrE ArrParam ArrPat Arrow AsExpr AsTail AssocDecl \
AssocEff AssocEffValue AssocValue Atom Attr AttrArgs AttrName BackPipe Base Body Bound BraceE \
BraceGroup BraceItem BraceTail BraceTailBody BrackBody BrackE BrackGroup BrackParam BrackPat \
BrackPatBody BrackPatTail BrackTail Clause ClosedAtom ClosedPrim CommaItem CommaPat Complete \
CompleteName ConPat ConsTail DataDecl Decl DefItem Elem EffAnnot EffRow EffectAlias EffectBody \
EffectDecl Expr FieldTail FieldTy FieldValue File FixOp Fixity FunBind FunItem Group Guard HArm \
HandleE Head HeadRow HeadTy Hole HoleE IfE Implies ImplDecl InfixOp InfixTail InnerAttr InterpE \
InterpMid Item LamE LetBind LetE ListPatTail ListTail LitE LowAtom MacAtom MacCall MacPath \
MacroDecl MacroRule MatchE Member Meta MetaRest MetaValue ModDecl NullCon OpName OpRef OpenPrim \
OpenTail Operand Ops OrE OrTail PAtom PField PFieldValue Param Parg Paren ParenAnnot ParenGroup \
ParenOp Pat PatBind PatParen PatternDecl PatternForm Pipe PipeL QualAtom QualHead QualTail \
RangeTail RecPat RecTy RecordDecl RowBraces RowLabel RowTail Seg SemiItem SemiPat SynBuilder \
Synonym Supers TArray TAtom TBrack TCon THead TParen TQual TailExpr TraitDecl Tt TtToken Type TypeDecl \
UpdBare UpdBares UpdField UpdFields UpdSet UpdValue UseAlias UseDecl UseGlob UseItem UseName \
UseNames UsePath VarE Variant VecPatTail VecTail Vid ViewTail WhereBounds \
And As At Backslash Backtick Bang Bar Caret Char ColonColon Colon Comma ConOpIdent Data DebugFmt \
DeclBang Def Dollar DotStar DoublePeriod DoublePeriodEq Effect Else Eq EqEq Error FatArrow Fun \
Geq Gt Handle Hash If Impl In Infix Infixl Infixr InnerAt Int InterpEnd InterpMid InterpStart \
LArrow LBrace LBrack LParen LPipe Leq Let LineLower LineUpper LowerIdent Lt MacLower MacUpper \
Macro Match Minus Mod Neq OpIdent Or Pattern Percent Period Plus RArrow RBrace RBrack RParen \
RPipe Real Rec Record SemiColon Slash Star Str Subtrait Then Trait Type UpperIdent Use \
Where Wildcard With";

    fn pinned() -> BTreeSet<String> {
        PINNED.split_whitespace().map(str::to_string).collect()
    }

    /// FNV-1a of the pinned names, sorted, a space between each.
    fn fingerprint(names: &BTreeSet<String>) -> u64 {
        let joined = names.iter().cloned().collect::<Vec<_>>().join(" ");
        joined.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
    }

    /// The rule names of `Syntax.mw`'s grammar and the names of its tokens'
    /// kinds, read off the source as `syntax!` reads them: a rule is a line
    /// `Name = …` in `grammar`; a token's kind is the constructor its pattern
    /// starts with, or the name it is given with `as`, and a `context`
    /// token's is its quoted name in capitals, `line_lower` as `LineLower`.
    fn grammar_names() -> BTreeSet<String> {
        let text =
            std::fs::read_to_string(repo().join("bootstrap/src/Syntax.mw")).expect("the grammar");
        let mut names = BTreeSet::new();
        let mut block = "";
        for line in text.lines() {
            let t = line.trim();
            if t.starts_with("tokens {") {
                block = "tokens";
                continue;
            }
            if t.starts_with("context {") {
                block = "context";
                continue;
            }
            if t.starts_with("grammar {") {
                block = "grammar";
                continue;
            }
            if t == "}" && block != "grammar" {
                block = "";
                continue;
            }
            match block {
                "tokens" if t.starts_with('"') => {
                    let after_quote = t[1..].find('"').map(|i| &t[i + 2..]).unwrap_or("");
                    let name = if let Some(rest) = after_quote.trim().strip_prefix("as ") {
                        rest.split_whitespace().next().unwrap_or("")
                    } else {
                        after_quote
                            .trim()
                            .trim_start_matches('=')
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                    };
                    names.insert(name.trim_end_matches(',').to_string());
                }
                "context" if t.starts_with('"') => {
                    let quoted = t[1..].split('"').next().unwrap_or("");
                    let name: String = quoted
                        .split('_')
                        .map(|w| {
                            let mut cs = w.chars();
                            cs.next()
                                .map(|c| c.to_uppercase().chain(cs).collect::<String>())
                                .unwrap_or_default()
                        })
                        .collect();
                    names.insert(name);
                }
                "grammar" => {
                    let mut words = t.split_whitespace();
                    if let (Some(rule), Some("=")) = (words.next(), words.next())
                        && rule.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && rule.chars().all(|c| c.is_ascii_alphanumeric())
                        && line.starts_with("    ")
                        && !line.starts_with("     ")
                    {
                        names.insert(rule.to_string());
                    }
                }
                _ => {}
            }
        }
        names
    }

    /// The format pins the grammar's names: a rule or a token renamed fails
    /// here until the format's version goes up with the list above.
    #[test]
    fn syntax_kinds_are_pinned() {
        let ours = grammar_names();
        let pinned = pinned();
        let added: Vec<_> = ours.difference(&pinned).collect();
        let gone: Vec<_> = pinned.difference(&ours).collect();
        assert!(
            added.is_empty() && gone.is_empty(),
            "the grammar's names are not those `{FORMAT}` pins: new {added:?}, gone {gone:?}. \
             A kind is part of the format: raise `syntaxFormat` in `bootstrap/src/Outline.mw` \
             and `FORMAT` here, and update `PINNED`"
        );
        // The list and the version go together: a list changed is a new
        // version, and the version is what MeadowBoot writes.
        assert_eq!(
            PINNED_FINGERPRINT,
            (FORMAT, fingerprint(&pinned)),
            "`PINNED` changed: a kind list is a version of the format. Raise \
             `syntaxFormat` in `bootstrap/src/Outline.mw` and `FORMAT` here, and pin \
             the new list's fingerprint with the new version"
        );
        let v = tree_of("Version.mw", "def x = 1\n");
        assert_eq!(
            v["format"], FORMAT,
            "what MeadowBoot writes is not the version pinned"
        );
    }

    /// `meadowboot syntax` with `args`, `input` on its standard input.
    fn run(args: &[&OsStr], input: Option<&[u8]>) -> Output {
        let mut c = plain_command(meadowboot_exe());
        c.arg("syntax").args(args);
        c.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().expect("MeadowBoot runs");
        if let Some(bytes) = input {
            let mut stdin = child.stdin.take().expect("its input");
            stdin.write_all(bytes).expect("the source is written");
        }
        child.wait_with_output().expect("MeadowBoot runs")
    }

    /// `bytes` as JSON, however deep: a tree nests a level a rule, and an
    /// expression is a dozen rules deep, so a source's tree is often deeper
    /// than the 128 levels `serde_json` reads by default. Read on a thread
    /// with room for that.
    fn parsed(bytes: &[u8]) -> Result<Value, String> {
        std::thread::scope(|s| {
            std::thread::Builder::new()
                .stack_size(256 << 20)
                .spawn_scoped(s, || {
                    use serde::Deserialize;
                    let mut de = serde_json::Deserializer::from_slice(bytes);
                    de.disable_recursion_limit();
                    let v = Value::deserialize(&mut de).map_err(|e| e.to_string())?;
                    de.end().map_err(|e| e.to_string())?;
                    Ok(v)
                })
                .expect("a thread")
                .join()
                .expect("the JSON is read")
        })
    }

    fn json_of(out: &Output, what: &str) -> Value {
        assert!(
            out.status.success(),
            "`meadowboot syntax` failed for {what}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        parsed(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "`meadowboot syntax` wrote no JSON for {what}: {e}\n{}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }

    /// The tree of `source`, given on standard input and named `name`.
    fn tree_of(name: &str, source: &str) -> Value {
        let len = source.len().to_string();
        let out = run(
            &[
                "--json".as_ref(),
                "--stdin".as_ref(),
                len.as_ref(),
                name.as_ref(),
            ],
            Some(source.as_bytes()),
        );
        let v = json_of(&out, name);
        let problems = problems_of(source.as_bytes(), name, &v);
        assert!(problems.is_empty(), "{name}:\n{}", problems.join("\n"));
        v
    }

    fn span_of(v: &Value) -> Option<(usize, usize)> {
        let s = v.get("span")?.as_array()?;
        Some((s.first()?.as_u64()? as usize, s.get(1)?.as_u64()? as usize))
    }

    /// What is wrong with `v` as the tree of `source`: each thing the format
    /// promises and it does not keep.
    fn problems_of(source: &[u8], name: &str, v: &Value) -> Vec<String> {
        let mut problems = Vec::new();
        if v["format"] != FORMAT {
            problems.push(format!("format is {}", v["format"]));
        }
        if v["file"] != name {
            problems.push(format!("file is {}", v["file"]));
        }
        if v["bytes"].as_u64() != Some(source.len() as u64) {
            problems.push(format!("bytes is {}, not {}", v["bytes"], source.len()));
        }
        for e in v["errors"].as_array().into_iter().flatten() {
            match span_of(e) {
                Some((a, b)) if a <= b && b <= source.len() => {}
                _ => problems.push(format!("an error's span is wrong: {e}")),
            }
            if !e["message"].is_string() {
                problems.push(format!("an error has no message: {e}"));
            }
        }
        let tree = &v["tree"];
        if tree["kind"] != "File" || span_of(tree) != Some((0, source.len())) {
            problems.push(format!(
                "the root is {} over {:?}",
                tree["kind"],
                span_of(tree)
            ));
        }
        let mut text = Vec::new();
        walk(source, tree, &mut text, &mut problems);
        if text != source {
            let at = text
                .iter()
                .zip(source)
                .position(|(a, b)| a != b)
                .unwrap_or(text.len().min(source.len()));
            problems.push(format!(
                "the leaves are not the file: they differ at byte {at} ({} bytes, not {})",
                text.len(),
                source.len()
            ));
        }
        problems.truncate(10);
        problems
    }

    fn walk(source: &[u8], v: &Value, text: &mut Vec<u8>, problems: &mut Vec<String>) {
        let Some(kind) = v["kind"].as_str() else {
            problems.push(format!("no kind: {v}"));
            return;
        };
        let Some((from, to)) = span_of(v) else {
            problems.push(format!("no span: {kind}"));
            return;
        };
        if let Some(children) = v.get("children").and_then(Value::as_array) {
            if v.get("text").is_some() {
                problems.push(format!("{kind} at {from} has children and text"));
            }
            let mut at = from;
            for c in children {
                match span_of(c) {
                    Some((a, b)) if a == at && a <= b => at = b,
                    s => problems.push(format!(
                        "{} at {s:?} in {kind} {from}..{to} does not follow on from {at}",
                        c["kind"]
                    )),
                }
                walk(source, c, text, problems);
            }
            if at != to {
                problems.push(format!("{kind} {from}..{to} ends at {at}"));
            }
        } else {
            let Some(t) = v["text"].as_str() else {
                problems.push(format!("{kind} at {from} has neither children nor text"));
                return;
            };
            if source.get(from..to) != Some(t.as_bytes()) {
                problems.push(format!("{kind} {from}..{to} is not its text {t:?}"));
            }
            text.extend_from_slice(t.as_bytes());
            let trivia = v.get("trivia") == Some(&Value::Bool(true));
            let ok = match kind {
                "whitespace" => {
                    trivia && !t.is_empty() && t.bytes().all(|b| b" \t\r\n".contains(&b))
                }
                "comment" => trivia && t.starts_with("--") && !t.contains('\n'),
                "Unknown" => trivia,
                _ => !trivia && v.get("trivia").is_none(),
            };
            if !ok {
                problems.push(format!("{kind} {t:?} at {from} is not what its kind says"));
            }
        }
    }

    /// Every kind under `v`.
    fn kinds(v: &Value, out: &mut BTreeSet<String>) {
        if let Some(k) = v["kind"].as_str() {
            out.insert(k.to_string());
        }
        for c in v["children"].as_array().into_iter().flatten() {
            kinds(c, out);
        }
    }

    /// The top-level declarations' ids and roles, in order.
    fn ids(v: &Value) -> Vec<(String, String)> {
        v["tree"]["children"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["kind"] == "Decl")
            .map(|c| {
                (
                    c["id"].as_str().unwrap_or("").to_string(),
                    c["role"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    /// Every node with an id under `v`, as `id role`, in order.
    fn all_ids(v: &Value, out: &mut Vec<String>) {
        if let Some(id) = v["id"].as_str() {
            out.push(
                format!("{id} {}", v["role"].as_str().unwrap_or(""))
                    .trim_end()
                    .to_string(),
            );
        }
        for c in v["children"].as_array().into_iter().flatten() {
            all_ids(c, out);
        }
    }

    /// Every `.mw` file in the repository: what a build or an editor wrote
    /// left out.
    pub(super) fn every_source() -> Vec<PathBuf> {
        fn go(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            entries.sort();
            for p in entries {
                let name = p.file_name().and_then(OsStr::to_str).unwrap_or("");
                if p.is_dir() {
                    if name == "target" || name == "node_modules" || name.starts_with('.') {
                        continue;
                    }
                    go(&p, out);
                } else if name.ends_with(".mw") {
                    out.push(p);
                }
            }
        }
        let mut out = Vec::new();
        go(&repo(), &mut out);
        out
    }

    /// Every source in the repository round-trips: its tree's leaves are the
    /// file, byte for byte, its spans nest and follow on, its kinds are the
    /// pinned ones, and -- where it has nothing wrong -- each top-level
    /// declaration has an id, no two the same but a signature's and its
    /// definition's.
    #[test]
    fn every_source_round_trips_through_meadowboot_syntax() {
        let files: Vec<PathBuf> = every_source();
        assert!(files.len() > 150, "only {} sources found", files.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
        let found =
            std::sync::Mutex::new((Vec::<String>::new(), BTreeSet::<String>::new(), 0usize));
        std::thread::scope(|s| {
            for _ in 0..jobs {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(path) = files.get(i) else { break };
                        let source = std::fs::read(path).expect("a source");
                        let name = path.display().to_string();
                        let out = run(&["--json".as_ref(), path.as_os_str()], None);
                        let mut bad = Vec::new();
                        let mut seen = BTreeSet::new();
                        // A source that is not UTF-8 is refused, as the
                        // format says, and nothing is written.
                        if std::str::from_utf8(&source).is_err() {
                            if out.status.code() != Some(1) || !out.stdout.is_empty() {
                                bad.push(format!("not UTF-8, and not refused: {:?}", out.status));
                            }
                            let mut found = found.lock().unwrap();
                            found.2 += 1;
                            if !bad.is_empty() {
                                found.0.push(format!("{name}:\n  {}", bad.join("\n  ")));
                            }
                            continue;
                        }
                        match parsed(&out.stdout) {
                            Err(e) if out.status.success() => bad.push(format!("not JSON: {e}")),
                            Err(_) => bad
                                .push(format!("failed: {}", String::from_utf8_lossy(&out.stderr))),
                            Ok(v) => {
                                bad.extend(problems_of(&source, &name, &v));
                                kinds(&v["tree"], &mut seen);
                                let clean = v["errors"].as_array().is_some_and(|e| e.is_empty());
                                if clean {
                                    for (id, _) in ids(&v) {
                                        if id.is_empty() {
                                            bad.push("a declaration has no id".to_string());
                                        }
                                    }
                                    // Every id, members' too, once a role.
                                    let mut every = Vec::new();
                                    all_ids(&v["tree"], &mut every);
                                    let mut once = HashSet::new();
                                    for id in every {
                                        if !once.insert(id.clone()) {
                                            bad.push(format!("`{id}` twice"));
                                        }
                                    }
                                }
                            }
                        }
                        let mut found = found.lock().unwrap();
                        found.1.extend(seen);
                        if !bad.is_empty() {
                            found.0.push(format!("{name}:\n  {}", bad.join("\n  ")));
                        }
                    }
                });
            }
        });
        let (bad, seen, not_utf8) = found.into_inner().unwrap();
        eprintln!(
            "{} sources, {not_utf8} of them not UTF-8 and refused",
            files.len()
        );
        assert!(
            bad.is_empty(),
            "{} of {} sources:\n\n{}",
            bad.len(),
            files.len(),
            bad.iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n\n")
        );
        let known: BTreeSet<String> = pinned()
            .into_iter()
            .chain(OWN_KINDS.iter().map(|k| k.to_string()))
            .collect();
        let unknown: Vec<_> = seen.difference(&known).collect();
        assert!(
            unknown.is_empty(),
            "kinds the format does not have: {unknown:?}"
        );
        for k in [
            "File",
            "Decl",
            "FunItem",
            "Vid",
            "LowerIdent",
            "whitespace",
            "comment",
        ] {
            assert!(seen.contains(k), "no `{k}` anywhere: {seen:?}");
        }
    }

    /// The leaves of `v`, in order, as `kind text`.
    fn leaves(v: &Value, out: &mut Vec<String>) {
        if let Some(t) = v["text"].as_str() {
            out.push(format!("{} {t:?}", v["kind"].as_str().unwrap_or("")));
        }
        for c in v["children"].as_array().into_iter().flatten() {
            leaves(c, out);
        }
    }

    /// Comments are trivia leaves of their own, beside the whitespace around
    /// them, in the node that was open when they were read: those before a
    /// declaration are the file's. A line ends before its `\r\n`.
    #[test]
    fn comments_before_a_declaration_are_leaves_of_their_own() {
        let source = "-- greeting\r\n-- more\n\n@pub fun main () = () -- after\n";
        let v = tree_of("Main.mw", source);
        let top = v["tree"]["children"].as_array().expect("children");
        let first: Vec<String> = top
            .iter()
            .take(5)
            .map(|c| format!("{} {} {:?}", c["kind"], c["span"], c["text"].as_str()))
            .collect();
        assert_eq!(
            first,
            [
                r#""comment" [0,11] Some("-- greeting")"#,
                r#""whitespace" [11,13] Some("\r\n")"#,
                r#""comment" [13,20] Some("-- more")"#,
                r#""whitespace" [20,22] Some("\n\n")"#,
                r#""Decl" [22,43] None"#,
            ]
        );
        assert_eq!(top[4]["id"], "value:main");
        assert_eq!(top[4]["role"], "definition");
        let mut all = Vec::new();
        leaves(&v["tree"], &mut all);
        assert!(
            all.contains(&r#"comment "-- after""#.to_string()),
            "{all:?}"
        );
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        // Meadow has no block comments: `{-` is two tokens.
        let v = tree_of("Block.mw", "{- x -}\n");
        let mut all = Vec::new();
        leaves(&v["tree"], &mut all);
        assert!(!all.iter().any(|l| l.starts_with("comment")), "{all:?}");
    }

    /// A source that does not parse still has its tree, every byte of it,
    /// with what is wrong said at where it is; and it is written with
    /// status 0.
    #[test]
    fn a_parse_error_is_said_and_the_tree_still_written() {
        let source = "fun f x = )\nfun g = 1\n";
        let v = tree_of("Wrong.mw", source);
        let errors = v["errors"].as_array().expect("errors");
        assert!(!errors.is_empty(), "no error said");
        assert!(
            errors
                .iter()
                .all(|e| span_of(e).is_some_and(|(a, _)| a >= 10)),
            "{errors:?}"
        );
        let mut seen = BTreeSet::new();
        kinds(&v["tree"], &mut seen);
        assert!(seen.contains("ErrorNode"), "{seen:?}");
        // The declaration after it is read as it would be anyway.
        assert!(
            ids(&v).contains(&("value:g".to_string(), "definition".to_string())),
            "{:?}",
            ids(&v)
        );
    }

    /// What the lexer cannot read is a leaf of its own, `Error`, and its
    /// problem one of the errors, spanning what it covers.
    #[test]
    fn a_lex_error_is_a_leaf_and_an_error() {
        let source = "def s = 1\ndef t = \"never closed\n";
        let v = tree_of("Lex.mw", source);
        let errors = v["errors"].as_array().expect("errors");
        let unclosed = errors
            .iter()
            .find(|e| e["message"] == "this string is never closed")
            .unwrap_or_else(|| panic!("{errors:?}"));
        assert_eq!(span_of(unclosed), Some((18, source.len())));
        let mut all = Vec::new();
        leaves(&v["tree"], &mut all);
        assert!(
            all.contains(&r#"Error "\"never closed\n""#.to_string()),
            "{all:?}"
        );
        let v = tree_of("Char.mw", "def c = 1 \u{7}\n");
        let errors = v["errors"].as_array().expect("errors");
        assert_eq!(span_of(&errors[0]), Some((10, 11)), "{errors:?}");
        assert_eq!(errors[0]["message"], "Invalid token: \u{7}");
        let mut all = Vec::new();
        leaves(&v["tree"], &mut all);
        assert!(all.contains(&r#"Error "\u{7}""#.to_string()), "{all:?}");
    }

    /// Ids from syntax alone: a namespace and a name, a pattern's names, an
    /// impl's trait and types, the text of what has no name; a signature's
    /// shared with its definition's, a key met again numbered; members under
    /// their declaration's.
    #[test]
    fn declarations_have_ids_from_their_syntax() {
        let source = "\
use Std.Maybe
use Std.Collections.Vector as V
mod Lex
fun f : Int -> Int
fun f x = x
def (a, { b, c = d }) = (1, { b = 2, c = 3 })
@pub data Shape = Circle Int | Square Int
record Point = { x : Int }
type Name = String
impl Show (List   a) where Show a {
  fun show xs = \"\"
}
effect Ask { ask : () -> Int }
trait Pretty a { fun pretty : a -> String }
fun g = 1
fun g = 2
infixl 6 <+>, (<->)
fun (<+>) a b = a
macro twice | ($e) -> ($e)
twice! (1)
pattern Zero = 0
";
        let v = tree_of("Ids.mw", source);
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        let mut got = Vec::new();
        all_ids(&v["tree"], &mut got);
        assert_eq!(
            got,
            [
                "use:Std.Maybe",
                "use:Std.Collections.Vector as V",
                "mod:Lex",
                "value:f signature",
                "value:f definition",
                "value:a,b,d definition",
                "type:Shape",
                "type:Shape/Circle",
                "type:Shape/Square",
                "type:Point",
                "type:Point/x",
                "type:Name",
                "impl:Show (List a)",
                "impl:Show (List a)/show definition",
                "effect:Ask",
                "effect:Ask/ask",
                "trait:Pretty",
                "trait:Pretty/pretty signature",
                "value:g definition",
                "value:g#2 definition",
                "infixl:<+>,<->",
                "value:(<+>) definition",
                "macro:twice",
                "call:twice",
                "pattern:Zero",
            ]
        );
        // However they are spaced, the same tokens are the same ids.
        let spaced = |source: &str| {
            let v = tree_of("Spaced.mw", source);
            assert!(
                v["errors"].as_array().unwrap().is_empty(),
                "{}",
                v["errors"]
            );
            let mut got = Vec::new();
            all_ids(&v["tree"], &mut got);
            got
        };
        let canonical = [
            "use:Std.Maybe (a, b)",
            "use:Std.Maybe.Maybe.*",
            "use:Lingua (cli!, Name)",
            "impl:Show (List a) Int",
            "impl:Show (List a) Int/show definition",
            "impl:Rows #[a] { St s | e }",
            "call:Lingua.cli",
        ];
        assert_eq!(
            spaced(
                "use Std.Maybe(a,b)\nuse Std.Maybe . Maybe .*\nuse Lingua ( cli!,Name )\n\
                 impl Show( List a )Int {\n  fun show x = \"\"\n}\n\
                 impl Rows #[ a ] {St s|e} {}\nLingua.cli! {}\n"
            ),
            canonical
        );
        assert_eq!(
            spaced(
                "use Std.Maybe (a, b)\nuse Std.Maybe.Maybe.*\nuse Lingua (cli!, Name)\n\
                 impl Show (List a) Int {\n  fun show x = \"\"\n}\n\
                 impl Rows #[a] { St s | e } {}\nLingua.cli! {}\n"
            ),
            canonical
        );
    }

    /// Spans are bytes, not characters, and the text is the source's own,
    /// escaped as JSON escapes it.
    #[test]
    fn spans_are_bytes_and_text_is_escaped() {
        let source = "-- héllo ✓\ndef s = \"naïve \\\"q\\\" \\\\ \t✓\"\n";
        let v = tree_of("Utf8.mw", source);
        assert_eq!(v["bytes"], source.len());
        let top = v["tree"]["children"].as_array().expect("children");
        assert_eq!(top[0]["kind"], "comment");
        assert_eq!(span_of(&top[0]), Some((0, "-- héllo ✓".len())));
        let mut all = Vec::new();
        leaves(&v["tree"], &mut all);
        let string = format!("Str {:?}", "\"naïve \\\"q\\\" \\\\ \t✓\"");
        assert!(all.contains(&string), "{all:?}");
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
    }

    /// A file and the same text on standard input are the same tree; a file
    /// that cannot be read, or input that ends early, is a failure.
    #[test]
    fn a_file_and_its_text_on_standard_input_are_one_tree() {
        let path = repo().join("bootstrap/src/Outline.mw");
        let source = std::fs::read(&path).expect("a source");
        let name = path.display().to_string();
        let from_file = json_of(&run(&[path.as_os_str()], None), "the file");
        let len = source.len().to_string();
        let from_input = json_of(
            &run(
                &["--stdin".as_ref(), len.as_ref(), path.as_os_str()],
                Some(&source),
            ),
            "its text",
        );
        assert_eq!(from_file, from_input);
        assert!(problems_of(&source, &name, &from_file).is_empty());
        let missing = run(&[repo().join("no-such-file.mw").as_os_str()], None);
        assert!(!missing.status.success());
        let short = run(
            &["--stdin".as_ref(), "100".as_ref(), "x.mw".as_ref()],
            Some(b"fun f = 1"),
        );
        assert_eq!(short.status.code(), Some(1));
        assert!(short.stdout.is_empty());
        // A count too big for an `Int` is refused, not read wrapped round.
        for n in [
            "-1",
            "-100",
            "18446744073709551616",
            "18446744073709551626",
            "010",
        ] {
            let negative = run(
                &["--stdin".as_ref(), n.as_ref(), "x.mw".as_ref()],
                Some(b""),
            );
            assert_eq!(negative.status.code(), Some(2), "--stdin {n}");
            assert!(negative.stdout.is_empty());
        }
        let empty = json_of(
            &run(
                &["--stdin".as_ref(), "0".as_ref(), "x.mw".as_ref()],
                Some(b""),
            ),
            "nothing",
        );
        assert_eq!(empty["bytes"], 0);
    }

    /// The count is read where `cli!` reads it: written `--stdin=N` as well
    /// as `--stdin N`, and never from after a `--`, where a file may be
    /// named `--stdin`. A count over the most `--stdin` reads is refused
    /// before any input is, and one under it is not.
    #[test]
    fn the_count_is_read_as_the_command_line_gives_it() {
        let source = b"fun f = 1\n";
        let len = source.len().to_string();
        let inline = format!("--stdin={len}");
        let cases: [&[&str]; 4] = [
            &[&inline, "--", "--stdin"],
            &["--stdin", &len, "--", "--stdin"],
            &["--stdin", &len, "--", "--stdin=5"],
            &["--json", &inline, "--", "--"],
        ];
        for args in cases {
            let args: Vec<&OsStr> = args.iter().map(|a| a.as_ref()).collect();
            let v = json_of(&run(&args, Some(source)), &format!("{args:?}"));
            assert_eq!(
                v["file"],
                *args.last().unwrap().to_str().unwrap(),
                "{args:?}"
            );
            assert_eq!(v["bytes"], source.len(), "{args:?}");
        }
        let over = run(
            &["--stdin".as_ref(), "67108865".as_ref(), "x.mw".as_ref()],
            Some(b""),
        );
        assert_eq!(over.status.code(), Some(2));
        assert!(over.stdout.is_empty());
        assert!(String::from_utf8_lossy(&over.stderr).contains("at most 67108864"));
        let most = run(
            &["--stdin".as_ref(), "67108864".as_ref(), "x.mw".as_ref()],
            Some(source),
        );
        assert_eq!(
            most.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&most.stderr)
        );
        assert!(String::from_utf8_lossy(&most.stderr).contains("ended after 10 of 67108864"));
    }

    /// Input longer than the chunk `--stdin` reads at once is read whole,
    /// and checked whole: a character across a chunk's end is read as it is,
    /// and one that is not UTF-8 there, or past the first chunk, is refused.
    #[test]
    fn input_longer_than_a_chunk_is_read_whole() {
        const CHUNK: usize = 65536;
        let filled = |at: usize| {
            let mut s = b"-- ".to_vec();
            s.resize(at, b'a');
            s
        };
        for at in [
            CHUNK - 3,
            CHUNK - 2,
            CHUNK - 1,
            CHUNK,
            2 * CHUNK - 1,
            3 * CHUNK + 1,
        ] {
            let mut s = String::from_utf8(filled(at)).unwrap();
            s.push('\u{1F600}');
            s.push_str("\u{E9}\ndef x = 1\n");
            let v = tree_of(&format!("Long{at}.mw"), &s);
            assert_eq!(v["bytes"], s.len(), "a character at {at}");
        }
        let mut refused = Vec::new();
        for at in [CHUNK - 3, CHUNK - 2, CHUNK - 1] {
            // A character begun before the chunk's end and cut short after it.
            let mut b = filled(at);
            b.extend_from_slice(b"\xf0\x9f\x98A\n");
            refused.push(b);
        }
        let mut late = filled(CHUNK + 10);
        late.extend_from_slice(b"\xff\n");
        refused.push(late);
        let mut last = filled(2 * CHUNK);
        last.push(0xc3);
        refused.push(last);
        for bytes in refused {
            let len = bytes.len().to_string();
            let out = run(
                &["--stdin".as_ref(), len.as_ref(), "t.mw".as_ref()],
                Some(&bytes),
            );
            assert_eq!(out.status.code(), Some(1), "{} bytes", bytes.len());
            assert!(out.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("not UTF-8"),
                "{} bytes",
                bytes.len()
            );
        }
    }

    /// Bytes that are not UTF-8 are refused -- from a file and from standard
    /// input alike, and whatever they are cut short of or stand for -- and
    /// what is UTF-8 is read as it is, a U+FFFD in it included.
    #[test]
    fn a_source_that_is_not_utf8_is_refused() {
        let dir = meadow_scratch::scratch!("meadowboot-syntax-utf8-{}", std::process::id());
        std::fs::create_dir_all(&dir).expect("a directory");
        let refused: &[&[u8]] = &[
            b"\xc3",
            b"def s = \"\xff\"\n",
            b"-- \xf0\x9f\x98A\n",
            b"-- \xed\xa0\x80\n",
            b"-- \xc0\xaf\n",
            b"-- \xf4\x90\x80\x80\n",
        ];
        for (i, bytes) in refused.iter().enumerate() {
            let len = bytes.len().to_string();
            let out = run(
                &["--stdin".as_ref(), len.as_ref(), "t.mw".as_ref()],
                Some(bytes),
            );
            assert_eq!(out.status.code(), Some(1), "{bytes:?} on standard input");
            assert!(out.stdout.is_empty(), "{bytes:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("not UTF-8"),
                "{bytes:?}"
            );
            let path = dir.join(format!("bad{i}.mw"));
            std::fs::write(&path, bytes).expect("a file");
            let out = run(&[path.as_os_str()], None);
            assert_eq!(out.status.code(), Some(1), "{bytes:?} in a file");
            assert!(out.stdout.is_empty(), "{bytes:?}");
        }
        let fine = "-- \u{FFFD} é \u{10FFFF}\r\ndef x = 1\n";
        let v = tree_of("Fine.mw", fine);
        assert_eq!(v["bytes"], fine.len());
    }

    /// The text of every `"text"` member of `json`, in order, and how deep
    /// its brackets nest: read along the bytes without recursion, for a
    /// tree deeper than any recursive reader has stack for. The brackets
    /// must balance and each string must be JSON's.
    fn texts_and_depth(json: &[u8]) -> Result<(Vec<u8>, usize), String> {
        let mut stack = Vec::new();
        let mut deepest = 0;
        let mut out = Vec::new();
        let mut key_next = false;
        let mut text_next = false;
        let mut after_colon = false;
        let mut i = 0;
        while i < json.len() {
            let c = json[i];
            match c {
                b'{' | b'[' => {
                    stack.push(c);
                    deepest = deepest.max(stack.len());
                    key_next = c == b'{';
                    (text_next, after_colon) = (false, false);
                    i += 1;
                }
                b'}' | b']' => {
                    let open = stack.pop().ok_or(format!("unbalanced at {i}"))?;
                    if (open == b'{') != (c == b'}') {
                        return Err(format!("mismatched at {i}"));
                    }
                    (key_next, text_next, after_colon) = (false, false, false);
                    i += 1;
                }
                b',' => {
                    key_next = stack.last() == Some(&b'{');
                    after_colon = false;
                    i += 1;
                }
                b':' => {
                    after_colon = true;
                    i += 1;
                }
                b'"' => {
                    let mut end = i + 1;
                    while end < json.len() && json[end] != b'"' {
                        end += if json[end] == b'\\' { 2 } else { 1 };
                    }
                    let s: String = serde_json::from_slice(json.get(i..=end).ok_or("a string")?)
                        .map_err(|e| format!("a string at {i}: {e}"))?;
                    if key_next {
                        text_next = s == "text";
                        key_next = false;
                    } else if after_colon && text_next {
                        out.extend_from_slice(s.as_bytes());
                        text_next = false;
                    }
                    after_colon = false;
                    i = end + 1;
                }
                b' ' | b'\n' | b'\r' | b'\t' => i += 1,
                _ => {
                    while i < json.len() && !b",}]: \n\r\t".contains(&json[i]) {
                        i += 1;
                    }
                    (text_next, after_colon) = (false, false);
                }
            }
        }
        if !stack.is_empty() {
            return Err("unclosed".to_string());
        }
        Ok((out, deepest))
    }

    /// However deep a source nests, its tree is written, every byte of it:
    /// the writer walks the tree's slots in a loop, and nothing recurses on
    /// its depth. (Twenty thousand brackets once overflowed the stack.)
    #[test]
    fn a_source_nested_however_deep_is_written() {
        for (name, source) in [
            ("Brackets.mw", format!("def x = {}\n", "[".repeat(20000))),
            ("Parens.mw", format!("def x = {}\n", "(".repeat(30000))),
            (
                "Closed.mw",
                format!("def x = {}1{}\n", "(".repeat(5000), ")".repeat(5000)),
            ),
        ] {
            let len = source.len().to_string();
            let out = run(
                &["--stdin".as_ref(), len.as_ref(), name.as_ref()],
                Some(source.as_bytes()),
            );
            assert!(
                out.status.success(),
                "{name}: {:?} {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            let (text, depth) =
                texts_and_depth(&out.stdout).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(
                text == source.as_bytes(),
                "{name}: the leaves are not the source"
            );
            assert!(depth > 50000, "{name}: only {depth} deep");
            assert!(
                out.stdout.starts_with(br#"{"format":"meadow-syntax/1","#),
                "{name}"
            );
        }
    }

    /// One message of the language server's, read off its output.
    fn lsp_message(from: &mut impl BufRead) -> Option<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if from.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.strip_prefix("Content-Length:") {
                length = n.trim().parse::<usize>().ok();
            }
        }
        let mut body = vec![0; length?];
        from.read_exact(&mut body).ok()?;
        parsed(&body).ok()
    }

    /// `meadowboot/syntax` answers an open document's tree, and a document
    /// too deep for the server to answer is refused with an error -- the
    /// server still there to answer the next request.
    #[test]
    fn the_language_server_answers_a_document_s_tree_and_refuses_one_too_deep() {
        let dir = meadow_scratch::scratch!("meadowboot-syntax-lsp-{}", std::process::id());
        std::fs::create_dir_all(&dir).expect("a directory");
        let deep_text = format!("def x = {}\n", "[".repeat(20000));
        let small_text = "-- hi\nfun f x = x\n";
        // A document formatting changes, so that formatting is seen to run.
        let messy_text = "fun   g x =   x\n";
        let deep = dir.join("Deep.mw");
        let small = dir.join("Small.mw");
        let messy = dir.join("Messy.mw");
        std::fs::write(&deep, &deep_text).expect("a file");
        std::fs::write(&small, small_text).expect("a file");
        std::fs::write(&messy, messy_text).expect("a file");
        // The server's scratch is the user's own, never the directory it is
        // run in nor one every user shares: with no temporary directory named,
        // it is in the user's cache directory, which it makes.
        let cache = dir.join("cache");
        let scratch = cache.join("meadowboot");
        let run_in = dir.join("cwd");
        std::fs::create_dir_all(&run_in).expect("a directory");
        // Where Unix can say so, the server cannot write where it is run: a
        // server that formats there formats nothing.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&run_in, std::fs::Permissions::from_mode(0o555))
                .expect("a read-only directory");
        }
        let uri = |p: &Path| {
            let s = p.display().to_string();
            let s = s.strip_prefix(r"\\?\").unwrap_or(&s).replace('\\', "/");
            if s.starts_with('/') {
                format!("file://{s}")
            } else {
                format!("file:///{s}")
            }
        };
        let mut child = plain_command(meadowboot_exe())
            .arg("lsp")
            .current_dir(&run_in)
            .env_remove("TEMP")
            .env_remove("TMP")
            .env_remove("TMPDIR")
            .env("XDG_CACHE_HOME", &cache)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server starts");
        let mut to = child.stdin.take().expect("its input");
        let mut from = BufReader::new(child.stdout.take().expect("its output"));
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        // A server that never answers is stopped, rather than the test.
        let (done, stop) = std::sync::mpsc::channel::<()>();
        let watched = child.clone();
        let watchdog = std::thread::spawn(move || {
            let late = stop
                .recv_timeout(std::time::Duration::from_secs(600))
                .is_err();
            if late {
                let _ = watched.lock().unwrap().kill();
            }
            late
        });
        let mut send = |msg: Value| {
            let body = msg.to_string();
            write!(to, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("a message");
            to.flush().expect("a message");
        };
        send(
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"processId": null, "rootUri": null, "capabilities": {}}}),
        );
        send(serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        for (path, text) in [
            (&deep, deep_text.as_str()),
            (&small, small_text),
            (&messy, messy_text),
        ] {
            send(
                serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": uri(path), "languageId": "meadow",
                    "version": 1, "text": text}}}),
            );
        }
        send(
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "meadowboot/syntax",
            "params": {"textDocument": {"uri": uri(&deep)}}}),
        );
        send(
            serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "meadowboot/syntax",
            "params": {"textDocument": {"uri": uri(&small)}}}),
        );
        send(
            serde_json::json!({"jsonrpc": "2.0", "id": 5, "method": "textDocument/formatting",
            "params": {"textDocument": {"uri": uri(&messy)},
                "options": {"tabSize": 2, "insertSpaces": true}}}),
        );
        let mut answers = std::collections::HashMap::new();
        while answers.len() < 3 {
            let Some(m) = lsp_message(&mut from) else {
                break;
            };
            if let Some(id @ (2 | 3 | 5)) = m["id"].as_u64() {
                answers.insert(id, m);
            }
        }
        send(serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "shutdown"}));
        send(serde_json::json!({"jsonrpc": "2.0", "method": "exit"}));
        drop(to);
        // The watchdog stays armed until the server has gone: one that heeds
        // neither `exit` nor the end of its input is killed, not waited for.
        // Its status is asked without holding the lock, so that the watchdog
        // can take it to kill.
        let exited = loop {
            if let Ok(Some(status)) = child.lock().unwrap().try_wait() {
                break Some(status);
            }
            if watchdog.is_finished() {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let _ = done.send(());
        let killed = watchdog.join().unwrap_or(true);
        let _ = child.lock().unwrap().wait();
        assert!(
            exited.is_some() && !killed,
            "the server did not exit and was killed"
        );
        let deep_answer = answers.get(&2).expect("the deep document is answered");
        assert_eq!(deep_answer["error"]["code"], -32803, "{deep_answer}");
        assert!(
            deep_answer["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("levels deep")),
            "{deep_answer}"
        );
        let small_answer = &answers.get(&3).expect("the server answers after it")["result"];
        assert_eq!(small_answer["format"], FORMAT);
        let problems = problems_of(
            small_text.as_bytes(),
            small_answer["file"].as_str().unwrap_or(""),
            small_answer,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            ids(&serde_json::json!({"tree": small_answer["tree"].clone()})),
            [("value:f".to_string(), "definition".to_string())]
        );
        let formatted = answers.get(&5).expect("formatting is answered");
        assert!(
            formatted["result"]
                .as_array()
                .is_some_and(|edits| !edits.is_empty()),
            "formatting changed nothing: {formatted}"
        );
        let made = |d: &Path| -> Vec<String> {
            std::fs::read_dir(d)
                .map(|es| {
                    es.filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .filter(|n| n.starts_with("meadowboot-lsp"))
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(
            made(&run_in).is_empty(),
            "the server made its scratch in the directory it was run in: {:?}",
            made(&run_in)
        );
        assert_eq!(
            made(&scratch),
            ["meadowboot-lsp"],
            "the server's scratch is not in the user's cache directory, or its \
             formatting's was left there"
        );
        assert!(scratch.join("meadowboot-lsp").is_dir());
    }
}

/// `meadowboot types`, the `meadow-types/1` format (`bootstrap/src/TypeMap.mw`):
/// a file's declarations, names, calls and expressions with their types, by
/// the spans and ids `meadow-syntax/1` gives them.
mod types_json {
    use super::{meadow, meadowboot_exe, plain_command, repo};
    use serde_json::Value;
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Output, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    const FORMAT: &str = "meadow-types/1";

    /// A small program with something of everything the format says: a
    /// data type, a record, functions, calls, operators, a pipeline, and a
    /// name from the standard library.
    const SHAPES: &str = "\
use Std.Collections.Vector as V

data Shape = Circle Float | Rect Float Float

use Shape.*

record Point = { x : Float, y : Float }

fun area (s : Shape) : Float =
  match s with
  | Circle r -> 3.14 * r * r
  | Rect w h -> w * h

fun double x = x * 2

fun half : Float -> Float
fun half x = x / 2.0

fun total (shapes : [Shape]) = V.foldl (\\acc s -> acc + area s) 0.0 shapes

fun main () =
  let p = Point { x = 1.0, y = 2.0 } in
  let n = 3 |> double in
  let ok = n > 2 and p.x < 3.0 in
  println \"${total [Circle 1.0, Rect 2.0 3.0]} ${n} ${ok}\"
";

    /// MeadowBoot run as `sub`, in `dir`, with the standard library's
    /// sources and `meadow` where the other bootstrap tests have them, and
    /// its scratch files -- a package made for a file of none -- in `dir`.
    fn command(sub: &str, dir: &Path) -> Command {
        let mut c = plain_command(meadowboot_exe());
        c.arg(sub)
            .current_dir(dir)
            .env("MEADOWBOOT_STD", repo().join("lib").join("Std"))
            .env("MEADOW", meadow())
            .env("MEADOWBOOT_SET", "macros=Glade")
            .env_remove("MEADOWBOOT_EXPANSIONS")
            .env("TEMP", dir)
            .env("TMP", dir)
            .env("TMPDIR", dir);
        c
    }

    /// `meadowboot <sub>` with `args`, `input` on its standard input.
    fn run(sub: &str, dir: &Path, args: &[&OsStr], input: Option<&[u8]>) -> Output {
        let mut c = command(sub, dir);
        c.args(args);
        c.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().expect("MeadowBoot runs");
        if let Some(bytes) = input {
            let mut stdin = child.stdin.take().expect("its input");
            stdin.write_all(bytes).expect("the source is written");
        }
        child.wait_with_output().expect("MeadowBoot runs")
    }

    fn json_of(out: &Output, what: &str) -> Value {
        assert!(
            out.status.success(),
            "MeadowBoot failed for {what}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = std::str::from_utf8(&out.stdout).expect("UTF-8");
        assert_eq!(text.matches('\n').count(), 1, "not one line: {text}");
        serde_json::from_str(text.trim_end())
            .unwrap_or_else(|e| panic!("no JSON for {what}: {e}\n{text}"))
    }

    /// A package `name` in `dir` whose `src/Main.mw` is `main`: the file.
    fn package(dir: &Path, name: &str, main: &str) -> PathBuf {
        let root = dir.join(name);
        std::fs::create_dir_all(root.join("src")).expect("a directory");
        std::fs::write(
            root.join("Meadow.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        )
        .expect("a manifest");
        let file = root.join("src").join("Main.mw");
        std::fs::write(&file, main).expect("a source");
        file
    }

    /// The types of the file at `path`, checked against what the format
    /// promises -- and against its `meadow-syntax/1` tree.
    fn types_of(dir: &Path, path: &Path) -> Value {
        let out = run("types", dir, &["--json".as_ref(), path.as_os_str()], None);
        let v = json_of(&out, &path.display().to_string());
        let source = std::fs::read(path).expect("the source");
        let nodes = Nodes::of(&syntax_of(dir, path)["tree"]);
        let problems = problems_of(&source, &path.display().to_string(), &v, Some(&nodes));
        assert!(
            problems.is_empty(),
            "{}:\n{}",
            path.display(),
            problems.join("\n")
        );
        v
    }

    /// JSON however deep, read on a thread with room for it: a syntax tree
    /// nests a level a rule.
    fn deep_json(bytes: &[u8]) -> Option<Value> {
        std::thread::scope(|s| {
            std::thread::Builder::new()
                .stack_size(256 << 20)
                .spawn_scoped(s, || {
                    use serde::Deserialize;
                    let mut de = serde_json::Deserializer::from_slice(bytes);
                    de.disable_recursion_limit();
                    Value::deserialize(&mut de).ok()
                })
                .expect("a thread")
                .join()
                .expect("the JSON is read")
        })
    }

    /// The `meadow-syntax/1` answer for the file at `path`.
    fn syntax_of(dir: &Path, path: &Path) -> Value {
        let out = run("syntax", dir, &["--json".as_ref(), path.as_os_str()], None);
        assert!(out.status.success(), "syntax of {}", path.display());
        deep_json(&out.stdout).expect("the syntax tree")
    }

    /// What a syntax tree allows a span of `exprs` or `calls` to be: the
    /// span of one of its nodes or tokens, trivia left out; or a run of the
    /// operands of one chain of operators or pipeline -- the `Ops`, `AndE`,
    /// `OrE`, `PipeL` or `Expr` it is a node of -- from the start of one
    /// operand to the end of another; or, inside a macro call, whose
    /// arguments the tree has only as tokens, a run of those tokens. And
    /// where its brackets are, which a span must hold matched: bracket
    /// tokens, so never one in a string, a character or a comment.
    struct Nodes {
        spans: HashSet<(usize, usize)>,
        runs: HashSet<(usize, usize)>,
        brackets: Vec<(usize, i32)>,
        macros: Vec<(usize, usize)>,
        token_starts: HashSet<usize>,
        token_ends: HashSet<usize>,
    }

    /// The kinds of node a chain of operators or a pipeline is: each child
    /// but the first an operator and its operand.
    const CHAINS: &[&str] = &["Ops", "AndE", "OrE", "PipeL", "Expr"];

    impl Nodes {
        fn of(tree: &Value) -> Nodes {
            let real = |v: &Value| -> Vec<Value> {
                v["children"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c.get("trivia") != Some(&Value::Bool(true)))
                    .cloned()
                    .collect()
            };
            let mut n = Nodes {
                spans: HashSet::new(),
                runs: HashSet::new(),
                brackets: Vec::new(),
                macros: Vec::new(),
                token_starts: HashSet::new(),
                token_ends: HashSet::new(),
            };
            let mut todo = vec![tree];
            while let Some(v) = todo.pop() {
                if v.get("trivia") == Some(&Value::Bool(true)) {
                    continue;
                }
                let Some((a, b)) = span_of(&v["span"]) else {
                    continue;
                };
                n.spans.insert((a, b));
                let kind = v["kind"].as_str().unwrap_or("");
                if kind == "MacCall" || kind == "MacAtom" {
                    n.macros.push((a, b));
                }
                if v.get("text").is_some() {
                    n.token_starts.insert(a);
                    n.token_ends.insert(b);
                    match kind {
                        "LParen" | "LBrack" | "LBrace" => n.brackets.push((a, 1)),
                        "RParen" | "RBrack" | "RBrace" => n.brackets.push((a, -1)),
                        _ => {}
                    }
                }
                let kids = real(v);
                if CHAINS.contains(&kind) && kids.len() > 1 {
                    // Each part's operand: the first part is one; every
                    // other is an operator and its operand, last.
                    let starts: Vec<usize> = kids
                        .iter()
                        .enumerate()
                        .filter_map(|(i, k)| {
                            if i == 0 {
                                span_of(&k["span"]).map(|s| s.0)
                            } else {
                                real(k)
                                    .last()
                                    .and_then(|o| span_of(&o["span"]))
                                    .map(|s| s.0)
                            }
                        })
                        .collect();
                    let ends: Vec<usize> = kids
                        .iter()
                        .filter_map(|k| span_of(&k["span"]).map(|s| s.1))
                        .collect();
                    for (i, s) in starts.iter().enumerate() {
                        for e in ends.iter().skip(i) {
                            n.runs.insert((*s, *e));
                        }
                    }
                }
                todo.extend(v["children"].as_array().into_iter().flatten());
            }
            n.brackets.sort();
            n
        }

        /// Whether every bracket in `span` is matched in it.
        fn balanced(&self, span: (usize, usize)) -> bool {
            let from = self.brackets.partition_point(|b| b.0 < span.0);
            let mut depth = 0;
            for &(at, side) in &self.brackets[from..] {
                if at >= span.1 {
                    break;
                }
                depth += side;
                if depth < 0 {
                    return false;
                }
            }
            depth == 0
        }

        /// Whether the format allows `span`.
        fn allow(&self, span: (usize, usize)) -> bool {
            let in_macro = self.macros.iter().any(|m| m.0 <= span.0 && span.1 <= m.1)
                && self.token_starts.contains(&span.0)
                && self.token_ends.contains(&span.1);
            (self.spans.contains(&span) || self.runs.contains(&span) || in_macro)
                && self.balanced(span)
        }
    }

    fn span_of(v: &Value) -> Option<(usize, usize)> {
        let s = v.as_array()?;
        if s.len() != 2 {
            return None;
        }
        Some((s[0].as_u64()? as usize, s[1].as_u64()? as usize))
    }

    /// The text at `span` of `source`.
    fn at<'a>(source: &'a str, span: &Value) -> &'a str {
        let (a, b) = span_of(span).expect("a span");
        &source[a..b]
    }

    /// What is wrong with `v` as the types of `source`: each thing the
    /// format promises and it does not keep. Every span is in the text and
    /// on a character's boundary; `refs` and `exprs` are in the order of
    /// where they start; a call's span is an expression's. And, given the
    /// source's syntax tree, every span of `exprs` and `calls` is a node's,
    /// or a run of a chain of operators from a node's start to a node's end.
    fn problems_of(source: &[u8], name: &str, v: &Value, nodes: Option<&Nodes>) -> Vec<String> {
        let mut problems = Vec::new();
        let node_ok = |what: &str, s: &Value, problems: &mut Vec<String>| {
            if let (Some(n), Some(span)) = (nodes, span_of(s))
                && !n.allow(span)
            {
                let text = String::from_utf8_lossy(source.get(span.0..span.1).unwrap_or(b""));
                problems.push(format!(
                    "{what} {s} is no node of the syntax tree: {text:?}"
                ));
            }
        };
        let text = std::str::from_utf8(source).ok();
        let span_ok = |what: &str, s: &Value, empty: bool, problems: &mut Vec<String>| {
            let ok = span_of(s).is_some_and(|(a, b)| {
                (a < b || (empty && a == b))
                    && b <= source.len()
                    && text.is_none_or(|t| t.is_char_boundary(a) && t.is_char_boundary(b))
            });
            if !ok {
                problems.push(format!("{what}'s span is wrong: {s}"));
            }
            ok
        };
        let type_ok = |what: &str, t: &Value, problems: &mut Vec<String>| {
            if !(t.is_null() || t.as_str().is_some_and(|s| !s.is_empty())) {
                problems.push(format!("{what}'s type is {t}"));
            }
        };
        if v["format"] != FORMAT {
            problems.push(format!("format is {}", v["format"]));
        }
        if v["file"] != name {
            problems.push(format!("file is {}", v["file"]));
        }
        if v["bytes"].as_u64() != Some(source.len() as u64) {
            problems.push(format!("bytes is {}, not {}", v["bytes"], source.len()));
        }
        for key in ["decls", "refs", "calls", "exprs", "errors"] {
            if !v[key].is_array() {
                problems.push(format!("no `{key}`"));
            }
        }
        let arr = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        for d in arr("decls") {
            if !d["id"].as_str().is_some_and(|s| !s.is_empty()) {
                problems.push(format!("a declaration with no id: {d}"));
            }
            match d.get("role") {
                None => {}
                Some(r) if r == "signature" || r == "definition" => {}
                Some(r) => problems.push(format!("a declaration's role is {r}")),
            }
            span_ok("a declaration", &d["span"], false, &mut problems);
            type_ok("a declaration", &d["type"], &mut problems);
            if d.get("params").is_some() != d.get("result").is_some() {
                problems.push(format!("params without a result, or one without them: {d}"));
            }
            for p in d["params"].as_array().into_iter().flatten() {
                span_ok("a parameter", &p["span"], false, &mut problems);
                type_ok("a parameter", &p["type"], &mut problems);
                if !(p["name"].is_null() || p["name"].is_string()) {
                    problems.push(format!("a parameter's name is {}", p["name"]));
                }
            }
            if let Some(r) = d.get("result") {
                type_ok("a result", r, &mut problems);
            }
        }
        let mut last = 0;
        for r in arr("refs") {
            if span_ok("a name", &r["span"], false, &mut problems) {
                let (a, _) = span_of(&r["span"]).unwrap();
                if a < last {
                    problems.push(format!("a name out of order: {r}"));
                }
                last = a;
            }
            if !r["id"].as_str().is_some_and(|s| !s.is_empty()) {
                problems.push(format!("a name with no id: {r}"));
            }
            if !(r["module"].is_null() || r["module"].as_str().is_some_and(|s| !s.is_empty())) {
                problems.push(format!("a name's module is {}", r["module"]));
            }
            type_ok("a name", &r["type"], &mut problems);
        }
        let mut exprs = HashSet::new();
        let mut last = 0;
        for e in arr("exprs") {
            if span_ok("an expression", &e["span"], false, &mut problems) {
                node_ok("an expression", &e["span"], &mut problems);
                let s = span_of(&e["span"]).unwrap();
                if s.0 < last {
                    problems.push(format!("an expression out of order: {e}"));
                }
                last = s.0;
                if !exprs.insert(s) {
                    problems.push(format!("an expression twice: {e}"));
                }
            }
            if !e["type"].as_str().is_some_and(|s| !s.is_empty()) {
                problems.push(format!("an expression with no type: {e}"));
            }
        }
        let mut calls = HashSet::new();
        for c in arr("calls") {
            if span_ok("a call", &c["span"], false, &mut problems)
                && !exprs.contains(&span_of(&c["span"]).unwrap())
            {
                problems.push(format!("a call that is no expression: {c}"));
            }
            // One call a span; what it applies and to what inside it, and
            // none of them all of it.
            let whole = span_of(&c["span"]);
            if let Some(w) = whole
                && !calls.insert(w)
            {
                problems.push(format!("two calls over one span: {c}"));
            }
            let inside = |x: &Value| {
                matches!((whole, span_of(x)), (Some(w), Some(p))
                    if w.0 <= p.0 && p.1 <= w.1 && p != w)
            };
            if !inside(&c["callee"])
                || c["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|a| !inside(&a["span"]))
            {
                problems.push(format!("a call whose parts are not inside it: {c}"));
            }
            node_ok("a call", &c["span"], &mut problems);
            if span_ok("a callee", &c["callee"], false, &mut problems) {
                node_ok("a callee", &c["callee"], &mut problems);
            }
            for (i, a) in c["args"].as_array().into_iter().flatten().enumerate() {
                if a["position"].as_u64() != Some(i as u64) {
                    problems.push(format!("an argument out of place: {c}"));
                }
                if span_ok("an argument", &a["span"], false, &mut problems) {
                    node_ok("an argument", &a["span"], &mut problems);
                }
                type_ok("an argument", &a["type"], &mut problems);
            }
        }
        for e in arr("errors") {
            span_ok("an error", &e["span"], true, &mut problems);
            if !e["message"].is_string() {
                problems.push(format!("an error has no message: {e}"));
            }
        }
        problems.truncate(10);
        problems
    }

    /// A node's id, its role (`""` for none) and its span.
    type Keyed = (String, String, (usize, usize));

    fn key_of(v: &Value) -> Option<Keyed> {
        Some((
            v["id"].as_str()?.to_string(),
            v["role"].as_str().unwrap_or("").to_string(),
            span_of(&v["span"])?,
        ))
    }

    /// Every node with an id in the `meadow-syntax/1` tree of `path`, as its
    /// id, role and span.
    fn syntax_ids(dir: &Path, path: &Path) -> BTreeSet<Keyed> {
        fn go(v: &Value, out: &mut BTreeSet<Keyed>) {
            if let Some(k) = key_of(v) {
                out.insert(k);
            }
            for c in v["children"].as_array().into_iter().flatten() {
                go(c, out);
            }
        }
        let v = syntax_of(dir, path);
        let mut ids = BTreeSet::new();
        go(&v["tree"], &mut ids);
        ids
    }

    /// The file of the standard library a module is, by its path.
    fn std_file(module: &str) -> Vec<PathBuf> {
        let src = repo().join("lib").join("Std").join("src");
        match module.strip_prefix("Std.") {
            Some(rest) => {
                let mut p = src.clone();
                for seg in rest.split('.') {
                    p.push(seg);
                }
                p.set_extension("mw");
                vec![p]
            }
            None => vec![src.join("Lib.mw"), src.join("Prelude.mw")],
        }
    }

    /// The first declaration with `id`.
    fn decl<'a>(v: &'a Value, id: &str) -> &'a Value {
        v["decls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == id)
            .unwrap_or_else(|| panic!("no `{id}` in {}", v["decls"]))
    }

    /// A small program's declarations, names, calls and expressions, typed.
    #[test]
    fn a_small_program_is_typed() {
        let dir = meadow_scratch::scratch!("meadowboot-types-small-{}", std::process::id());
        let path = package(&dir, "shapes", SHAPES);
        let v = types_of(&dir, &path);
        let src = SHAPES;
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );

        // Declarations: a function's type, its parameters and its result;
        // a constructor's as a function of its fields; a field's own.
        let area = decl(&v, "value:area");
        assert_eq!(area["type"], "Shape -> Float");
        assert_eq!(area["params"][0]["name"], "s");
        assert_eq!(at(src, &area["params"][0]["span"]), "(s : Shape)");
        assert_eq!(area["params"][0]["type"], "Shape");
        assert_eq!(area["result"], "Float");
        assert!(at(src, &area["span"]).starts_with("fun area"));
        assert_eq!(decl(&v, "type:Shape/Circle")["type"], "Float -> Shape");
        assert_eq!(
            decl(&v, "type:Shape/Rect")["type"],
            "Float -> Float -> Shape"
        );
        assert_eq!(decl(&v, "type:Shape")["type"], "Shape");
        assert_eq!(decl(&v, "type:Point/x")["type"], "Float");
        assert_eq!(decl(&v, "value:total")["type"], "[Shape] -> Float");
        let main = decl(&v, "value:main");
        assert_eq!(main["type"], "() -> () ! Eff");
        assert_eq!(main["params"][0]["name"], Value::Null);
        assert_eq!(main["result"], "() ! Eff");
        assert_eq!(
            decl(&v, "use:Std.Collections.Vector as V")["type"],
            Value::Null
        );
        assert!(decl(&v, "type:Shape").get("params").is_none());

        // Names: one of the file's, at its type where it is used, and one of
        // the standard library's, in its module's ids.
        let refs = v["refs"].as_array().unwrap();
        let named = |text: &str, id: &str| {
            refs.iter()
                .find(|r| at(src, &r["span"]) == text && r["id"] == id)
                .unwrap_or_else(|| panic!("no `{text}` meaning `{id}` in {refs:?}"))
        };
        let area_ref = named("area", "value:area");
        assert_eq!(area_ref["module"], Value::Null);
        assert_eq!(area_ref["type"], "Shape -> Float");
        let foldl = named("foldl", "value:foldl");
        assert_eq!(foldl["module"], "Std.Collections.Vector");
        assert!(
            foldl["type"]
                .as_str()
                .is_some_and(|t| t.contains("-> [Shape] -> Float")),
            "{foldl}"
        );
        // A constructor built, as a function of its fields.
        assert!(
            refs.iter().any(|r| at(src, &r["span"]) == "Circle"
                && r["id"] == "type:Shape/Circle"
                && r["type"] == "Float -> Shape"),
            "{refs:?}"
        );
        assert_eq!(named("x", "type:Point/x")["type"], "Float");
        assert!(named("Shape", "type:Shape")["type"].is_null());
        // Where a declaration writes its own name is no use of it.
        let shape = span_of(&decl(&v, "type:Shape")["span"]).unwrap();
        let area_at = span_of(&decl(&v, "value:area")["span"]).unwrap().0;
        for r in refs {
            let (a, _) = span_of(&r["span"]).unwrap();
            assert!(
                !(shape.0 <= a && a < shape.1) && a != area_at + 4,
                "a declaration's own name: {r}"
            );
        }
        assert_eq!(named("double", "value:double")["type"], "Int -> Int");

        // Calls: a chain one call, an operator a call of it, a pipeline the
        // call of what it pipes into.
        let calls = v["calls"].as_array().unwrap();
        let call = |whole: &str| {
            calls
                .iter()
                .find(|c| at(src, &c["span"]) == whole)
                .unwrap_or_else(|| panic!("no call `{whole}` in {calls:?}"))
        };
        let args = |c: &Value| -> Vec<(String, String)> {
            c["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| {
                    (
                        at(src, &a["span"]).to_string(),
                        a["type"].as_str().unwrap_or("null").to_string(),
                    )
                })
                .collect()
        };
        let fold = call("V.foldl (\\acc s -> acc + area s) 0.0 shapes");
        assert_eq!(at(src, &fold["callee"]), "V.foldl");
        assert_eq!(
            args(fold),
            [
                (
                    "\\acc s -> acc + area s".to_string(),
                    "Float -> Shape -> Float".to_string()
                ),
                ("0.0".to_string(), "Float".to_string()),
                ("shapes".to_string(), "[Shape]".to_string()),
            ]
        );
        let times = call("w * h");
        assert_eq!(at(src, &times["callee"]), "*");
        assert_eq!(
            args(times),
            [
                ("w".to_string(), "Float".to_string()),
                ("h".to_string(), "Float".to_string())
            ]
        );
        let piped = call("3 |> double");
        assert_eq!(at(src, &piped["callee"]), "double");
        assert_eq!(args(piped), [("3".to_string(), "Int".to_string())]);
        let and = call("n > 2 and p.x < 3.0");
        assert_eq!(at(src, &and["callee"]), "and");
        assert_eq!(at(src, &call("Rect 2.0 3.0")["callee"]), "Rect");
        assert_eq!(at(src, &call("area s")["callee"]), "area");

        // Expressions: each once, with its type, the call's result among
        // them; a type variable a name of its own, a number's `n`.
        let exprs = v["exprs"].as_array().unwrap();
        let typed = |text: &str| -> Vec<&str> {
            exprs
                .iter()
                .filter(|e| at(src, &e["span"]) == text)
                .map(|e| e["type"].as_str().unwrap())
                .collect()
        };
        assert_eq!(typed("3 |> double"), ["Int"]);
        assert_eq!(typed("area s"), ["Float"]);
        assert_eq!(typed("x * 2"), ["n"]);
        assert_eq!(typed("[Circle 1.0, Rect 2.0 3.0]"), ["[Shape]"]);
        assert!(typed("println").iter().all(|t| *t == "String -> () ! Eff"));
        assert_eq!(decl(&v, "value:double")["type"], "n -> n");
        assert_eq!(decl(&v, "value:double")["role"], "definition");
        assert!(decl(&v, "type:Shape").get("role").is_none());

        // A signature and its definition are two declarations of one id, in
        // order, told apart by their roles.
        let halves: Vec<&Value> = v["decls"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["id"] == "value:half")
            .collect();
        assert_eq!(halves.len(), 2, "{halves:?}");
        assert_eq!(halves[0]["role"], "signature");
        assert_eq!(at(src, &halves[0]["span"]), "fun half : Float -> Float");
        assert_eq!(halves[0]["type"], "Float -> Float");
        assert!(halves[0].get("params").is_none());
        assert_eq!(halves[1]["role"], "definition");
        assert_eq!(at(src, &halves[1]["span"]), "fun half x = x / 2.0");
        assert_eq!(halves[1]["type"], "Float -> Float");
        assert_eq!(halves[1]["params"][0]["type"], "Float");
    }

    /// Ids are `meadow-syntax/1`'s: each declaration is a node of the syntax
    /// tree with its id and span, and each name means an id of its file's
    /// tree, or of its module's.
    #[test]
    fn ids_join_the_syntax_tree() {
        let dir = meadow_scratch::scratch!("meadowboot-types-ids-{}", std::process::id());
        let path = package(&dir, "shapes", SHAPES);
        let v = types_of(&dir, &path);
        let ours = syntax_ids(&dir, &path);
        let ids: BTreeSet<&str> = ours.iter().map(|(id, _, _)| id.as_str()).collect();
        let decls = v["decls"].as_array().unwrap();
        assert_eq!(decls.len(), ours.len(), "{decls:?}\n{ours:?}");
        for d in decls {
            let key = key_of(d).expect("an id and a span");
            assert!(ours.contains(&key), "{d} is no node of the syntax tree");
        }
        assert!(
            ours.iter().any(|(_, role, _)| role == "signature"),
            "no signature in {ours:?}"
        );
        let mut theirs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut modules = 0;
        for r in v["refs"].as_array().unwrap() {
            let id = r["id"].as_str().unwrap();
            match r["module"].as_str() {
                None => assert!(ids.contains(id), "{r}: no such id in the file"),
                Some(m) => {
                    modules += 1;
                    let known = theirs.entry(m.to_string()).or_insert_with(|| {
                        std_file(m)
                            .iter()
                            .filter(|f| f.exists())
                            .flat_map(|f| syntax_ids(&dir, f))
                            .map(|(id, _, _)| id)
                            .collect()
                    });
                    assert!(known.contains(id), "{r}: no such id in `{m}`");
                }
            }
        }
        assert!(modules > 0, "no name of another module");
    }

    /// A declaration with a type error in it keeps its annotation's type, or
    /// has none, and nothing in it is typed; the rest of the file is.
    #[test]
    fn a_type_error_leaves_the_rest_typed() {
        let dir = meadow_scratch::scratch!("meadowboot-types-wrong-{}", std::process::id());
        let src = "\
fun good (x : Int) : Int = x + 1

fun bad (x : Int) : Int = x ++ \"s\"

fun worse y = y + \"s\" + 1

fun after = good 2

fun main () = println \"${after}\"
";
        let path = package(&dir, "wrong", src);
        let v = types_of(&dir, &path);
        let errors = v["errors"].as_array().unwrap();
        assert!(!errors.is_empty(), "nothing said wrong");
        assert_eq!(decl(&v, "value:good")["type"], "Int -> Int");
        let bad = decl(&v, "value:bad");
        assert_eq!(bad["type"], "Int -> Int", "the annotation's type");
        assert_eq!(bad["params"][0]["type"], "Int");
        let worse = decl(&v, "value:worse");
        assert!(worse["type"].is_null(), "{worse}");
        assert!(worse["result"].is_null(), "{worse}");
        assert_eq!(decl(&v, "value:after")["type"], "Int");
        let within = |d: &Value, s: &Value| {
            let (a, b) = span_of(&d["span"]).unwrap();
            let (x, y) = span_of(s).unwrap();
            a <= x && y <= b
        };
        for key in ["exprs", "calls"] {
            for e in v[key].as_array().unwrap() {
                assert!(
                    !within(bad, &e["span"]) && !within(worse, &e["span"]),
                    "{key} in a declaration that went wrong: {e}"
                );
            }
        }
        for r in v["refs"].as_array().unwrap() {
            if within(worse, &r["span"]) {
                assert!(r["type"].is_null(), "{r}");
            }
        }
        let exprs = v["exprs"].as_array().unwrap();
        assert!(
            exprs
                .iter()
                .any(|e| at(src, &e["span"]) == "good 2" && e["type"] == "Int"),
            "{exprs:?}"
        );
        assert!(
            v["calls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| at(src, &c["span"]) == "x + 1")
        );
    }

    /// A record's field is used wherever its label is written: in `p.x`, in
    /// an update, and in the braces of its constructor, built, matched, and
    /// given by its name alone. A field renamed by its refs was missed in
    /// the braces of a record built, which were left out.
    #[test]
    fn a_record_s_labels_are_uses_of_its_fields_wherever_they_are_written() {
        let dir = meadow_scratch::scratch!("meadowboot-types-labels-{}", std::process::id());
        let src = "\
record Point = { x : Float, y : Float }

def y : Float = 0.0

fun x0 (p : Point) : Float = p.x

fun mk () : Point = Point { x = 1.0, y = 2.0 }

fun up (p : Point) : Point = { p | x = 3.0 }

fun ys (p : Point) : Float =
  match p with
  | Point { y = b } -> b

fun xs (p : Point) : Float =
  match p with
  | Point { x, y = _ } -> x

fun pun (x : Float) : Point = Point { x, y }

fun main () = println (x0 (mk ()))
";
        let path = package(&dir, "labels", src);
        let v = types_of(&dir, &path);
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        // Where the label is in each piece of the source.
        let label = |piece: &str, offset: usize| {
            let at = src.find(piece).unwrap_or_else(|| panic!("no `{piece}`")) + offset;
            (at, at + 1)
        };
        let uses = |id: &str| -> BTreeSet<(usize, usize)> {
            v["refs"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["id"] == id)
                .map(|r| {
                    assert_eq!(r["module"], Value::Null, "{r}");
                    assert_eq!(r["type"], "Float", "{r}");
                    span_of(&r["span"]).unwrap()
                })
                .collect()
        };
        assert_eq!(
            uses("type:Point/x"),
            BTreeSet::from([
                label("p.x", 2),
                label("Point { x = 1.0", 8),
                label("{ p | x", 6),
                label("Point { x, y = _ }", 8),
                label("Point { x, y }", 8),
            ]),
        );
        assert_eq!(
            uses("type:Point/y"),
            BTreeSet::from([
                label("y = 2.0", 0),
                label("Point { y = b }", 8),
                label("y = _", 0),
                label("Point { x, y }", 11),
            ]),
        );
        // A field given by its name alone is a use of the value of that name
        // too, where there is one.
        assert!(
            v["refs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == "value:y"
                    && span_of(&r["span"]) == Some(label("Point { x, y }", 11))),
            "{}",
            v["refs"]
        );
    }

    /// A record's constructor is one name with the record, and has no id of
    /// its own: where it is built or matched, `Point { x = a }` and
    /// `Point { x, y }`, it is a use of `type:Point`, as the record's name in
    /// a signature is -- and through a module's alias, `G.Point { .. }` and
    /// `: G.Point`, a use spanning `Point` alone. All of these were left out
    /// (the one built though it was a call's callee), and a record renamed
    /// by its refs left its constructor behind as an unknown name.
    #[test]
    fn a_record_s_constructor_is_a_use_of_the_record_where_it_is_built_or_matched() {
        let dir = meadow_scratch::scratch!("meadowboot-types-recctor-{}", std::process::id());
        let point = |src: &str, piece: &str, offset: usize| {
            let at = src.find(piece).unwrap_or_else(|| panic!("no `{piece}`")) + offset;
            (at, at + "Point".len())
        };
        let points = |v: &Value, module: Value| -> BTreeMap<(usize, usize), Value> {
            v["refs"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["id"] == "type:Point")
                .map(|r| {
                    assert_eq!(r["module"], module, "{r}");
                    (span_of(&r["span"]).unwrap(), r["type"].clone())
                })
                .collect()
        };
        let built = Value::from("{ x : Float, y : Float } -> Point");

        let src = "\
record Point = { x : Float, y : Float }
fun make (a : Float) : Point = Point { x = a, y = 0.0 }
fun pat (p : Point) : Float = match p with
  | Point { x, y } -> x + y
";
        let path = package(&dir, "recs", src);
        let v = types_of(&dir, &path);
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        assert_eq!(
            points(&v, Value::Null),
            BTreeMap::from([
                (point(src, ": Point =", 2), Value::Null),
                (point(src, "Point { x = a", 0), built.clone()),
                (point(src, "(p : Point)", 5), Value::Null),
                (point(src, "Point { x, y }", 0), built.clone()),
            ]),
            "{}",
            v["refs"]
        );

        // The same record, another module's, named through an alias.
        let src = "\
use Geo as G

fun make (a : Float) : G.Point = G.Point { x = a, y = 0.0 }

fun pat (p : G.Point) : Float =
  match p with
  | G.Point { x, y } -> x + y

fun main () = println (pat (make 1.0))
";
        let path = package(&dir, "aliased", src);
        std::fs::write(
            path.with_file_name("Geo.mw"),
            "@pub record Point = { x : Float, y : Float }\n",
        )
        .expect("a module");
        let v = types_of(&dir, &path);
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        assert_eq!(
            points(&v, Value::from("aliased.Geo")),
            BTreeMap::from([
                (point(src, ": G.Point =", 4), Value::Null),
                (point(src, "G.Point { x = a", 2), built.clone()),
                (point(src, "(p : G.Point)", 7), Value::Null),
                (point(src, "G.Point { x, y }", 2), built.clone()),
            ]),
            "{}",
            v["refs"]
        );
    }

    /// A record's constructor is a use of its own record, not of another
    /// type of that name: a record named as a type the language knows
    /// (`Time`, `FileMeta`) has the same bare canonical name as `Std.Time`'s
    /// effect and `Std.Fs`'s record, and its constructor was taken for
    /// theirs. A variant with named fields keeps its own id. A type named
    /// through a module however it is spaced, `G . Point`, spans the name
    /// alone. And a record of another module that only a pattern names,
    /// `Point {}`, is found: that module's file is read for it.
    #[test]
    fn a_record_s_constructor_is_a_use_of_its_own_record() {
        let dir = meadow_scratch::scratch!("meadowboot-types-ownrec-{}", std::process::id());
        let uses = |v: &Value, src: &str, id: &str| -> BTreeMap<(usize, usize), (Value, Value)> {
            v["refs"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["id"] == id)
                .map(|r| {
                    let span = span_of(&r["span"]).unwrap();
                    assert!(src[span.0..span.1].trim().len() == span.1 - span.0, "{r}");
                    (span, (r["module"].clone(), r["type"].clone()))
                })
                .collect()
        };
        let at = |src: &str, piece: &str, offset: usize, name: &str| {
            let a = src.find(piece).unwrap_or_else(|| panic!("no `{piece}`")) + offset;
            assert_eq!(&src[a..a + name.len()], name, "`{piece}`");
            (a, a + name.len())
        };
        let mine = |ty: Option<&str>| (Value::Null, ty.map_or(Value::Null, Value::from));
        let geo = "@pub record Point = { x : Float }\n";

        let src = "\
use Std.Time (millisPerSecond)
use Geo as G

record Time = { ms : Int }

record FileMeta = { tag : Int }

data Foo = Foo { a : Int }

fun t (n : Int) : Time = Time { ms = n + millisPerSecond }

fun ms (x : Time) : Int =
  match x with
  | Time { ms } -> ms

fun fm (n : Int) : FileMeta = FileMeta { tag = n }

fun foo (n : Int) : Foo = Foo { a = n }

fun unfoo (f : Foo) : Int =
  match f with
  | Foo { a } -> a

fun s1 (p : G . Point) : G .Point = p

fun s2 (p : G. Point) : G.
  Point = p

fun main () = println (ms (t 1))
";
        let path = package(&dir, "own", src);
        std::fs::write(path.with_file_name("Geo.mw"), geo).expect("a module");
        let v = types_of(&dir, &path);
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        let time = Some("{ ms : Int } -> Time");
        assert_eq!(
            uses(&v, src, "type:Time"),
            BTreeMap::from([
                (at(src, ": Time =", 2, "Time"), mine(None)),
                (at(src, "Time { ms = n", 0, "Time"), mine(time)),
                (at(src, "(x : Time)", 5, "Time"), mine(None)),
                (at(src, "Time { ms }", 0, "Time"), mine(time)),
            ]),
            "{}",
            v["refs"]
        );
        assert_eq!(
            uses(&v, src, "type:FileMeta"),
            BTreeMap::from([
                (at(src, ": FileMeta =", 2, "FileMeta"), mine(None)),
                (
                    at(src, "FileMeta { tag", 0, "FileMeta"),
                    mine(Some("{ tag : Int } -> FileMeta"))
                ),
            ]),
            "{}",
            v["refs"]
        );
        let foo = Some("{ a : Int } -> Foo");
        assert_eq!(
            uses(&v, src, "type:Foo/Foo"),
            BTreeMap::from([
                (at(src, "Foo { a = n", 0, "Foo"), mine(foo)),
                (at(src, "Foo { a }", 0, "Foo"), mine(foo)),
            ]),
            "{}",
            v["refs"]
        );
        let theirs = (Value::from("own.Geo"), Value::Null);
        assert_eq!(
            uses(&v, src, "type:Point"),
            BTreeMap::from([
                (at(src, "G . Point)", 4, "Point"), theirs.clone()),
                (at(src, "G .Point =", 3, "Point"), theirs.clone()),
                (at(src, "G. Point)", 3, "Point"), theirs.clone()),
                (at(src, "G.\n  Point =", 5, "Point"), theirs.clone()),
            ]),
            "{}",
            v["refs"]
        );

        let src = "\
use Geo

fun f p =
  match p with
  | Point {} -> 1

fun main () = println 1
";
        let path = package(&dir, "bare", src);
        std::fs::write(path.with_file_name("Geo.mw"), geo).expect("a module");
        let v = types_of(&dir, &path);
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        assert_eq!(
            uses(&v, src, "type:Point"),
            BTreeMap::from([(
                at(src, "Point {}", 0, "Point"),
                (Value::from("bare.Geo"), Value::from("{  } -> Point"))
            )]),
            "{}",
            v["refs"]
        );
    }

    /// A record built, updated or matched with a label its type does not
    /// have, with one twice, or -- built -- without one, is wrong, and each
    /// is said where it is: a label at the label, one left out at the
    /// constructor. MeadowBoot took the first two for nothing, built the
    /// record without the field, and the program failed when it ran.
    #[test]
    fn a_label_a_record_does_not_have_or_has_twice_is_said_where_it_is() {
        let dir = meadow_scratch::scratch!("meadowboot-types-badlabels-{}", std::process::id());
        let src = "\
record Point = { x : Float, y : Float }

fun unknown () : Point = Point { z = 1.0, x = 1.0, y = 2.0 }

fun missing () : Point = Point { x = 1.0 }

fun twice () : Point = Point { x = 1.0, x = 2.0, y = 3.0 }

fun upd (p : Point) : Point = { p | z = 1.0 }

fun upd2 (p : Point) : Point = { p | x = 1.0, x = 2.0 }

fun pat (p : Point) : Float =
  match p with
  | Point { z = a } -> 1.0

fun pat2 (p : Point) : Float =
  match p with
  | Point { x = a, x = b } -> a

fun main () = println 1
";
        let path = package(&dir, "badlabels", src);
        let v = types_of(&dir, &path);
        let said: BTreeSet<(usize, String)> = v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let (a, b) = span_of(&e["span"]).unwrap();
                assert_eq!(a, b, "{e}");
                (a, e["message"].as_str().unwrap().to_string())
            })
            .collect();
        let at = |piece: &str, offset: usize| {
            src.find(piece).unwrap_or_else(|| panic!("no `{piece}`")) + offset
        };
        let wanted = BTreeSet::from([
            (
                at("Point { z = 1.0", 8),
                "`Point` has no field `z`".to_string(),
            ),
            (
                at("Point { x = 1.0 }", 0),
                "missing field `y` for `Point`".to_string(),
            ),
            (
                at("x = 2.0, y = 3.0", 0),
                "field `x` given twice".to_string(),
            ),
            (at("{ p | z", 6), "`Point` has no field `z`".to_string()),
            (at("x = 2.0 }", 0), "field `x` is updated twice".to_string()),
            (
                at("Point { z = a }", 8),
                "`Point` has no field `z`".to_string(),
            ),
            (at("x = b", 0), "field `x` bound twice".to_string()),
        ]);
        assert_eq!(said, wanted);
    }

    /// A parse error is said as `meadow-syntax/1` says it, and what parsed
    /// around it is typed.
    #[test]
    fn a_parse_error_is_said_and_the_rest_typed() {
        let dir = meadow_scratch::scratch!("meadowboot-types-parse-{}", std::process::id());
        let src = "fun f x = )\nfun g = 1\nfun h (y : Int) = g + y\n";
        let path = package(&dir, "parse", src);
        let v = types_of(&dir, &path);
        let out = run("syntax", &dir, &["--json".as_ref(), path.as_os_str()], None);
        let syntax: Value = serde_json::from_slice(&out.stdout).expect("the syntax tree");
        let said = syntax["errors"].as_array().unwrap();
        assert!(!said.is_empty());
        for e in said {
            assert!(
                v["errors"].as_array().unwrap().contains(e),
                "{e} is not said: {}",
                v["errors"]
            );
        }
        assert!(decl(&v, "value:f")["type"].is_null());
        // A literal's type is any number's until something says which.
        assert_eq!(decl(&v, "value:g")["type"], "n");
        let h = decl(&v, "value:h");
        assert_eq!(h["type"], "Int -> Int");
        assert_eq!(h["result"], "Int");
        assert!(
            v["calls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| at(src, &c["span"]) == "g + y" && at(src, &c["callee"]) == "+")
        );
        let refs = v["refs"].as_array().unwrap();
        assert!(
            refs.iter()
                .any(|r| at(src, &r["span"]) == "g" && r["id"] == "value:g" && r["type"] == "Int"),
            "{refs:?}"
        );
        // A file of no package is studied in one made for it.
        let alone = dir.join("Alone.mw");
        std::fs::write(&alone, src).expect("a file");
        let w = types_of(&dir, &alone);
        assert_eq!(decl(&w, "value:h")["type"], "Int -> Int");
    }

    /// A file and its text on standard input are the same answer -- and the
    /// text given is what is answered, not the file's -- and `--stdin` reads
    /// its count as `syntax` does.
    #[test]
    fn a_file_and_its_text_on_standard_input_agree() {
        let dir = meadow_scratch::scratch!("meadowboot-types-stdin-{}", std::process::id());
        let path = package(&dir, "piped", SHAPES);
        let from_file = types_of(&dir, &path);
        let len = SHAPES.len().to_string();
        let from_input = json_of(
            &run(
                "types",
                &dir,
                &["--stdin".as_ref(), len.as_ref(), path.as_os_str()],
                Some(SHAPES.as_bytes()),
            ),
            "its text",
        );
        assert_eq!(from_file, from_input);
        // An editor's buffer, not yet saved: what it holds is studied in
        // the package the file is in.
        let edited = SHAPES.replace("fun double x = x * 2", "fun double x = x * 2.0");
        let len = edited.len().to_string();
        let v = json_of(
            &run(
                "types",
                &dir,
                &["--stdin".as_ref(), len.as_ref(), path.as_os_str()],
                Some(edited.as_bytes()),
            ),
            "the edited text",
        );
        assert!(problems_of(edited.as_bytes(), &path.display().to_string(), &v, None).is_empty());
        assert_eq!(decl(&v, "value:double")["type"], "f -> f");
        for n in ["-1", "18446744073709551616", "67108865"] {
            let out = run(
                "types",
                &dir,
                &["--stdin".as_ref(), n.as_ref(), "x.mw".as_ref()],
                Some(b""),
            );
            assert_eq!(out.status.code(), Some(2), "--stdin {n}");
            assert!(out.stdout.is_empty());
        }
        let short = run(
            "types",
            &dir,
            &["--stdin".as_ref(), "100".as_ref(), "x.mw".as_ref()],
            Some(b"fun f = 1"),
        );
        assert_eq!(short.status.code(), Some(1));
        assert!(short.stdout.is_empty());
        let bad = run(
            "types",
            &dir,
            &["--stdin".as_ref(), "1".as_ref(), "x.mw".as_ref()],
            Some(b"\xff"),
        );
        assert_eq!(bad.status.code(), Some(1));
        assert!(bad.stdout.is_empty());
        let missing = run("types", &dir, &[dir.join("none.mw").as_os_str()], None);
        assert_eq!(missing.status.code(), Some(1));
        // A file of no package whose name makes the package made for it
        // impossible to write: said, not answered with nothing typed.
        let long = dir.join(format!("{}.mw", "a".repeat(300)));
        let out = run(
            "types",
            &dir,
            &["--stdin".as_ref(), "10".as_ref(), long.as_os_str()],
            Some(b"fun f = 1\n"),
        );
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("cannot be typed"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A source that uses the package `Mira` its package depends on.
    const UNSAVED: &str = "use Mira as M\n\nfun g = M.greet 1\n";

    /// A package `name` in `dir` that depends on a package `Mira` beside
    /// it, which exports `greet`, and whose `src/` has nothing in it yet:
    /// the path its `Main.mw` will have.
    fn unsaved_with_dependency(dir: &Path, name: &str) -> PathBuf {
        let mira = dir.join("Mira");
        std::fs::create_dir_all(mira.join("src")).expect("a directory");
        std::fs::write(
            mira.join("Meadow.toml"),
            "[package]\nname = \"Mira\"\nversion = \"0.1.0\"\n",
        )
        .expect("a manifest");
        std::fs::write(
            mira.join("src").join("Lib.mw"),
            "@pub fun greet (x : Int) : Int = x + 1\n",
        )
        .expect("a source");
        let root = dir.join(name);
        std::fs::create_dir_all(root.join("src")).expect("a directory");
        std::fs::write(
            root.join("Meadow.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n\
                 [dependencies]\nMira = {{ path = \"../Mira\" }}\n"
            ),
        )
        .expect("a manifest");
        root.join("src").join("Main.mw")
    }

    /// `v`, the types of `UNSAVED`, has nothing wrong in it, and its use
    /// of `greet` is the dependency's.
    fn greets(v: &Value, what: &str) {
        assert!(
            v["errors"].as_array().is_some_and(|e| e.is_empty()),
            "{what}: {v}"
        );
        let used = UNSAVED.rfind("greet").unwrap();
        let refs = v["refs"]
            .as_array()
            .unwrap_or_else(|| panic!("{what}: {v}"));
        let r = refs
            .iter()
            .find(|r| span_of(&r["span"]) == Some((used, used + "greet".len())))
            .unwrap_or_else(|| panic!("{what}: no use of `greet` in {refs:?}"));
        assert_eq!(r["id"], "value:greet", "{what}: {r}");
        assert_eq!(r["module"], "Mira", "{what}: {r}");
        assert_eq!(r["type"], "Int -> Int", "{what}: {r}");
    }

    /// An editor's buffer for a file of a package's `src/` that is not on
    /// the disk yet is a module of that package, as it will be once saved:
    /// studied with what the package depends on, not alone -- whether its
    /// path is absolute or relative. A relative path is read from where the
    /// shell's `PWD` says it is, so each run here is given one: MeadowBoot
    /// reads it, not the directory it is started in. A file the package's
    /// build would not read -- outside its `src/`, under a `target`
    /// directory there, or not ending in a lowercase `.mw` -- is still no
    /// module of it, and is studied alone.
    #[test]
    fn an_unsaved_file_is_studied_with_its_package() {
        let dir = meadow_scratch::scratch!("meadowboot-types-unsaved-{}", std::process::id());
        let path = unsaved_with_dependency(&dir, "Fresh");
        let len = UNSAVED.len().to_string();
        let typed = |file: &Path, from: &Path, text: &str| {
            let n = text.len().to_string();
            let mut c = command("types", from);
            c.env("PWD", from)
                .args([
                    "--json".as_ref(),
                    "--stdin".as_ref(),
                    n.as_ref(),
                    file.as_os_str(),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = c.spawn().expect("MeadowBoot runs");
            child
                .stdin
                .take()
                .expect("its input")
                .write_all(text.as_bytes())
                .expect("the source is written");
            let out = child.wait_with_output().expect("MeadowBoot runs");
            json_of(&out, &file.display().to_string())
        };
        let src = dir.join("Fresh").join("src");
        for (file, from) in [
            (path.clone(), dir.to_path_buf()),
            (PathBuf::from("Fresh/src/Main.mw"), dir.to_path_buf()),
            (PathBuf::from("Main.mw"), src.clone()),
        ] {
            let what = format!("{} from {}", file.display(), from.display());
            greets(&typed(&file, &from, UNSAVED), &what);
        }
        // Its syntax, which reads nothing but the text.
        let out = run(
            "syntax",
            &dir,
            &[
                "--json".as_ref(),
                "--stdin".as_ref(),
                len.as_ref(),
                path.as_os_str(),
            ],
            Some(UNSAVED.as_bytes()),
        );
        let tree = json_of(&out, "its syntax");
        assert_eq!(tree["errors"], serde_json::json!([]), "{tree}");
        // What the build would not read is studied alone, as before: typed,
        // but without the package's dependencies.
        for alone in [
            dir.join("Fresh").join("Notes.mw"),
            src.join("target").join("Built.mw"),
            src.join("Shouted.MW"),
        ] {
            let v = typed(&alone, &dir, UNSAVED);
            let errors = v["errors"].as_array().expect("its errors");
            assert!(
                errors.len() == 1
                    && errors[0]["message"]
                        .as_str()
                        .is_some_and(|m| m.contains("no module `Mira`")),
                "{}: {v}",
                alone.display()
            );
            assert_eq!(decl(&v, "value:g")["type"], "a", "{}", alone.display());
        }
        assert!(!path.exists(), "nothing writes the file");
    }

    /// Brackets are never cut: an operator applied to an operand in
    /// brackets spans them, and so does an operator in brackets applied.
    /// And the rest of what is not a plain name: an arrow's result that is
    /// an arrow with an effect, in brackets; an effect's operation a handler
    /// names, a use of it.
    #[test]
    fn spans_keep_their_brackets() {
        let dir = meadow_scratch::scratch!("meadowboot-types-brackets-{}", std::process::id());
        let src = "\
use Std.Collections.Vector as V

fun f a b c = (a + b) * c

fun g a b = a * (b + 1)

fun h x = -(x + 1)

fun k = (+) 1 2

fun m xs = (xs) |> (V.len)

fun chain a b c = a + b + c

fun adder : Int -> (Int -> Int ! e) ! e
fun adder x = \\y -> x + y

effect Ask { ask : () -> Int }

fun asked () : Int ! { Ask | e } = ask ()

fun answered = handle asked () with { ask u k -> k 1 }
";
        let path = package(&dir, "brackets", src);
        let v = types_of(&dir, &path);
        assert!(
            v["errors"].as_array().unwrap().is_empty(),
            "{}",
            v["errors"]
        );
        let calls = v["calls"].as_array().unwrap();
        let call = |whole: &str| {
            calls
                .iter()
                .find(|c| at(src, &c["span"]) == whole)
                .unwrap_or_else(|| panic!("no call `{whole}` in {calls:?}"))
        };
        let callee = |whole: &str| at(src, &call(whole)["callee"]).to_string();
        let args = |whole: &str| -> Vec<String> {
            call(whole)["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| at(src, &a["span"]).to_string())
                .collect()
        };
        assert_eq!(callee("(a + b) * c"), "*");
        assert_eq!(args("(a + b) * c"), ["a + b", "c"]);
        assert_eq!(callee("a * (b + 1)"), "*");
        assert_eq!(callee("-(x + 1)"), "-");
        assert_eq!(callee("(+) 1 2"), "(+)");
        assert_eq!(callee("(xs) |> (V.len)"), "V.len");
        assert_eq!(args("(xs) |> (V.len)"), ["xs"]);
        // A run of a chain: no node, but from an operand to an operand.
        assert_eq!(args("a + b + c"), ["a + b", "c"]);
        for e in v["exprs"].as_array().unwrap() {
            let t = at(src, &e["span"]);
            let open = t.matches('(').count();
            assert_eq!(open, t.matches(')').count(), "brackets cut: {t:?}");
        }
        let adder: Vec<&Value> = v["decls"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["id"] == "value:adder")
            .collect();
        for d in &adder {
            assert_eq!(d["type"], "Int -> (Int -> Int ! e) ! e", "{d}");
        }
        assert_eq!(adder[1]["result"], "(Int -> Int ! e) ! e");
        let refs = v["refs"].as_array().unwrap();
        let handled = refs
            .iter()
            .filter(|r| at(src, &r["span"]) == "ask" && r["id"] == "effect:Ask/ask")
            .count();
        assert_eq!(handled, 2, "the call and the handler's arm: {refs:?}");
        let ask = span_of(&decl(&v, "effect:Ask")["span"]).unwrap();
        assert!(
            refs.iter()
                .all(|r| !(ask.0..ask.1).contains(&span_of(&r["span"]).unwrap().0)),
            "a declaration's own name among the uses: {refs:?}"
        );
    }

    /// Broken lines, for the declarations around them: a bare keyword, an
    /// unfinished binding, a `match` with no arms, brackets left open.
    const BROKEN: &[&str] = &[
        "fun typing",
        "fun t x =",
        "fun t x = (1 +",
        ")",
        "]",
        "}",
        "data T =",
        "fun t : Int ->",
        "= 3",
        "| x -> y",
        "in",
        "else 2",
        "fun t x = [1, 2",
        "record R = { a : Int,",
        "fun t = if True then 1",
        "fun t = match 1 with",
        "@derive(",
        "use Std.",
        "fun",
        "fun t x = x +\n  ",
        "effect E {",
        "trait Tr a {",
        "def",
        "fun t = \"unterminated",
        "fun t = (",
        "fun t = 1 2 )",
        "$$",
        "fun t = \\x ->",
        "let x = 1",
    ];

    /// A source of good declarations, `okN`, and broken lines between them,
    /// from `seed`: always ending in a good one.
    fn mixed(seed: &mut u64) -> String {
        let mut next = |n: u64| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed % n
        };
        let mut parts = Vec::new();
        let mut k = 0;
        for _ in 0..3 + next(7) {
            if next(2) == 0 {
                parts.push(format!("fun ok{k} = {k}"));
                k += 1;
            } else {
                parts.push(BROKEN[next(BROKEN.len() as u64) as usize].to_string());
            }
        }
        parts.push(format!("fun ok{k} = {k}"));
        parts.join("\n\n") + "\n"
    }

    /// Each good declaration of `source` -- `okN`, a node of its own with no
    /// node the parser skipped in it and nothing said wrong in it, nor where
    /// it ends, which is where the parser finds a declaration unfinished --
    /// that has no type.
    fn untyped_good(dir: &Path, path: &Path) -> Vec<String> {
        fn skipped(v: &Value) -> bool {
            v["kind"] == "ErrorNode" || v["children"].as_array().into_iter().flatten().any(skipped)
        }
        let v = types_of(dir, path);
        let tree = syntax_of(dir, path);
        let errors: Vec<usize> = v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| span_of(&e["span"]).map(|s| s.0))
            .collect();
        let mut bad = Vec::new();
        for c in tree["tree"]["children"].as_array().into_iter().flatten() {
            let id = c["id"].as_str().unwrap_or("");
            let Some((a, b)) = span_of(&c["span"]) else {
                continue;
            };
            if !id.starts_with("value:ok")
                || skipped(c)
                || errors.iter().any(|e| a <= *e && *e <= b)
            {
                continue;
            }
            let typed = v["decls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| span_of(&d["span"]) == Some((a, b)) && d["type"].is_string());
            if !typed {
                bad.push(id.to_string());
            }
        }
        bad
    }

    /// Whatever is broken around them, the declarations that parse are
    /// typed: a trial blanking of the part before a problem is given back
    /// where blanking something else put it right. Over sources made from
    /// fixed seeds, and those that once lost a good declaration.
    #[test]
    fn every_good_declaration_around_broken_lines_is_typed() {
        let dir = meadow_scratch::scratch!("meadowboot-types-mixed-{}", std::process::id());
        let mut sources: Vec<String> = vec![
            "fun ok0 = 1\n\nfun ok1 = ok0\n\nfun\n".to_string(),
            "fun ok0 x = x + 1\n\nfun ok1 = ok0 2\n\ndef\n\nfun ok2 = ok1 + 1\n".to_string(),
            "fun ok0 = 1\n\nfun\n\nfun ok1 = ok0\n".to_string(),
            "fun ok0 = 0\n\nfun t = match 1 with\n\nin\n\nfun\n\nfun ok2 = 2\n".to_string(),
            (0..12)
                .map(|n| format!("fun ok{n} = {n}\n\nfun\n\n"))
                .collect::<String>()
                + "fun ok12 = 12\n",
        ];
        for mut seed in [1u64, 2, 3] {
            seed = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
            for _ in 0..20 {
                sources.push(mixed(&mut seed));
            }
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let found = std::sync::Mutex::new(Vec::<String>::new());
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(src) = sources.get(i) else { break };
                        let path = dir.join(format!("Mixed{i}.mw"));
                        std::fs::write(&path, src).expect("a file");
                        let bad = untyped_good(&dir, &path);
                        if !bad.is_empty() {
                            found
                                .lock()
                                .unwrap()
                                .push(format!("{bad:?} untyped in:\n{src}"));
                        }
                    }
                });
            }
        });
        let found = found.into_inner().unwrap();
        assert!(
            found.is_empty(),
            "{} of {} sources:\n\n{}",
            found.len(),
            sources.len(),
            found.join("\n")
        );
    }

    /// What a macro writes over one span is one call there, its callee and
    /// arguments inside it; and a pattern synonym used is no expression of
    /// its matcher's.
    #[test]
    fn a_macro_s_calls_and_a_synonym_s_matcher_are_not_written_ones() {
        let dir = meadow_scratch::scratch!("meadowboot-types-macro-{}", std::process::id());
        let src = "\
macro twice
  | ($f : expr, $x : expr) -> { let go n = $f ($f n) in go $x }

pattern Pair x y = (x, y)

fun inc x = x + 1

fun s3 = twice!(inc, (5))

fun s5 p = match p with | Pair a b -> a + b
";
        let path = package(&dir, "mac", src);
        let v = types_of(&dir, &path);
        let pair = src.rfind("Pair").unwrap();
        for e in v["exprs"].as_array().unwrap() {
            assert!(
                span_of(&e["span"]) != Some((pair, pair + 4)),
                "the matcher as an expression: {e}"
            );
        }
    }

    /// A part that does not parse is blanked, and only it: the declaration
    /// after a problem said where it begins is typed, and what used the part
    /// blanked is not said to use what is not there. And a source of many
    /// problems is answered in time proportional to its problems, not to their
    /// square. (This input is blanked by the first pass, which
    /// blanks every part that is no declaration, so the round-by-round
    /// fallback is not timed here.)
    #[test]
    fn a_parse_error_blanks_only_its_own_part() {
        let dir = meadow_scratch::scratch!("meadowboot-types-blank-{}", std::process::id());
        let src = "\
fun good x = x + 1

fun bad (y : Int) : Int = y ++ \"s\"

fun broken a = (a +

fun after = good 2

fun last = bad 1 + after

fun usesBroken = broken 1
";
        let path = package(&dir, "blank", src);
        let v = types_of(&dir, &path);
        assert!(decl(&v, "value:broken")["type"].is_null());
        assert_eq!(decl(&v, "value:after")["type"], "n");
        assert_eq!(decl(&v, "value:last")["type"], "Int");
        for e in v["errors"].as_array().unwrap() {
            let m = e["message"].as_str().unwrap();
            assert!(
                !m.contains("after") && !m.contains("broken"),
                "said only for the blanking: {e}"
            );
        }
        assert!(
            v["refs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| at(src, &r["span"]) == "after" && r["type"] == "Int"),
            "{}",
            v["refs"]
        );

        let base = dir.join("Small.mw");
        std::fs::write(&base, "fun ok = 1\n").expect("a file");
        let source = |name: &str, problems: usize| {
            let file = dir.join(name);
            let text = format!("fun ok = 1\n{}\nfun later = ok\n", ")".repeat(problems));
            std::fs::write(&file, &text).expect("a file");
            file
        };
        let (fewer, more) = (20_000, 100_000);
        let few = source("Few.mw", fewer);
        let many = source("Many.mw", more);
        let timed = |file: &Path| {
            let start = std::time::Instant::now();
            let out = run("types", &dir, &["--json".as_ref(), file.as_os_str()], None);
            assert!(out.status.success(), "types {}", file.display());
            (start.elapsed(), out)
        };
        // Load only ever adds time, so the faster of two runs is the better
        // measure of a one-line file, which everything below is measured from.
        let small = timed(&base).0.min(timed(&base).0);
        let (few_typed, _) = timed(&few);
        let (many_typed, out) = timed(&many);
        let w = json_of(&out, "many problems");
        assert_eq!(w["errors"].as_array().unwrap().len(), more);
        assert_eq!(decl(&w, "value:ok")["type"], "n");
        // What the problems cost is the time past a one-line file's. Five
        // times the problems cost about five times as much when recovery is
        // linear, and up to twenty-five times when recovery walks every part
        // for each problem: with the first pass taken out, that took 8 to 10
        // seconds at 20000 problems and 46 at 40000, so minutes at 100000. A
        // runner stretches both runs alike, so the ratio holds where a fixed
        // bound did not: on CI a one-line file has taken 22 seconds. Ten
        // times, with room for noise, sits between the two.
        let cost = |t: Duration| t.saturating_sub(small);
        assert!(
            cost(many_typed) < cost(few_typed) * 10 + Duration::from_secs(15),
            "{many_typed:?} to type {more} problems and {few_typed:?} to type {fewer}, \
             where a one-line file took {small:?}"
        );
    }

    /// A file's `file:` uri, as an editor writes one.
    fn uri(p: &Path) -> String {
        let s = p.display().to_string();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).replace('\\', "/");
        if s.starts_with('/') {
            format!("file://{s}")
        } else {
            format!("file:///{s}")
        }
    }

    /// A language server, run in `dir`, spoken to from the test: each
    /// message it writes is read on a thread of its own.
    struct Server {
        child: Child,
        to: std::process::ChildStdin,
        from: mpsc::Receiver<Value>,
        next: u64,
    }

    impl Server {
        fn start(dir: &Path) -> Server {
            Server::start_with(dir, &repo().join("lib").join("Std"))
        }

        /// A server given the standard library's sources at `std`.
        fn start_with(dir: &Path, std: &Path) -> Server {
            let mut child = command("lsp", dir)
                .env("MEADOWBOOT_STD", std)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("the server starts");
            let to = child.stdin.take().expect("its input");
            let mut out = BufReader::new(child.stdout.take().expect("its output"));
            let (send, from) = mpsc::channel();
            std::thread::Builder::new()
                .stack_size(256 << 20)
                .spawn(move || {
                    while let Some(m) = message(&mut out) {
                        if send.send(m).is_err() {
                            break;
                        }
                    }
                })
                .expect("a thread");
            let mut s = Server {
                child,
                to,
                from,
                next: 1,
            };
            s.request(
                "initialize",
                serde_json::json!({"processId": null, "rootUri": null, "capabilities": {}}),
            );
            s.notify("initialized", serde_json::json!({}));
            s
        }

        fn send(&mut self, msg: Value) {
            let body = msg.to_string();
            write!(self.to, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("a message");
            self.to.flush().expect("a message");
        }

        fn notify(&mut self, method: &str, params: Value) {
            self.send(serde_json::json!({"jsonrpc": "2.0", "method": method, "params": params}));
        }

        /// The answer to a request: what it says, or why there is none. A
        /// server that says nothing for ten minutes has failed.
        fn request(&mut self, method: &str, params: Value) -> Value {
            let id = self.next;
            self.next += 1;
            self.send(
                serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method,
                "params": params}),
            );
            loop {
                match self.from.recv_timeout(Duration::from_secs(600)) {
                    Ok(m) if m["id"] == id && m.get("method").is_none() => return m,
                    Ok(_) => {}
                    Err(e) => {
                        let _ = self.child.kill();
                        panic!("no answer to {method}: {e}");
                    }
                }
            }
        }

        fn open(&mut self, path: &Path, text: &str) {
            self.open_uri(&uri(path), text);
        }

        /// A document opened at `uri`, written as the editor writes it.
        fn open_uri(&mut self, uri: &str, text: &str) {
            self.notify(
                "textDocument/didOpen",
                serde_json::json!({"textDocument": {"uri": uri, "languageId": "meadow",
                    "version": 1, "text": text}}),
            );
        }

        /// What the server next says is wrong in the document at `path`:
        /// asked before any request, which would pass over it.
        fn diagnostics(&mut self, path: &Path) -> Vec<Value> {
            let want = uri(path);
            loop {
                match self.from.recv_timeout(Duration::from_secs(600)) {
                    Ok(m)
                        if m["method"] == "textDocument/publishDiagnostics"
                            && m["params"]["uri"] == want.as_str() =>
                    {
                        return m["params"]["diagnostics"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let _ = self.child.kill();
                        panic!("no diagnostics for {want}: {e}");
                    }
                }
            }
        }

        fn close(&mut self, path: &Path) {
            self.notify(
                "textDocument/didClose",
                serde_json::json!({"textDocument": {"uri": uri(path)}}),
            );
        }

        fn types(&mut self, path: &Path) -> Value {
            self.types_uri(&uri(path))
        }

        fn types_uri(&mut self, uri: &str) -> Value {
            self.request(
                "meadowboot/types",
                serde_json::json!({"textDocument": {"uri": uri}}),
            )
        }

        fn syntax(&mut self, path: &Path) -> Value {
            self.request(
                "meadowboot/syntax",
                serde_json::json!({"textDocument": {"uri": uri(path)}}),
            )
        }

        fn change(&mut self, path: &Path, text: &str, version: u64) {
            self.notify(
                "textDocument/didChange",
                serde_json::json!({"textDocument": {"uri": uri(path), "version": version},
                    "contentChanges": [{"text": text}]}),
            );
        }

        fn stop(mut self) {
            self.request("shutdown", Value::Null);
            self.notify("exit", Value::Null);
            for _ in 0..200 {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = self.child.kill();
            panic!("the server did not exit");
        }
    }

    /// One message of the language server's, read off its output.
    fn message(from: &mut impl BufRead) -> Option<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if from.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.strip_prefix("Content-Length:") {
                length = n.trim().parse::<usize>().ok();
            }
        }
        let mut body = vec![0; length?];
        from.read_exact(&mut body).ok()?;
        use serde::Deserialize;
        let mut de = serde_json::Deserializer::from_slice(&body);
        de.disable_recursion_limit();
        Value::deserialize(&mut de).ok()
    }

    /// `meadowboot/types` answers an open document as `meadowboot types`
    /// answers its text, edits not yet saved included -- one that does not
    /// parse too.
    #[test]
    fn the_language_server_answers_a_document_s_types() {
        let dir = meadow_scratch::scratch!("meadowboot-types-lsp-{}", std::process::id());
        let path = package(&dir, "served", SHAPES);
        let edited = SHAPES.replace(
            "fun double x = x * 2",
            "fun double x = x * 2.0\nfun oops = )",
        );
        let mut server = Server::start(&dir);
        server.open(&path, &edited);
        let answer = server.types(&path);
        let missing = server.types(&dir.join("not-open.mw"));
        server.close(&path);
        server.stop();
        let v = &answer["result"];
        assert!(answer.get("error").is_none(), "{answer}");
        assert_eq!(missing["result"], Value::Null, "{missing}");
        let name = v["file"].as_str().unwrap_or("").to_string();
        let problems = problems_of(edited.as_bytes(), &name, v, None);
        assert!(problems.is_empty(), "{problems:?}");
        let len = edited.len().to_string();
        let cli = json_of(
            &run(
                "types",
                &dir,
                &["--stdin".as_ref(), len.as_ref(), name.as_ref()],
                Some(edited.as_bytes()),
            ),
            "the same text",
        );
        assert_eq!(*v, cli);
        assert_eq!(decl(v, "value:double")["type"], "f -> f");
        assert!(decl(v, "value:oops")["type"].is_null());
        assert_eq!(decl(v, "value:area")["type"], "Shape -> Float");
    }

    /// A part is blanked only where blanking it is what puts the text
    /// right: a line left unfinished blanks itself, not the declaration
    /// before it, however the problem is said.
    #[test]
    fn an_unfinished_line_blanks_only_itself() {
        let dir = meadow_scratch::scratch!("meadowboot-types-unfinished-{}", std::process::id());
        for (i, rest) in ["", " x =", " = 1 +", " : Int ->"].iter().enumerate() {
            let src = format!(
                "fun good x = x + 1\n\nfun user = good 2\n\nfun typing{rest}\n\nfun later = user + 1\n"
            );
            let path = dir.join(format!("Unfinished{i}.mw"));
            std::fs::write(&path, &src).expect("a file");
            let v = types_of(&dir, &path);
            assert_eq!(
                decl(&v, "value:user")["type"],
                "n",
                "`typing{rest}`: {}",
                v["decls"]
            );
            assert_eq!(
                decl(&v, "value:later")["type"],
                "n",
                "`typing{rest}`: {}",
                v["decls"]
            );
            assert!(decl(&v, "value:typing")["type"].is_null(), "`typing{rest}`");
            assert!(
                v["refs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| at(&src, &r["span"]) == "user" && r["id"] == "value:user"),
                "`typing{rest}`: {}",
                v["refs"]
            );
            assert!(!v["errors"].as_array().unwrap().is_empty());
        }
    }

    /// What the study says is wrong is kept unless it is only that a name a
    /// blanked part declared is not there -- in the namespace it declared it
    /// in: a record's field excuses no variable, and a type no constructor.
    /// And a declaration that does not parse declares no type.
    #[test]
    fn only_what_blanking_made_is_not_said() {
        let dir = meadow_scratch::scratch!("meadowboot-types-hidden-{}", std::process::id());
        let field = dir.join("Field.mw");
        std::fs::write(
            &field,
            "record R = { name : String, oops = }\n\nfun greet = \"hi \" ++ name\n",
        )
        .expect("a file");
        let v = types_of(&dir, &field);
        let said: Vec<&str> = v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["message"].as_str().unwrap())
            .collect();
        assert!(said.contains(&"undefined variable: name"), "{said:?}");
        assert!(decl(&v, "type:R")["type"].is_null(), "{}", v["decls"]);
        assert!(decl(&v, "value:greet")["type"].is_null());

        let ctor = dir.join("Ctor.mw");
        std::fs::write(
            &ctor,
            "data D = Foo | Bar (\n\nfun f (x : Foo) = x\n\nfun g = Bar\n",
        )
        .expect("a file");
        let v = types_of(&dir, &ctor);
        let said: Vec<&str> = v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["message"].as_str().unwrap())
            .collect();
        // `Bar` is only missing because `D` was blanked; `Foo` is no type
        // whatever `D` is.
        assert!(!said.iter().any(|m| m.contains("`Bar`")), "{said:?}");
        assert!(said.contains(&"unknown type `Foo`"), "{said:?}");
        assert!(decl(&v, "type:D")["type"].is_null(), "{}", v["decls"]);
    }

    /// A module of the standard library open in the editor, with edits not
    /// saved, is not what a study reads -- it reads the library from the
    /// disk -- so the ids of what it declares are the disk's too.
    #[test]
    fn the_standard_library_is_read_as_the_study_reads_it() {
        let dir = meadow_scratch::scratch!("meadowboot-types-std-{}", std::process::id());
        let std_copy = dir.join("Std");
        copy_tree(&repo().join("lib").join("Std"), &std_copy);
        let main = "use Std.Collections.Vector as V\n\nfun g xs = V.map (\\x -> x) xs\n\nfun h xs = V.len xs\n";
        let path = package(&dir, "Ls", main);
        let vector = std_copy.join("src").join("Collections").join("Vector.mw");
        let text = std::fs::read_to_string(&vector).expect("the library's source");
        let mut server = Server::start_with(&dir, &std_copy);
        server.open(&path, main);
        server.open(&vector, &format!("{}{text}", "-- padding\n".repeat(40)));
        let answer = server.types(&path);
        server.stop();
        let refs = answer["result"]["refs"]
            .as_array()
            .unwrap_or_else(|| panic!("{answer}"));
        for (name, id) in [("map", "value:map"), ("len", "value:len")] {
            assert!(
                refs.iter().any(|r| at(main, &r["span"]) == name
                    && r["id"] == id
                    && r["module"] == "Std.Collections.Vector"),
                "no `{name}`: {refs:?}"
            );
        }
    }

    /// `from`'s files and directories under `to`, but what builds wrote.
    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).expect("a directory");
        for entry in std::fs::read_dir(from).expect("a directory").flatten() {
            let p = entry.path();
            let name = entry.file_name();
            if p.is_dir() {
                if name != "target" {
                    copy_tree(&p, &to.join(&name));
                }
            } else {
                std::fs::copy(&p, to.join(&name)).expect("a copy");
            }
        }
    }

    /// What another module of the package declares is found as the editor
    /// holds it, edits not yet saved included -- where its binders were
    /// declared, as the study read it. And a document that does not parse
    /// is answered for the parts that do.
    #[test]
    fn the_language_server_reads_other_modules_as_the_editor_holds_them() {
        let dir = meadow_scratch::scratch!("meadowboot-types-modules-{}", std::process::id());
        let main = "mod Helper\n\nuse Lq.Helper (helper)\n\nfun g = helper 1\n";
        let disk = "@pub fun other (x : Int) : Int = x\n@pub fun helper (x : Int) : Int = x\n";
        let held = "@pub fun helper (x : Int) : Int = x\n@pub fun other (x : Int) : Int = x\n";
        let path = package(&dir, "Lq", main);
        let helper = path.with_file_name("Helper.mw");
        std::fs::write(&helper, disk).expect("a module");
        let broken = path.with_file_name("Broken.mw");
        let broken_text = "fun f x = )\nfun g = 3\nfun h = g\n";
        let mut server = Server::start(&dir);
        server.open(&path, main);
        server.open(&helper, held);
        let first = server.types(&path);
        let moved = format!("\n\n-- moved\n{held}");
        server.change(&helper, &moved, 2);
        let second = server.types(&path);
        server.open(&broken, broken_text);
        let third = server.types(&broken);
        server.stop();
        // The use in `g`, not the name the `use` brings.
        let used = main.rfind("helper").unwrap();
        for (answer, what) in [(&first, "reordered"), (&second, "moved down")] {
            let refs = answer["result"]["refs"]
                .as_array()
                .unwrap_or_else(|| panic!("{answer}"));
            let r = refs
                .iter()
                .find(|r| span_of(&r["span"]) == Some((used, used + "helper".len())))
                .unwrap_or_else(|| panic!("{what}: no use of `helper` in {refs:?}"));
            assert_eq!(r["id"], "value:helper", "{what}: {r}");
            assert_eq!(r["module"], "Lq.Helper", "{what}: {r}");
            assert_eq!(r["type"], "Int -> Int", "{what}: {r}");
        }
        let v = &third["result"];
        assert!(third.get("error").is_none(), "{third}");
        assert!(decl(v, "value:f")["type"].is_null());
        assert_eq!(decl(v, "value:g")["type"], "n");
        assert_eq!(decl(v, "value:h")["type"], "n");
        for e in v["errors"].as_array().unwrap() {
            assert!(
                !e["message"].as_str().unwrap().contains("undefined"),
                "said only for the blanking: {e}"
            );
        }
    }

    /// A document opened for a file of a package's `src/` that is not on
    /// the disk yet is a module of that package: nothing is said to be
    /// wrong in what it uses of the package's dependencies, and its types
    /// are theirs.
    #[test]
    fn the_language_server_studies_an_unsaved_file_with_its_package() {
        let dir = meadow_scratch::scratch!("meadowboot-types-lsp-unsaved-{}", std::process::id());
        let path = unsaved_with_dependency(&dir, "Opened");
        let mut server = Server::start(&dir);
        server.open(&path, UNSAVED);
        let said = server.diagnostics(&path);
        let answer = server.types(&path);
        server.close(&path);
        server.stop();
        let wrong: Vec<&Value> = said
            .iter()
            .filter(|d| {
                d["severity"] == 1 || d["message"].as_str().is_some_and(|m| m.contains("module"))
            })
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        assert!(answer.get("error").is_none(), "{answer}");
        greets(&answer["result"], "the language server");
        assert!(!path.exists(), "nothing writes the file");
    }

    /// An unsaved module of a package, opened at a path the editor spells
    /// otherwise than the package is spelt -- the drive's letter in lower
    /// case and escaped, a directory above `src/` in upper case, as the
    /// disk on Windows allows -- is the module its path from `src/` names:
    /// another module that uses it finds it, and it is typed.
    #[cfg(windows)]
    #[test]
    fn an_unsaved_module_spelled_otherwise_is_its_package_s() {
        let dir = meadow_scratch::scratch!("meadowboot-types-lsp-cased-{}", std::process::id());
        let main = "use Cased.Helper (helper)\n\nfun g = helper 1\n";
        let held = "@pub fun helper (x : Int) : Int = x\n";
        let path = package(&dir, "Cased", main);
        let helper = path.with_file_name("Helper.mw");
        let written = uri(&helper);
        let (scheme, rest) = written.split_at("file:///".len());
        let mut cs = rest.chars();
        let drive = cs.next().expect("a drive").to_ascii_lowercase();
        assert_eq!(cs.next(), Some(':'), "{written}");
        let shouted =
            format!("{scheme}{drive}%3A{}", cs.as_str()).replace("/Cased/src/", "/CASED/src/");
        assert!(shouted.contains("/CASED/src/Helper.mw"), "{shouted}");
        let mut server = Server::start(&dir);
        server.open(&path, main);
        server.open_uri(&shouted, held);
        let using = server.types(&path);
        let own = server.types_uri(&shouted);
        server.stop();
        let v = &using["result"];
        assert!(
            v["errors"].as_array().is_some_and(|e| e.is_empty()),
            "{using}"
        );
        let used = main.rfind("helper").unwrap();
        let refs = v["refs"].as_array().unwrap_or_else(|| panic!("{using}"));
        let r = refs
            .iter()
            .find(|r| span_of(&r["span"]) == Some((used, used + "helper".len())))
            .unwrap_or_else(|| panic!("no use of `helper` in {refs:?}"));
        assert_eq!(r["id"], "value:helper", "{r}");
        assert_eq!(r["module"], "Cased.Helper", "{r}");
        assert_eq!(r["type"], "Int -> Int", "{r}");
        let w = &own["result"];
        assert!(
            w["errors"].as_array().is_some_and(|e| e.is_empty()),
            "{own}"
        );
        assert_eq!(decl(w, "value:helper")["type"], "Int -> Int");
        assert!(!helper.exists(), "nothing writes the file");
    }

    /// The package a source is in: the nearest directory above it with a
    /// manifest.
    fn package_of(file: &Path) -> Option<PathBuf> {
        file.ancestors()
            .skip(1)
            .find(|d| d.join("Meadow.toml").is_file())
            .map(Path::to_path_buf)
    }

    /// Every source in the repository is answered, as an editor would ask:
    /// opened in a language server, its types asked, and closed -- each
    /// package's files of one server, which studies the package once. No
    /// answer is an error, every one is the format's, its spans in the
    /// text and on characters' boundaries and those of its expressions and
    /// calls its syntax tree's nodes', its names and expressions in order.
    #[test]
    fn every_source_is_answered_by_meadowboot_types() {
        let files: Vec<PathBuf> = super::syntax_json::every_source();
        assert!(files.len() > 150, "only {} sources found", files.len());
        let mut groups: BTreeMap<Option<PathBuf>, Vec<PathBuf>> = BTreeMap::new();
        for f in files.iter().cloned() {
            groups.entry(package_of(&f)).or_default().push(f);
        }
        let groups: Vec<Vec<PathBuf>> = groups.into_values().collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let jobs = std::thread::available_parallelism().map_or(4, |n| n.get().min(6));
        let found = std::sync::Mutex::new((Vec::<String>::new(), 0usize, 0usize));
        std::thread::scope(|s| {
            for w in 0..jobs {
                let (next, found, groups) = (&next, &found, &groups);
                s.spawn(move || {
                    let dir = meadow_scratch::scratch!(
                        "meadowboot-types-every-{}-{w}",
                        std::process::id()
                    );
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(group) = groups.get(i) else { break };
                        let mut server = Server::start(&dir);
                        for path in group {
                            let source = std::fs::read(path).expect("a source");
                            let Ok(text) = std::str::from_utf8(&source) else {
                                found.lock().unwrap().2 += 1;
                                continue;
                            };
                            server.open(path, text);
                            let answer = server.types(path);
                            let tree = server.syntax(path);
                            server.close(path);
                            let mut bad = Vec::new();
                            if let Some(e) = answer.get("error") {
                                bad.push(format!("refused: {e}"));
                            } else {
                                let v = &answer["result"];
                                let name = v["file"].as_str().unwrap_or("").to_string();
                                let nodes = Nodes::of(&tree["result"]["tree"]);
                                bad.extend(problems_of(&source, &name, v, Some(&nodes)));
                            }
                            let mut found = found.lock().unwrap();
                            found.1 += 1;
                            if !bad.is_empty() {
                                found.0.push(format!(
                                    "{}:\n  {}",
                                    path.display(),
                                    bad.join("\n  ")
                                ));
                            }
                        }
                        server.stop();
                    }
                });
            }
        });
        let (bad, answered, not_utf8) = found.into_inner().unwrap();
        eprintln!(
            "{} sources: {answered} answered, {not_utf8} not UTF-8",
            files.len()
        );
        assert!(
            bad.is_empty(),
            "{} of {} sources:\n\n{}",
            bad.len(),
            files.len(),
            bad.iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n\n")
        );
    }
}
