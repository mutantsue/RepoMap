//! Opening a file at a line in the user's external editor.
//!
//! The command comes from `editor.command`, else `VISUAL` or `EDITOR`, else
//! the system's default application. It is split into words and started
//! directly, never through a shell, so a path cannot inject commands. The
//! file must be inside the project root after resolving symbolic links.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use repomap_core::Config;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::target::{EntityRef, Target};

/// Where the command came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Passed by the caller (desktop settings, command line).
    Given,
    /// `editor.command`.
    Config,
    /// The `VISUAL` or `EDITOR` environment variable.
    Environment,
    /// The system's default application.
    System,
}

/// A command ready to start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Launch {
    /// Program.
    pub program: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Where the command came from.
    pub origin: Origin,
    /// The line could be passed to the program.
    pub at_line: bool,
    /// The program is a terminal editor, which shows nothing when started
    /// from a graphical application.
    pub terminal: bool,
}

/// Splits a command line into words: whitespace separates, single and
/// double quotes group, and a backslash escapes the next character outside
/// single quotes (except on Windows, where backslashes are path separators).
pub fn split(command: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (q, '\\') if q != Some('\'') && !cfg!(windows) => {
                if let Some(next) = chars.next() {
                    word.push(next);
                    started = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (_, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(Error::Usage(format!(
            "unbalanced quote in editor command `{command}`"
        )));
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

/// How a known editor takes a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Syntax {
    /// `--goto file:line:column` (VS Code family).
    Goto,
    /// `file:line:column` (Sublime Text, Zed, Helix).
    Suffix,
    /// `--line line file` (JetBrains IDEs).
    LineFlag,
    /// `+line file` (vi family, Emacs, nano, gedit, Kakoune).
    Plus,
    /// `-l line file` (TextMate, Kate).
    DashL,
    /// `-nline file` (Notepad++).
    DashN,
}

fn known(program: &str) -> Option<(Syntax, bool)> {
    let name = Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let syntax = match name.as_str() {
        "code" | "code-insiders" | "codium" | "vscodium" | "cursor" | "windsurf" => {
            (Syntax::Goto, false)
        }
        "subl" | "sublime_text" | "zed" | "zeditor" => (Syntax::Suffix, false),
        "hx" | "helix" => (Syntax::Suffix, true),
        "idea" | "idea64" | "pycharm" | "pycharm64" | "webstorm" | "webstorm64" | "clion"
        | "clion64" | "goland" | "goland64" | "rider" | "rider64" | "phpstorm" | "rubymine"
        | "studio" | "studio64" | "fleet" => (Syntax::LineFlag, false),
        "vim" | "nvim" | "vi" | "nano" | "micro" | "kak" | "emacs" | "emacsclient" | "ne"
        | "joe" => (Syntax::Plus, true),
        "gvim" | "mvim" | "gedit" | "gnome-text-editor" | "xed" | "pluma" => (Syntax::Plus, false),
        "mate" | "kate" | "kwrite" => (Syntax::DashL, false),
        "notepad++" => (Syntax::DashN, false),
        _ => return None,
    };
    Some(syntax)
}

/// Builds the command for `file` (absolute) at `line` from a template.
pub fn plan(
    template: &str,
    origin: Origin,
    file: &Path,
    line: Option<u32>,
    column: Option<u32>,
) -> Result<Launch> {
    let mut words = split(template)?;
    if words.is_empty() {
        return Err(Error::Usage("the editor command is empty".to_owned()));
    }
    let path = file.to_string_lossy().into_owned();
    let line_text = line.unwrap_or(1).to_string();
    let column_text = column.unwrap_or(1).to_string();
    let program = words.remove(0);
    let terminal = known(&program).is_some_and(|(_, terminal)| terminal);
    if template.contains("{file}") {
        let args = words
            .iter()
            .map(|w| {
                w.replace("{file}", &path)
                    .replace("{line}", &line_text)
                    .replace("{column}", &column_text)
            })
            .collect();
        return Ok(Launch {
            program,
            args,
            origin,
            at_line: template.contains("{line}"),
            terminal,
        });
    }
    let mut args = words;
    let at_line = match (known(&program), line) {
        (Some((syntax, _)), Some(line)) => {
            match syntax {
                Syntax::Goto => {
                    args.push("--goto".to_owned());
                    args.push(format!("{path}:{line}:{column_text}"));
                }
                Syntax::Suffix => args.push(format!("{path}:{line}:{column_text}")),
                Syntax::LineFlag => {
                    args.extend(["--line".to_owned(), line.to_string(), path.clone()]);
                }
                Syntax::Plus => args.extend([format!("+{line}"), path.clone()]),
                Syntax::DashL => args.extend(["-l".to_owned(), line.to_string(), path.clone()]),
                Syntax::DashN => args.extend([format!("-n{line}"), path.clone()]),
            }
            true
        }
        _ => {
            args.push(path);
            false
        }
    };
    Ok(Launch {
        program,
        args,
        origin,
        at_line,
        terminal,
    })
}

/// The system's default application for a file.
fn system(file: &Path) -> Launch {
    let path = file.to_string_lossy().into_owned();
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    Launch {
        program: program.to_owned(),
        args: vec![path],
        origin: Origin::System,
        at_line: false,
        terminal: false,
    }
}

/// Chooses the command: `given`, else `editor.command`, else `VISUAL` or
/// `EDITOR` (read through `env`), else the system's default application.
pub fn choose(
    given: Option<&str>,
    config: &Config,
    env: impl Fn(&str) -> Option<String>,
    file: &Path,
    line: Option<u32>,
) -> Result<Launch> {
    let configured = config.editor.command.trim();
    let candidates = [
        (given.map(str::trim).map(str::to_owned), Origin::Given),
        (
            (!configured.is_empty()).then(|| configured.to_owned()),
            Origin::Config,
        ),
        (env("VISUAL"), Origin::Environment),
        (env("EDITOR"), Origin::Environment),
    ];
    for (template, origin) in candidates {
        if let Some(template) = template.filter(|t| !t.trim().is_empty()) {
            return plan(&template, origin, file, line, None);
        }
    }
    Ok(system(file))
}

/// Resolves a project-relative path to an existing file inside the root.
pub fn project_file(root: &Path, path: &str) -> Result<PathBuf> {
    let relative = Path::new(path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Error::Usage(format!(
            "`{path}` is not a project-relative path"
        )));
    }
    let root = repomap_core::paths::canonical_root(root)
        .map_err(|e| Error::Usage(format!("cannot resolve the project root: {e}")))?;
    let full = repomap_core::paths::canonical_path(&root.join(relative))
        .map_err(|_| Error::Usage(format!("`{path}` does not exist in the project")))?;
    if !full.starts_with(&root) {
        return Err(Error::Usage(format!(
            "`{path}` resolves outside the project"
        )));
    }
    if !full.is_file() {
        return Err(Error::Usage(format!("`{path}` is not a file")));
    }
    Ok(full)
}

/// Starts a command without waiting for it. A thread reaps the process when
/// it exits, so no zombie is left behind.
pub fn start(launch: &Launch) -> Result<()> {
    let mut child = Command::new(&launch.program)
        .args(&launch.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::Usage(format!("cannot start `{}`: {e}", launch.program)))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// What `open` did.
#[derive(Debug, Clone, Serialize)]
pub struct OpenOutcome {
    /// The entity opened, when a symbol or indexed file was named.
    pub entity: Option<EntityRef>,
    /// Project-relative path.
    pub path: String,
    /// Line, when known.
    pub line: Option<u32>,
    /// The command started (or that would be started with `dry_run`).
    pub launch: Launch,
    /// Whether the command was started.
    pub started: bool,
}

/// Resolves a target to a file and line.
pub(crate) fn locate(
    graph: &repomap_storage::SnapshotGraph,
    root: &Path,
    target: &Target,
) -> Result<(Option<EntityRef>, String, Option<u32>)> {
    let index = repomap_storage::GraphIndex::new(graph);
    let Some(id) = target.find(&index, root)? else {
        return Err(Error::Usage(format!(
            "{} is not in the current snapshot",
            target.describe()
        )));
    };
    let entity = EntityRef::of(&index, id)
        .ok_or_else(|| Error::Usage(format!("{} has no entity", target.describe())))?;
    let path = entity.path.clone().ok_or_else(|| {
        Error::Usage(format!(
            "{} is not in a project file (external or unresolved)",
            target.describe()
        ))
    })?;
    let line = entity.line;
    Ok((Some(entity), path, line))
}

#[cfg(test)]
mod tests;
