//! `meadow cut FILE`: a program of Cut -- the IR a front end hands the back
//! end, `docs/CUT.md` -- lowered to AxCut and run, on Glade's bytecode or as
//! an executable of Silo's. What any front end's programs run through,
//! Meadow's own or not.

use std::path::{Path, PathBuf};

use crate::aot;
use crate::profile::Profile;

/// The program in the file at `path`, as it is run: read, and what is there
/// only for a debugger taken off (`meadow_cut::strip`) -- so that a build of
/// a program written to be debugged compiles to what it would have without.
fn read_to_run(path: &Path) -> Result<meadow_cut::Program, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut program = meadow_cut::parse(&text).map_err(|e| format!("{}:{e}", path.display()))?;
    meadow_cut::strip::program(&mut program);
    Ok(program)
}

/// The program in the file at `path`, lowered to run: read, and refused with
/// why where it does not read or is not lowered yet.
pub fn lowered(path: &Path) -> Result<meadow_seq::Program, String> {
    let program = read_to_run(path)?;
    let lowered =
        meadow_cut::lower::executable(&program).map_err(|e| format!("{}: {e}", path.display()))?;
    // `MEADOW_DUMP_AXCUT=1`: every definition's AxCut on stderr, as a build
    // of Meadow source prints it, to set the two beside each other.
    if std::env::var_os("MEADOW_DUMP_AXCUT").is_some() {
        for d in &lowered.defs {
            eprintln!("-- {} (L{})\n{}", d.name, d.label.0, d.block);
        }
    }
    Ok(lowered)
}

/// What `meadow cut --emit` prints of the program at `path`: `inlined`, the
/// Cut it is lowered from once its small definitions are inlined
/// (`meadow_cut::inline`) and its calls under a constructor made tail calls
/// (`meadow_cut::trmc`); `axcut`, each definition it is lowered to, under
/// a line naming it; or `llvm`, the LLVM IR a Silo build of it for this
/// machine compiles -- each unit, after the first, under a line naming it. A
/// view of the back end's, for a front end's tools to show: its form is not
/// a contract (`docs/CUT.md`).
pub fn emitted(path: &Path, what: &str) -> Result<String, String> {
    emitted_for(path, what, meadow_compiler::OptLevel::O2, None)
}

/// [`emitted`], and what a build's `--emit` names besides: `bytecode`, the
/// image Glade runs as text -- as `meadow build --emit bytecode` writes it --
/// and `asm`, the machine code an `aot` build compiles it to at `opt`, for
/// `target` or this machine. These two are also what `meadow dis` prints, for
/// a front end that compiles to Cut to print them.
pub fn emitted_for(
    path: &Path,
    what: &str,
    opt: meadow_compiler::OptLevel,
    target: Option<aot::Target>,
) -> Result<String, String> {
    use std::fmt::Write;
    let mut out = String::new();
    match what {
        "bytecode" => out = crate::listing::bytecode(&image(path)?),
        "asm" => {
            let arch = match target {
                Some(t) => t.arch,
                None => aot::Target::host()?.arch,
            };
            out = crate::listing::asm(&image(path)?, arch, opt);
        }
        "inlined" => {
            let program = read_to_run(path)?;
            out = meadow_cut::print::program(&meadow_cut::lower::optimized(&program));
        }
        "axcut" => {
            for d in &lowered(path)?.defs {
                let _ = writeln!(out, "-- {} (L{})\n{}", d.name, d.label.0, d.block);
            }
        }
        "llvm" => {
            let program = lowered(path)?;
            let conv = aot::Target::host()?.call_conv();
            let units = meadow_llvm::with_cycles(aot::cycles()?, || {
                meadow_llvm::compile_split(&program, meadow_llvm::UNIT, conv)
            })
            .map_err(|e| format!("{}: {}", path.display(), e.msg))?;
            for (i, u) in units.iter().enumerate() {
                if i > 0 {
                    let _ = writeln!(out, "\n; ---- unit {} ----\n", u.name);
                }
                out.push_str(&u.text);
            }
        }
        other => {
            return Err(format!(
                "`{other}` is not what `meadow cut --emit` prints: `inlined`, `axcut`, `llvm`, \
                 `bytecode`, `asm` or `image`"
            ));
        }
    }
    Ok(out)
}

/// The program's bytecode image, encoded: what `--emit image` writes, and
/// what `meadow exec` and `meadow link` take.
pub fn image_bytes(path: &Path) -> Result<Vec<u8>, String> {
    Ok(meadow_bytecode::image::encode(&image(path)?))
}

/// The program's bytecode image, kept beside the file, under `target`, for
/// the next run of the same text by the same `meadow`.
///
/// A program that is run again and again -- the one a front end builds of a
/// package's macros is run once for every round of a build that calls them --
/// is read and lowered once: reading megabytes of Cut and lowering it is most
/// of what a short run costs. The image is named for what it was made of, the
/// text and the `meadow` that lowered it, so one made of anything else is not
/// found, and is removed when its successor is written.
fn image(path: &Path) -> Result<meadow_bytecode::Program, String> {
    let fresh = || -> Result<meadow_bytecode::Program, String> {
        let program = lowered(path)?;
        meadow_codegen::compile(&program).map_err(|e| e.msg)
    };
    // What `MEADOW_DUMP_AXCUT` prints is printed by lowering.
    if std::env::var_os("MEADOW_DUMP_AXCUT").is_some() {
        return fresh();
    }
    let Some((dir, stem, key)) = image_key(path) else {
        return fresh();
    };
    let kept = dir.join(format!("{stem}.{key:016x}.image"));
    if let Ok(bytes) = std::fs::read(&kept)
        && let Ok(image) = meadow_bytecode::image::decode(&bytes)
    {
        return Ok(image);
    }
    let image = fresh()?;
    // Kept if it can be: a directory that cannot be written to costs the
    // next run the lowering, and this one nothing.
    if std::fs::create_dir_all(&dir).is_ok() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let prefix = format!("{stem}.");
            for e in entries.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(&prefix) && name.ends_with(".image") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        // Written whole or not at all: two runs of one program may start at once.
        let partial = dir.join(format!("{stem}.{key:016x}.{}.partial", std::process::id()));
        if std::fs::write(&partial, meadow_bytecode::image::encode(&image)).is_ok() {
            let _ = std::fs::rename(&partial, &kept);
        }
        let _ = std::fs::remove_file(&partial);
    }
    Ok(image)
}

/// Where the image of the program at `path` is kept, the file's name without
/// its extension, and what names the image: the program's text and this
/// `meadow`, by its size and when it was written.
fn image_key(path: &Path) -> Option<(PathBuf, String, u64)> {
    use std::hash::{Hash, Hasher};
    let text = std::fs::read(path).ok()?;
    let exe = std::fs::metadata(crate::host::this_build()?).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    exe.len().hash(&mut h);
    exe.modified().ok()?.hash(&mut h);
    // What changes how a program of Cut is lowered: an image made one way is
    // not what a run asking for the other wants.
    for knob in ["MEADOW_CUT_INLINE", "MEADOW_CUT_GENERIC", "MEADOW_CUT_TRMC"] {
        std::env::var(knob).ok().hash(&mut h);
    }
    let root = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stem = path.file_stem()?.to_str()?.to_string();
    Some((root.join("target").join("cut"), stem, h.finish()))
}

/// Lower it for Glade and keep the image, running nothing: what a later
/// run of the same program reads rather than lowering it again.
pub fn kept_for_glade(path: &Path) -> Result<(), String> {
    image(path).map(|_| ())
}

/// How a program is run on Glade, past what it is: as `meadow run` is told
/// with its flags.
pub struct GladeRun {
    /// The interpreter alone, or with the JIT compiling what runs often.
    pub engine: crate::runtime::Engine,
    /// How hard the JIT optimises.
    pub opt: meadow_compiler::OptLevel,
    /// Report what the collector did, after: `--gc-stats`.
    pub gc_stats: bool,
    /// Sample the run and write folded stacks here: `--profile-to`.
    pub sampling: Option<(PathBuf, meadow_glade::sched::Sampling)>,
    /// Write what the JIT saw each call site enter here: `--train`.
    pub train: Option<PathBuf>,
}

/// Run it on Glade: compiled to bytecode, which is interpreted, and what
/// runs often compiled to machine code as it goes -- as `meadow run` does --
/// or, on [`Engine::Vm`](crate::runtime::Engine::Vm), interpreted
/// throughout, as it is where there is no JIT for the machine. What `how`
/// asks for besides is said as `meadow run` says it.
pub fn run_on_glade(path: &Path, how: &GladeRun) -> Result<(), GladeFailure> {
    use crate::runtime::Engine;
    use GladeFailure::{Build, Program};
    if let Some((to, sampling)) = &how.sampling {
        // Frames are named by the debug info, which the kept image has none
        // of: one is compiled with it, the same instructions beside it.
        let image = meadow_codegen::compile_with_debug_info(&lowered(path).map_err(Build)?)
            .map_err(|e| Build(e.msg))?;
        let jit = native(&image, how.engine, how.opt);
        let (result, profile, _) =
            crate::runtime::run_image_sampled(&image, jit.as_ref(), *sampling);
        match profile {
            None => eprintln!("profile: nothing was sampled"),
            Some(p) => {
                eprintln!("{}", crate::samples::summary(&p));
                let folded = crate::samples::folded(&p, &image);
                match std::fs::write(to, folded) {
                    Ok(()) => crate::status::status("Profile", to.display().to_string()),
                    Err(e) => eprintln!("profile: {}: {e}", to.display()),
                }
            }
        }
        return result.map(|_| ()).map_err(Program);
    }
    let image = image(path).map_err(Build)?;
    // Training is the JIT watching, whatever else was asked.
    let engine = if how.train.is_some() {
        Engine::Jit
    } else {
        how.engine
    };
    let jit = native(&image, engine, how.opt);
    let (result, stats) = crate::runtime::run_image_with_stats(&image, jit.as_ref());
    if let Some(to) = &how.train {
        let Some(jit) = &jit else {
            return Err(Build(
                "training needs the JIT, and there is none here".to_string(),
            ));
        };
        let calls = jit.calls();
        match crate::pgo::write(to, &image, &calls) {
            Ok(()) => crate::status::status(
                "Trained",
                format!(
                    "{} call sites, in {}",
                    calls.len(),
                    crate::dap::session::plain_path(&to.display().to_string())
                ),
            ),
            Err(e) => eprintln!("error: {e}"),
        }
    }
    if how.gc_stats
        && let Some(stats) = stats
    {
        eprintln!("{stats}");
    }
    result.map(|_| ()).map_err(Program)
}

/// Why [`run_on_glade`] did not run a program to its end.
#[derive(Debug)]
pub enum GladeFailure {
    /// It never ran: it did not read, lower or compile -- the compiler's
    /// error, said as one.
    Build(String),
    /// It ran and failed -- an `abort`, an index out of bounds, a failed
    /// assertion: the program's own error, said bare, as `meadow run` and the
    /// executables say it.
    Program(String),
}

/// The JIT for `image` on `engine`, at `opt` -- none on the interpreter,
/// and none where this machine has no JIT, where it is interpreted.
fn native(
    image: &meadow_bytecode::Program,
    engine: crate::runtime::Engine,
    opt: meadow_compiler::OptLevel,
) -> Option<meadow_glade::jit::Native<'_>> {
    crate::runtime::native(image, engine, opt).ok().flatten()
}

/// An entry of a prompt run as `meadow repl` runs one of its own: `text`, a
/// program of Cut whose entry answers the entry's value as the text a
/// prompt shows (`answer str`), lowered and compiled to Glade's bytecode and
/// run there -- with the JIT compiling what runs often, for
/// [`Engine::Jit`](crate::runtime::Engine::Jit) -- and the text it
/// answered, or why it failed, with how long each part took.
///
/// Nothing is kept from one entry to the next, as nothing is for `meadow
/// repl`'s: each is a program of its own, of what it reaches of the entries
/// before it, which the front end keeps and links.
pub fn answered(
    text: &str,
    engine: crate::runtime::Engine,
    opt: meadow_compiler::OptLevel,
) -> (Result<String, String>, crate::runtime::Timings) {
    let start = std::time::Instant::now();
    let image = meadow_cut::parse(text)
        .map_err(|e| format!("the entry's program does not read: {e}"))
        .map(|mut program| {
            meadow_cut::strip::program(&mut program);
            program
        })
        // Made better first, as `meadow cut` makes a program it runs.
        .and_then(|program| meadow_cut::lower::lower(&meadow_cut::lower::optimized(&program)))
        .and_then(|lowered| meadow_codegen::compile(&lowered).map_err(|e| e.msg));
    let compile = Some(start.elapsed());
    let start = std::time::Instant::now();
    let result = image.and_then(|image| {
        let native = crate::runtime::native(&image, engine, opt)?;
        let entry = image.entry.ok_or("the program has no entry")?;
        meadow_glade::sched::run_native(
            &image,
            native.as_ref(),
            entry,
            u64::MAX,
            meadow_glade::sched::workers(),
        )
        .result
        .map(|shown| unquoted(&shown))
        .map_err(|e| e.msg)
    });
    let run = start.elapsed();
    (result, crate::runtime::Timings { compile, run })
}

/// A string as Glade shows one -- quoted, and escaped as Rust's `{:?}` does
/// -- as the text it is: an entry's answer is the text to show already.
fn unquoted(shown: &str) -> String {
    let Some(inner) = shown.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return shown.to_string();
    };
    let mut out = String::with_capacity(inner.len());
    let mut cs = inner.chars();
    while let Some(c) = cs.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match cs.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('u') => {
                // `\u{1f600}`
                let code: String = cs
                    .by_ref()
                    .skip_while(|c| *c == '{')
                    .take_while(|c| *c != '}')
                    .collect();
                if let Some(c) = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32) {
                    out.push(c);
                }
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Where a build of a program puts what it makes, and the name it is made
/// under: beside a lone file, or in a front end's package as `meadow build`
/// puts a package's (`--package`).
pub struct Place {
    /// The directory whose `target` it goes under.
    pub root: PathBuf,
    /// What the executable, and the image, are named.
    pub name: String,
    /// Which profile's directory of `target` it goes in.
    pub profile: Profile,
}

impl Place {
    /// Beside the file at `path`, under `target/release`, named for the
    /// file: where a lone program of Cut is built.
    pub fn beside(path: &Path) -> Result<Place, String> {
        let root = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("a file with a name")?;
        Ok(Place {
            root: root.to_path_buf(),
            name: name.to_string(),
            profile: Profile::Release,
        })
    }
}

/// The program's bytecode image, written where `meadow build` writes a
/// package's, in `place`: the one a run of the same text keeps beside it.
pub fn write_image(path: &Path, place: &Place) -> Result<PathBuf, String> {
    crate::artifacts::write_image(&place.root, place.profile, &place.name, &image(path)?)
}

/// Whether the program at `path` exports functions to C, and so is built as
/// a library of them rather than run: whether a line of it starts `export`,
/// which only a top-level declaration can.
pub fn is_library(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| text.lines().any(|l| l.starts_with("export ")))
}

/// Build it for Glade ahead of time -- its bytecode compiled to machine
/// code, linked with the `meadow_glade` runtime -- in `place`, and answer
/// where the executable is: or, for a program that exports functions to C,
/// the library of them. Its calls are guided by what a training run saw,
/// where `calls` names a profile of this image (`crate::pgo`).
pub fn build_for_glade(
    path: &Path,
    place: &Place,
    opt: meadow_compiler::OptLevel,
    calls: Option<&Path>,
) -> Result<PathBuf, String> {
    let (root, name, profile) = (place.root.as_path(), place.name.as_str(), place.profile);
    let program = lowered(path)?;
    let image = meadow_codegen::compile(&program).map_err(|e| e.msg)?;
    let shown = |at: &Path| crate::dap::session::plain_path(&at.display().to_string());
    let calls = match calls {
        None => Default::default(),
        Some(at) => match crate::pgo::read(at, &image)? {
            crate::pgo::Found::Calls(calls) => {
                crate::status::status("Guided", format!("by {}", shown(at)));
                calls
            }
            crate::pgo::Found::Stale => {
                crate::status::note(
                    "Unguided",
                    format!(
                        "{} is of an older build; `meadow run --train` makes a new one",
                        shown(at)
                    ),
                );
                Default::default()
            }
            crate::pgo::Found::None => Default::default(),
        },
    };
    if !program.exports.is_empty() {
        return aot::build_library(
            root,
            profile,
            opt,
            name,
            &image,
            &aot::glade_exports(&program.exports)?,
            aot::Target::host()?,
            &calls,
        );
    }
    aot::build(
        root,
        profile,
        opt,
        name,
        &image,
        aot::Target::host()?,
        &calls,
    )
}

/// Build it for Silo -- LLVM's code, linked with the `meadow_silo` runtime
/// -- in `place`, and answer where the executable is: for `on`, or this
/// machine.
pub fn build_for_silo(
    path: &Path,
    place: &Place,
    opt: meadow_compiler::OptLevel,
    on: Option<aot::Target>,
) -> Result<PathBuf, String> {
    let target = match on {
        Some(t) => t,
        None => aot::Target::host()?,
    }
    .with_runtime(aot::Runtime::Silo);
    aot::build_native_of(
        &place.root,
        place.profile,
        opt,
        &place.name,
        target,
        None,
        || lowered(path),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shown_string_is_the_text_it_shows() {
        for text in [
            "plain",
            "a \"quote\"",
            "tab\there\nand a line",
            "back\\slash",
            "ünï 😀",
            "\u{7f}",
        ] {
            assert_eq!(unquoted(&format!("{text:?}")), text);
        }
    }
}
