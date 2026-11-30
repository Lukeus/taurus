//! What a command line runs.
//!
//! A standing grant and a hook are both keyed by a program's name, and a line
//! the model writes rarely runs only one: `cd crates/x && cargo test 2>&1 |
//! tail -20` runs three. This takes a line apart where the shell would — at
//! the operators that start another command, and nowhere inside quotes — and
//! names every program it runs, or says why no list of names can say what it
//! does.
//!
//! Conservative wherever it would have to guess. A line that substitutes a
//! command into itself, writes into a file, feeds a program a script from the
//! line, or hands itself to a program whose whole job is to run the rest is
//! reported as beyond a grant, and the names it does find are offered as what
//! they are: the programs the line mentions, not a promise that nothing else
//! runs. A hook can use the names to fire; a grant may only use them when
//! [`Programs::beyond`] is `None`.
//!
//! Below both `taurus-tools` and `taurus-hooks`, so the gate and the hooks
//! agree about what `git status; rm -rf ~` runs.
//!
//! The line is read by the rules of the shell that will run it. `cmd.exe` is
//! not a POSIX shell with different programs: a single quote quotes nothing, a
//! backslash escapes nothing, and `%VAR%` is pasted in before the line is read
//! at all, so reading its lines by `sh`'s rules names the wrong programs.

/// The programs a command line runs, by name, in the order they appear.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Programs {
    /// Each program once, as the line spells it: `./venv/bin/python` stays a
    /// path, so a grant for it does not cover whatever `python` is on PATH.
    pub names: Vec<String>,
    /// Why no list of names covers this line, when none does. Finishes the
    /// sentence "this one …", for the places that say so.
    pub beyond: Option<&'static str>,
    /// Each command the line runs, with every word on it, for a caller that
    /// can judge those words against the file system. This crate can't: it
    /// knows shell syntax, and which paths matter is `taurus-tools`' business.
    /// A segment that's already [`Self::beyond`] isn't here.
    pub commands: Vec<Command>,
}

/// One command of a line, and the words written on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    /// As [`Programs::names`] spells it.
    pub program: String,
    /// All of them, the program's own included, with quoting already removed.
    pub words: Vec<String>,
}

impl Command {
    /// Whether this only reads the paths written on it, so naming a file isn't
    /// a way to change one.
    ///
    /// A short list, kept to what has no way to write short of a redirect, and
    /// a redirect is [`Programs::beyond`] already. `sed`, `awk`, `sort` and
    /// `find` aren't here: each has a spelling that writes. Only a bare name
    /// counts, since `./cat` is whatever that file is. `git`'s subcommands
    /// change the index and history, not the files these words name, and
    /// `--output` is the one way `git diff` and `git log` write anywhere.
    pub fn only_reads(&self) -> bool {
        if self.program.contains(['/', '\\']) {
            return false;
        }
        let name = bare_name(&self.program);
        if name == "git" {
            let writes = self.words.iter().any(|w| w.starts_with("--output"));
            return !writes
                && git_subcommand(&self.words)
                    .is_some_and(|(sub, _)| GIT_ONLY_READS.contains(&sub));
        }
        ONLY_READ.contains(&name.as_str())
    }

    /// The directory a `cd` or `pushd` moves to, when it's written plainly.
    pub fn moves_to(&self) -> Option<&str> {
        if self.program.contains(['/', '\\']) || !matches!(self.program.as_str(), "cd" | "pushd") {
            return None;
        }
        let at = self.words.iter().position(|w| *w == self.program)?;
        self.words[at + 1..]
            .iter()
            .find(|w| !w.starts_with('-'))
            .map(String::as_str)
    }
}

/// Programs that read what they're given and write nowhere.
const ONLY_READ: &[&str] = &[
    "cat", "head", "tail", "ls", "wc", "grep", "rg", "stat", "file", "du", "diff", "echo",
    "printf", "test", "[", "[[", "type", "dir", "findstr",
];

/// `git` subcommands that leave the working tree's files alone.
const GIT_ONLY_READS: &[&str] = &[
    "status",
    "log",
    "diff",
    "show",
    "blame",
    "ls-files",
    "rev-parse",
    "grep",
    "add",
    "commit",
];

const SUBSTITUTES: &str = "runs another command inside it";
const REDIRECTS: &str = "writes its output into a file";
const HEREDOC: &str = "feeds a program a script written into the line";
const HANDS_OVER: &str = "hands the rest of the line to another program";
const INLINE_CODE: &str = "runs code written into the line";
const VARIABLE: &str = "names its program through a variable";
const NOTHING: &str = "names no program";
const EXPANDS: &str = "pastes a variable into the line before the line is read";
const COMMENT: &str = "has a shell comment in it, which this check doesn't read";
const QUOTING: &str = "quotes text in a way this check doesn't read";
const OPEN_QUOTE: &str = "leaves a quote open";
const BLANKS: &str = "separates words with a character the shell doesn't treat as a space";
const EXPANSION: &str = "uses a shell expansion this check doesn't read";
const BRACES: &str = "builds its program's name with brace expansion";
const WILDCARD: &str = "names its program with a wildcard";
const CONTROL_FLOW: &str = "uses the shell's own control flow, which runs commands no program \
                            name stands for";
const NOT_A_SETTING: &str = "runs something with `=` in its name, which reads like a setting";
const GIT_RUNS: &str = "has git run something a setting or an argument on the line names";
const ASSIGNS: &str = "sets a variable that can change what the command runs";

/// Whose rules a line is read by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialect {
    Posix,
    Cmd,
}

impl Dialect {
    /// The shell `run_command` starts on this platform.
    const HOST: Self = if cfg!(windows) {
        Self::Cmd
    } else {
        Self::Posix
    };
}

/// Programs whose whole job is to run the rest of their command line.
///
/// A standing grant for one of these is a grant for anything at all, so a
/// command that starts with one is asked about every time. Matched by name, so
/// `/usr/bin/env` is `env` and `pwsh.exe` is `pwsh`.
const WRAPPERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "env",
    "xargs",
    "sudo",
    "doas",
    "su",
    "nohup",
    "time",
    "exec",
    "eval",
    "command",
    "builtin",
    "nice",
    "timeout",
    "stdbuf",
    "watch",
    "cmd",
    "powershell",
    "pwsh",
    "setsid",
    "ionice",
    "flock",
    "script",
    "chroot",
    "unshare",
    "busybox",
    "toybox",
    "parallel",
    "caffeinate",
    "arch",
    "pkexec",
    // Built in, and each one runs or redefines a command later on.
    "trap",
    "alias",
    "hash",
    "enable",
];

/// Words that are the shell's own syntax where a program would go. A grant for
/// `do` would cover every loop's body: `for f in a; do rm -rf ~; done` runs
/// `rm`, and no segment of it starts with that.
const RESERVED: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "select", "function", "coproc",
];

/// Built-ins that set variables from their arguments.
const DECLARES: &[&str] = &["export", "declare", "typeset", "readonly", "local"];

/// What `cmd.exe` adds to [`WRAPPERS`]. `for` and `if` are built in, and each
/// runs the command written after it.
const CMD_WRAPPERS: &[&str] = &[
    "start", "call", "for", "if", "runas", "forfiles", "wsl", "rundll32", "mshta",
];

/// The wrappers that can also run one script file and nothing else, which is
/// what `python3 script.py` does and is as grantable.
const POWERSHELL: &[&str] = &["powershell", "pwsh"];

/// Proxies that run their argument line as the command, unchanged.
///
/// Unlike a wrapper, the program after one of these is the program the user
/// would recognize: `rtk cargo test` is a `cargo` command that happens to have
/// its output condensed. So the grant is keyed by what comes after. `rtk
/// proxy <cmd>` is the same proxy declining to condense.
const PASS_THROUGH: &[(&str, &[&str])] = &[("rtk", &["proxy"])];

/// Interpreters, and the flags that take code from the line instead of a file.
///
/// `python3 -c 'anything'` is `sh -c` with a different syntax. A short flag is
/// matched inside a cluster too, so `-uc` counts. A version on the end of the
/// name is ignored, so `python3.12` counts as well. See [`runs_inline_code`].
const INLINE_FLAGS: &[(&str, &[char], &[&str])] = &[
    ("python", &['c'], &[]),
    ("python2", &['c'], &[]),
    ("python3", &['c'], &[]),
    ("node", &['e', 'p'], &["--eval", "--print"]),
    ("nodejs", &['e', 'p'], &["--eval", "--print"]),
    ("deno", &[], &["eval"]),
    ("ruby", &['e'], &[]),
    ("perl", &['e', 'E'], &[]),
    ("php", &['r'], &["--run"]),
    ("pypy", &['c'], &[]),
    ("bun", &['e', 'p'], &["--eval", "--print"]),
    ("lua", &['e'], &[]),
    ("osascript", &['e'], &[]),
];

/// `find` actions that run a program on what was found.
const FIND_RUNS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];

/// `find` actions that write what was found into a file.
const FIND_WRITES: &[&str] = &["-fprint", "-fprint0", "-fprintf", "-fls"];

impl Programs {
    /// Takes `command` apart and names what it runs.
    pub fn of(command: &str) -> Self {
        Self::read(command, Dialect::HOST)
    }

    fn read(command: &str, dialect: Dialect) -> Self {
        let chars: Vec<char> = command.chars().collect();
        let mut s = Scan::default();
        let mut beyond: Option<&'static str> =
            (dialect == Dialect::Cmd && expands_a_variable(&chars)).then_some(EXPANDS);
        let (mut single, mut double) = (false, false);
        let posix = dialect == Dialect::Posix;

        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            if single {
                if c == '\'' {
                    single = false;
                } else {
                    s.word.push(c);
                }
                i += 1;
                continue;
            }
            if double {
                match c {
                    '"' => double = false,
                    // `cmd.exe` has no escape inside quotes, and a line end
                    // ends the quote.
                    '\n' | '\r' if dialect == Dialect::Cmd => {
                        double = false;
                        s.end_segment();
                    }
                    '\\' if posix && matches!(next, Some('"' | '\\' | '$' | '`')) => {
                        s.word.push(next.unwrap_or_default());
                        i += 1;
                    }
                    '$' if posix && next == Some('{') => {
                        i = s.parameter(&chars, i, &mut beyond);
                        continue;
                    }
                    // Substitution happens inside double quotes too.
                    '$' if next == Some('(') => {
                        beyond.get_or_insert(SUBSTITUTES);
                        s.end_segment();
                        i += 1;
                    }
                    '`' => {
                        beyond.get_or_insert(SUBSTITUTES);
                        s.end_segment();
                    }
                    _ => s.word.push(c),
                }
                i += 1;
                continue;
            }
            match c {
                '\'' if posix => {
                    single = true;
                    s.in_word = true;
                    s.mark_quoted();
                }
                '"' => {
                    double = true;
                    s.in_word = true;
                    s.mark_quoted();
                }
                // The same job as a POSIX backslash, and the same trick: `c^md`
                // is `cmd`.
                '^' if dialect == Dialect::Cmd => {
                    match next {
                        Some('\n') | None => {}
                        // A line ending in CRLF continues the line too.
                        Some('\r') if chars.get(i + 2) == Some(&'\n') => i += 1,
                        Some(n) => {
                            s.word.push(n);
                            s.in_word = true;
                        }
                    }
                    i += 1;
                }
                '\\' if posix => {
                    // A backslash-newline continues the line; anything else
                    // escaped is literal.
                    match next {
                        Some('\n') => {}
                        Some(n) => {
                            s.mark_quoted();
                            s.word.push(n);
                            s.in_word = true;
                        }
                        None => {}
                    }
                    i += 1;
                }
                // `$'…'` has escapes a plain single quote does not, so `\'`
                // inside one does not end it, and reading it as a plain quote
                // loses track of everything after. `$"…"` isn't read either.
                '$' if posix && matches!(next, Some('\'' | '"')) => {
                    beyond.get_or_insert(QUOTING);
                    s.word.push(c);
                    s.in_word = true;
                }
                '$' if posix && next == Some('{') => {
                    s.in_word = true;
                    i = s.parameter(&chars, i, &mut beyond);
                    continue;
                }
                '$' if next == Some('(') => {
                    beyond.get_or_insert(SUBSTITUTES);
                    s.end_segment();
                    i += 1;
                }
                '`' => {
                    beyond.get_or_insert(SUBSTITUTES);
                    s.end_segment();
                }
                '<' | '>' if next == Some('(') => {
                    beyond.get_or_insert(SUBSTITUTES);
                    s.end_segment();
                    i += 1;
                }
                '<' if next == Some('<') => {
                    beyond.get_or_insert(HEREDOC);
                    s.end_word();
                    while chars.get(i) == Some(&'<') {
                        i += 1;
                    }
                    continue;
                }
                '&' if next == Some('>') => {
                    // `&>file` and `&>>file`: both streams into a file, unless
                    // the file is the bit bucket.
                    i += 2;
                    if chars.get(i) == Some(&'>') {
                        i += 1;
                    }
                    s.end_word();
                    i = redirect_target(&chars, i, dialect, &mut beyond);
                    continue;
                }
                // `<file`, `0< file`, `</dev/null`: input, which reaches no file
                // the program couldn't open itself. The target still isn't a
                // word, or `python3 </dev/null -c …` would read `</dev/null`
                // as the script and `-c` as its argument, and a leading
                // `</dev/null sh -c …` would name `</dev/null` as the program.
                // `<>file` opens it for writing too.
                '<' => {
                    s.drop_fd_digits();
                    s.end_word();
                    i += 1;
                    match chars.get(i) {
                        Some('&') => {
                            // `<&0`, `<&-`: a stream merge.
                            i += 1;
                            if matches!(chars.get(i), Some(t) if t.is_ascii_digit() || *t == '-') {
                                while matches!(chars.get(i), Some(t) if t.is_ascii_digit() || *t == '-')
                                {
                                    i += 1;
                                }
                                continue;
                            }
                            i = input_target(&chars, i, &mut beyond);
                        }
                        Some('>') => {
                            i = redirect_target(&chars, i + 1, dialect, &mut beyond);
                        }
                        _ => i = input_target(&chars, i, &mut beyond),
                    }
                    continue;
                }
                '>' => {
                    // The fd digits before it (`2>`) are not a word.
                    s.drop_fd_digits();
                    s.end_word();
                    i += 1;
                    if chars.get(i) == Some(&'>') {
                        i += 1;
                    }
                    if chars.get(i) == Some(&'&') {
                        // `>&2`, `>&-`: a stream merge reaches nothing new.
                        // `>&file` is a redirect by another spelling.
                        let target = chars.get(i + 1).copied();
                        if matches!(target, Some(t) if t.is_ascii_digit() || t == '-') {
                            i += 1;
                            while matches!(chars.get(i), Some(t) if t.is_ascii_digit() || *t == '-')
                            {
                                i += 1;
                            }
                            continue;
                        }
                        i += 1;
                    }
                    i = redirect_target(&chars, i, dialect, &mut beyond);
                    continue;
                }
                '|' => {
                    s.end_segment();
                    if matches!(next, Some('|' | '&')) {
                        i += 1;
                    }
                }
                ';' => {
                    s.end_segment();
                    if next == Some(';') {
                        i += 1;
                    }
                }
                '&' => {
                    s.end_segment();
                    if next == Some('&') {
                        i += 1;
                    }
                }
                '\n' | '\r' | '(' | ')' => s.end_segment(),
                // A `{` standing alone opens a group. Glued to anything where
                // the program goes it's brace expansion, and `git{x,y}` runs
                // `gitx`.
                '{' => {
                    if posix
                        && ((s.words.len() == s.leading
                            && (s.in_word || next.is_some_and(|n| !n.is_whitespace())))
                            || braces_build_a_config_path(&s.word, &chars[i..]))
                    {
                        beyond.get_or_insert(BRACES);
                    }
                    s.end_word();
                }
                '}' => s.end_word(),
                // A comment ends at the line's end and nothing in it is read,
                // so a quote in one (`# it's`) must not open anything here.
                // Rather than read comments too, a line with one is asked about.
                '#' if posix && !s.in_word => {
                    beyond.get_or_insert(COMMENT);
                    s.word.push(c);
                    s.in_word = true;
                }
                c if c.is_whitespace() => {
                    // A shell splits on a space and a tab. A no-break space
                    // or a form feed is part of the word to it, and not here.
                    if c != ' ' && c != '\t' {
                        beyond.get_or_insert(BLANKS);
                    }
                    s.end_word();
                }
                _ => {
                    s.word.push(c);
                    s.in_word = true;
                }
            }
            i += 1;
        }
        // A quote still open means the two of us disagree about the line.
        // `cmd.exe` ends a quote at the end of the line, so it's fine there.
        if posix && (single || double) {
            beyond.get_or_insert(OPEN_QUOTE);
        }
        s.end_segment();

        let mut names: Vec<String> = Vec::new();
        let mut commands: Vec<Command> = Vec::new();
        for segment in &s.segments {
            match program_of(segment, dialect) {
                Ok(Some(name)) => {
                    commands.push(Command {
                        program: name.clone(),
                        words: segment.words.clone(),
                    });
                    if !names.iter().any(|n| n == &name) {
                        names.push(name);
                    }
                }
                Ok(None) => {}
                Err(why) => {
                    beyond.get_or_insert(why);
                }
            }
        }
        if names.is_empty() {
            beyond.get_or_insert(NOTHING);
        }
        Programs {
            names,
            beyond,
            commands,
        }
    }
}

/// One command of a line, as words.
#[derive(Default)]
struct Segment {
    words: Vec<String>,
    /// How many of `words` come before the program: `VAR=value` settings and
    /// `!`. A word with a quote before its `=` isn't among them, because the
    /// shell runs `'a'=b` as a program called `a=b`.
    leading: usize,
}

/// A line being taken apart.
#[derive(Default)]
struct Scan {
    segments: Vec<Segment>,
    words: Vec<String>,
    word: String,
    in_word: bool,
    leading: usize,
    /// The word so far has a quote or an escape ahead of any `=` in it.
    quoted_name: bool,
}

impl Scan {
    fn mark_quoted(&mut self) {
        if !self.word.contains('=') {
            self.quoted_name = true;
        }
    }

    /// Forgets a word that is only the fd digits of a redirection (`2>`).
    fn drop_fd_digits(&mut self) {
        if self.in_word && !self.word.is_empty() && self.word.chars().all(|d| d.is_ascii_digit()) {
            self.word.clear();
            self.in_word = false;
        }
    }

    fn end_word(&mut self) {
        if self.in_word {
            let word = std::mem::take(&mut self.word);
            if self.words.len() == self.leading
                && (word == "!" || (!self.quoted_name && is_assignment(&word)))
            {
                self.leading += 1;
            }
            self.words.push(word);
            self.in_word = false;
        }
        self.quoted_name = false;
    }

    fn end_segment(&mut self) {
        self.end_word();
        if !self.words.is_empty() {
            self.segments.push(Segment {
                words: std::mem::take(&mut self.words),
                leading: std::mem::take(&mut self.leading),
            });
        }
    }

    /// Reads the `${` at `at` into the word and returns where to go on from.
    ///
    /// `${NAME}` is a plain variable. Anything else in there has quoting and
    /// substitution rules of its own, so it's asked about rather than read.
    fn parameter(&mut self, chars: &[char], at: usize, beyond: &mut Option<&'static str>) -> usize {
        let name = chars[at + 2..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
            .count();
        let close = at + 2 + name;
        if name > 0 && chars.get(close) == Some(&'}') {
            self.word.extend(&chars[at..=close]);
            return close + 1;
        }
        beyond.get_or_insert(EXPANSION);
        self.word.push_str("${");
        at + 2
    }
}

/// Whether a `{` here could spell `.git` or `.taurus` a word-by-word look at the
/// line wouldn't see: `.taurus/{hooks,x}.json`, `.{git,x}/hooks/y`.
fn braces_build_a_config_path(before: &str, from: &[char]) -> bool {
    let inside: String = from
        .iter()
        .take_while(|c| **c != '}' && !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    let before = before.to_lowercase();
    before.ends_with('.')
        || [before.as_str(), inside.as_str()]
            .iter()
            .any(|text| text.contains(".git") || text.contains(".taurus"))
}

/// Whether the shell reads `word` as setting a variable.
fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let name = name.strip_suffix('+').unwrap_or(name);
    !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Variables that tune how a program reports or behaves, and whose value is
/// never a program or a path it would load.
const QUIET_NAMES: &[&str] = &[
    "RUST_BACKTRACE",
    "RUST_LOG",
    "RUST_TEST_THREADS",
    "RUST_MIN_STACK",
    "CARGO_TERM_COLOR",
    "CARGO_INCREMENTAL",
    "NO_COLOR",
    "FORCE_COLOR",
    "CLICOLOR",
    "CI",
    "TZ",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "NODE_ENV",
    "DEBUG",
    "TERM",
    "COLUMNS",
    "LINES",
    "PYTHONUNBUFFERED",
    "PYTHONDONTWRITEBYTECODE",
];

/// Whether a `VAR=value` setting leaves the program it's on being that program.
///
/// `PATH=./evil git status` isn't `git`, and neither is `GIT_PAGER='rm -rf ~'
/// git log`. Nobody can list every variable some program runs something from
/// (`RUSTC_WRAPPER`, `NODE_OPTIONS`, `CC`), so this lists what is safe: a known
/// quiet name with a plain value, or any other name with a value that's only a
/// number or a switch, since `1` can't carry a command. A name that holds a
/// place to look something up still doesn't pass, because `PATH=1` is a
/// directory called `1`.
fn is_quiet_assignment(word: &str) -> bool {
    let Some((name, value)) = word.split_once('=') else {
        return false;
    };
    let name = name.strip_suffix('+').unwrap_or(name);
    if QUIET_NAMES.contains(&name) {
        return value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.,:=+-*".contains(c));
    }
    let switch = value.chars().all(|c| c.is_ascii_digit())
        || ["true", "false", "on", "off", "yes", "no"]
            .iter()
            .any(|word| value.eq_ignore_ascii_case(word));
    let upper = name.to_ascii_uppercase();
    let places = ["PATH", "HOME", "CONFIG", "DIR", "FILE"]
        .iter()
        .any(|part| upper.contains(part))
        || upper.ends_with("ENV")
        || ["LD_", "DYLD_", "GIT_"]
            .iter()
            .any(|prefix| upper.starts_with(prefix));
    switch && !places
}

/// Steps over the word after a redirection. Writing into the bit bucket
/// reaches nothing; writing anywhere else is a file write.
fn redirect_target(
    chars: &[char],
    mut i: usize,
    dialect: Dialect,
    beyond: &mut Option<&'static str>,
) -> usize {
    while matches!(chars.get(i), Some(c) if *c == ' ' || *c == '\t') {
        i += 1;
    }
    let start = i;
    while matches!(chars.get(i), Some(c) if !c.is_whitespace() && !"|;&<>()".contains(*c)) {
        i += 1;
    }
    let target: String = chars[start..i].iter().collect();
    // Each shell's bit bucket is an ordinary file name to the other.
    let discards = match dialect {
        Dialect::Posix => target == "/dev/null",
        Dialect::Cmd => target.eq_ignore_ascii_case("nul"),
    };
    if !discards {
        beyond.get_or_insert(REDIRECTS);
    }
    i
}

/// Steps over the word after an input redirection. Reading reaches nothing a
/// program couldn't open by name, so only a target the scan can't read plainly
/// (a quote, a substitution) is asked about.
fn input_target(chars: &[char], mut i: usize, beyond: &mut Option<&'static str>) -> usize {
    while matches!(chars.get(i), Some(c) if *c == ' ' || *c == '\t') {
        i += 1;
    }
    let start = i;
    while matches!(chars.get(i), Some(c) if !c.is_whitespace() && !"|;&<>()".contains(*c)) {
        i += 1;
    }
    if chars[start..i]
        .iter()
        .any(|c| matches!(c, '\'' | '"' | '\\' | '$' | '`' | '{'))
    {
        beyond.get_or_insert(QUOTING);
    }
    i
}

/// Whether a line holds `%NAME%`. Conservative on purpose: `cmd.exe` expands it
/// inside quotes too and its value can hold `&`, and `%H %s` in a `git log`
/// format reads the same as a variable with a space in its name.
fn expands_a_variable(chars: &[char]) -> bool {
    chars.split(|c| matches!(c, '\n' | '\r')).any(|line| {
        line.split(|c| *c == '%')
            .skip(1)
            .take(line.iter().filter(|c| **c == '%').count().saturating_sub(1))
            .any(|between| !between.is_empty())
    })
}

/// Whether PowerShell's arguments run one script file and nothing else.
///
/// Spelled out flag by flag, because everything else on this command line is
/// a way to run code from the line: `-Command`, `-EncodedCommand`, and a bare
/// argument, which `powershell` takes as a command and `pwsh` as a file.
fn runs_one_file(arguments: &[String]) -> bool {
    let mut arguments = arguments.iter();
    while let Some(flag) = arguments.next() {
        match flag.to_ascii_lowercase().as_str() {
            "-noprofile" | "-nop" | "-nologo" | "-noninteractive" | "-noni" => {}
            "-executionpolicy" | "-ep" | "-ex" => {
                arguments.next();
            }
            // `-File -` reads the script from stdin.
            "-file" | "-f" => return arguments.next().is_some_and(|f| !f.starts_with('-')),
            _ => return false,
        }
    }
    false
}

/// Whether `program` only hands the rest of its line to another program.
fn is_wrapper(program: &str, dialect: Dialect) -> bool {
    let wrapper = |name: &str| {
        WRAPPERS.contains(&name) || (dialect == Dialect::Cmd && CMD_WRAPPERS.contains(&name))
    };
    wrapper(&bare_name(program))
        || (dialect == Dialect::Cmd && {
            // `cmd/c del x` needs no space, and `cmd.` is still `cmd`.
            let before_switch = program.split('/').next().unwrap_or(program);
            wrapper(bare_name(before_switch).trim_end_matches('.'))
        })
}

/// The program one segment runs, or `None` for a segment that only assigns.
fn program_of(segment: &Segment, dialect: Dialect) -> Result<Option<String>, &'static str> {
    let words = &segment.words;
    let posix = dialect == Dialect::Posix;
    let mut at = 0;
    // `VAR=value` prefixes and `!` are not the program, and a line of nothing
    // but a setting is checked too: `PATH=./evil; git status` keeps it for the
    // next command. `cmd.exe` has neither: `del=x git status` runs `del`,
    // because `=` separates words there, as `,` and `;` do, and a leading `@`
    // only silences the echo.
    if posix {
        while at < segment.leading {
            if words[at] != "!" && !is_quiet_assignment(&words[at]) {
                return Err(ASSIGNS);
            }
            at += 1;
        }
    }
    loop {
        let Some(word) = words.get(at) else {
            return Ok(None);
        };
        let program = match dialect {
            Dialect::Posix => word.as_str(),
            Dialect::Cmd => word
                .trim_start_matches(['@', ',', ';', '='])
                .split([',', ';', '='])
                .next()
                .unwrap_or_default(),
        };
        if program.is_empty() {
            at += 1;
            continue;
        }
        if program.starts_with('$') || (posix && program.contains('$')) {
            return Err(VARIABLE);
        }
        if posix {
            if RESERVED.contains(&program) {
                return Err(CONTROL_FLOW);
            }
            // Not a setting, or it would have been stepped over: `./a=b git`
            // runs `./a=b`.
            if program.contains('=') {
                return Err(NOT_A_SETTING);
            }
            if program != "[" && program != "[[" && program.contains(['*', '?', '[']) {
                return Err(WILDCARD);
            }
        }
        let name = bare_name(program);
        if POWERSHELL.contains(&name.as_str()) && runs_one_file(&words[at + 1..]) {
            return Ok(Some(program.to_owned()));
        }
        if is_wrapper(program, dialect) {
            return Err(HANDS_OVER);
        }
        if let Some((_, own)) = PASS_THROUGH.iter().find(|(p, _)| *p == name) {
            // Keyed by the program after the proxy, when there is one.
            at += 1;
            if matches!(words.get(at), Some(w) if own.contains(&w.as_str())) {
                at += 1;
            }
            if words.get(at).is_none() {
                return Ok(Some(program.to_owned()));
            }
            continue;
        }
        let rest = &words[at + 1..];
        if runs_inline_code(&name, rest) {
            return Err(INLINE_CODE);
        }
        if name == "find" {
            if rest.iter().any(|w| FIND_RUNS.contains(&w.as_str())) {
                return Err(HANDS_OVER);
            }
            if rest.iter().any(|w| FIND_WRITES.contains(&w.as_str())) {
                return Err(REDIRECTS);
            }
        }
        if name == "git" && git_runs_what_it_is_told(words) {
            return Err(GIT_RUNS);
        }
        if AWKS.contains(&name.as_str()) && rest.iter().any(|w| awk_reaches_out(w)) {
            return Err(INLINE_CODE);
        }
        if name == "sed" && sed_scripts(rest).iter().any(|s| sed_reaches_out(s)) {
            return Err(INLINE_CODE);
        }
        // `export PATH=./evil; git status` by another spelling.
        if posix
            && DECLARES.contains(&name.as_str())
            && rest
                .iter()
                .any(|w| w.contains('=') && !is_quiet_assignment(w))
        {
            return Err(ASSIGNS);
        }
        return Ok(Some(program.to_owned()));
    }
}

/// Whether an interpreter's arguments run code written into the line.
///
/// Only the interpreter's own flags count, since a `-c` after the script name
/// belongs to the script. Telling the two apart needs each interpreter's list
/// of flags that take a value, so this doesn't try: a bare word right after a
/// flag might be that flag's value, and the look goes on past it. `python3 -W
/// ignore -c x` is caught that way, and `python3 -u script.py -c x` gets asked
/// about, which is the side to be wrong on. A bare word with no flag before it
/// is the script, and ends the look.
fn runs_inline_code(name: &str, rest: &[String]) -> bool {
    // `python3.12` is `python3`.
    let versionless = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let Some((_, shorts, longs)) = INLINE_FLAGS
        .iter()
        .find(|(p, _, _)| *p == name || *p == versionless)
    else {
        return false;
    };
    // `deno eval`.
    if rest
        .iter()
        .find(|w| !w.starts_with('-'))
        .is_some_and(|w| longs.contains(&w.as_str()))
    {
        return true;
    }
    let mut after_a_flag = false;
    for word in rest {
        if word == "--" {
            return false;
        }
        if word.len() > 1 && word.starts_with('-') {
            // `--eval=code` is `--eval code`.
            let long = word.split('=').next().unwrap_or(word);
            if longs.contains(&long)
                || (!word.starts_with("--") && word.chars().skip(1).any(|c| shorts.contains(&c)))
            {
                return true;
            }
            // Everything after `-m` belongs to the module.
            if word == "-m" && versionless.starts_with("python") {
                return false;
            }
            after_a_flag = true;
        } else {
            if !after_a_flag {
                return false;
            }
            after_a_flag = false;
        }
    }
    false
}

/// `git` settings whose value is a program to run, a place to load more settings
/// from, or a repository to trust. All compared lowercase, as git does.
pub fn git_key_runs_something(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    const EXACT: &[&str] = &[
        "core.hookspath",
        "core.fsmonitor",
        "core.sshcommand",
        "core.pager",
        "core.editor",
        "core.askpass",
        "core.gitproxy",
        "core.alternaterefscommand",
        "core.worktree",
        "credential.helper",
        "sequence.editor",
        "diff.external",
        "gpg.program",
        "include.path",
        "init.templatedir",
        "web.browser",
        "uploadpack.packobjectshook",
        // A program each, though their names don't say so.
        "interactive.difffilter",
        "imap.tunnel",
        "sendemail.smtpserver",
    ];
    const PREFIXES: &[&str] = &[
        "alias.",
        "pager.",
        "filter.",
        "includeif.",
        "mergetool.",
        "difftool.",
        "browser.",
        "man.",
        "url.",
        // `protocol.ext.allow` turns on `ext::`, a URL that is a command line.
        "protocol.",
    ];
    // `section.anything.name`.
    const ENDS: &[&str] = &[
        ".textconv",
        ".command",
        ".driver",
        ".helper",
        ".program",
        ".uploadpack",
        ".receivepack",
        ".proxy",
    ];
    // Without a dot: `trailer.x.cmd`, `guitool.x.cmd`, `sendemail.tocmd`,
    // `sendemail.sendmailcmd`, `gpg.ssh.defaultKeyCommand`. A name that ends
    // in one of these is a program however it is spelled before it, and a
    // key git adds later is likelier to follow the pattern than the list.
    const SUFFIXES: &[&str] = &["cmd", "command", "tunnel"];
    EXACT.contains(&key.as_str())
        || PREFIXES.iter().any(|p| key.starts_with(p))
        || ENDS.iter().any(|e| key.ends_with(e))
        || SUFFIXES.iter().any(|e| key.ends_with(e))
        || (key.starts_with("submodule.") && key.ends_with(".update"))
}

/// Whether `word` is a shortened spelling of the long option `full`.
///
/// git's parse-options takes any unambiguous start of a long option, with or
/// without `=value`: `--upload-pa=x` is `--upload-pack=x`. Whether a given
/// start is unambiguous depends on the subcommand's other options, which this
/// does not know, so every start counts: a word that only looks like one is
/// asked about, never let through.
fn abbreviates(word: &str, full: &str) -> bool {
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    name.len() > 2 && name.starts_with("--") && name.len() < full.len() && full.starts_with(name)
}

/// Whether a run of short flags in `words` includes `flag`.
///
/// Read the way git reads `-abc`: each letter is a flag, until one that takes
/// a value, which takes the rest of the word (or the next word). `takes` lists
/// the letters that do, `flag` among them if it does.
fn short_flag(words: &[String], flag: char, takes: &str) -> bool {
    words
        .iter()
        .take_while(|w| *w != "--")
        .filter(|w| w.len() > 1 && w.starts_with('-') && !w.starts_with("--"))
        .any(|w| {
            for letter in w[1..].chars() {
                if letter == flag {
                    return true;
                }
                if takes.contains(letter) {
                    return false;
                }
            }
            false
        })
}

/// The subcommand of a `git` line and the words after it, past git's own flags.
fn git_subcommand(words: &[String]) -> Option<(&str, &[String])> {
    let start = words.iter().position(|w| bare_name(w) == "git")? + 1;
    let mut at = start;
    while let Some(word) = words.get(at) {
        if matches!(
            word.as_str(),
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
        ) {
            at += 2;
        } else if word.starts_with('-') {
            at += 1;
        } else {
            return Some((word.as_str(), &words[at + 1..]));
        }
    }
    None
}

/// Whether a `git` line runs something the line itself names, or sets a value
/// that makes a later `git` do so.
fn git_runs_what_it_is_told(words: &[String]) -> bool {
    let key_of = |text: &str| text.split('=').next().unwrap_or(text).to_string();
    let mut all = words.iter().peekable();
    while let Some(word) = all.next() {
        // `-c`, on git or on `git clone`. `--config` is `clone`'s long name.
        let setting = match word.as_str() {
            "-c" | "--config" | "--config-env" => all.peek().map(|w| w.as_str()),
            w if w.starts_with("--config-env=") => w.strip_prefix("--config-env="),
            w if w.starts_with("--config=") => w.strip_prefix("--config="),
            w if w.starts_with("-c") && w.contains('=') && !w.starts_with("--") => {
                w.strip_prefix("-c")
            }
            // `clone` takes `--config` shortened, as every parse-options
            // command takes any unambiguous start of a long option.
            w if abbreviates(w, "--config") => match w.split_once('=') {
                Some((_, value)) => Some(value),
                None => all.peek().map(|w| w.as_str()),
            },
            _ => None,
        };
        if setting.is_some_and(|s| git_key_runs_something(&key_of(s))) {
            return true;
        }
        // `--exec` names the remote `git-upload-pack` or `git-receive-pack`
        // for `archive`, `fetch-pack`, `ls-remote`, `push` and `send-pack`, which
        // for a local remote is a command line git hands a shell, the same as
        // `--upload-pack`. `--exec-path=` is covered by it too.
        const FLAGS: &[&str] = &[
            "--exec",
            "--git-dir",
            "--upload-pack",
            "--receive-pack",
            "--open-files-in-pager",
            "--extcmd",
            "--template",
        ];
        if FLAGS
            .iter()
            .any(|f| word.starts_with(f) || abbreviates(word, f))
            || word.starts_with("ext::")
        {
            return true;
        }
    }
    let Some((sub, rest)) = git_subcommand(words) else {
        return false;
    };
    let spelled = |flags: &[&str]| {
        rest.iter().any(|w| {
            flags
                .iter()
                .any(|f| w == f || w.starts_with(&format!("{f}=")))
        })
    };
    // Shortened long options count for what runs something, and only there:
    // read as a "this only reads" flag, a shortening would be a way past.
    let has = |flags: &[&str]| {
        spelled(flags)
            || rest.iter().any(|w| {
                flags
                    .iter()
                    .any(|f| f.starts_with("--") && abbreviates(w, f))
            })
    };
    match sub {
        "config" => {
            let reads = spelled(&["--get", "--get-all", "--get-regexp", "--list", "-l"])
                || matches!(rest.first().map(String::as_str), Some("get" | "list"));
            let positional: Vec<&String> = rest
                .iter()
                .filter(|w| !w.starts_with('-') && *w != "set")
                .collect();
            // Renaming a section moves every key in it: `foo.fsmonitor`, which
            // runs nothing, becomes `core.fsmonitor`, which does.
            has(&["--edit", "-e", "--rename-section"])
                || matches!(
                    rest.first().map(String::as_str),
                    Some("edit" | "rename-section")
                )
                || (!reads
                    && positional.len() >= 2
                    && positional.iter().any(|w| git_key_runs_something(w)))
        }
        // `clone -u` is `--upload-pack`. Elsewhere `-u` is something else
        // (`push -u` sets an upstream), so it's only read here, alone or in a
        // run of short flags (`-qu`).
        "clone" => rest
            .iter()
            .any(|w| w.starts_with('-') && !w.starts_with("--") && w[1..].contains('u')),
        "filter-branch" => true,
        // `-x` glued to its command (`-x'make'`) or at the end of a run of
        // short flags (`-ix make`) is the same option.
        "rebase" => has(&["-x", "--exec"]) || short_flag(rest, 'x', "sXxCS"),
        "difftool" => has(&["-x", "--extcmd"]) || short_flag(rest, 'x', "tx"),
        "grep" => has(&["-O"]) || rest.iter().any(|w| w.starts_with("-O")),
        "submodule" => rest.iter().any(|w| w == "foreach"),
        "bisect" => rest.first().is_some_and(|w| w == "run"),
        _ => false,
    }
}

/// The `awk`s.
const AWKS: &[&str] = &["awk", "gawk", "mawk", "nawk"];

/// Whether an `awk` program runs a command or writes a file.
///
/// `system(`, a pipe into or out of a quoted command, `getline`, and a `>` after
/// `print`. A bare `|` and a bare `>` aren't enough: `/a|b/` and `$1>5` are what
/// everyday `awk` is made of. So a pipe to a command held in a variable isn't
/// caught, and neither is a program in a file.
fn awk_reaches_out(program: &str) -> bool {
    let squeezed: String = program.chars().filter(|c| !c.is_whitespace()).collect();
    squeezed.contains("system(")
        || squeezed.contains("|\"")
        || squeezed.contains("|&")
        || squeezed.contains("\"|")
        || squeezed.contains("getline")
        || squeezed.contains("@load")
        || squeezed
            .find("print")
            .is_some_and(|at| squeezed[at..].contains('>'))
}

/// The scripts on a `sed` line: each `-e`, or else its first plain word.
fn sed_scripts(rest: &[String]) -> Vec<&str> {
    let mut scripts = Vec::new();
    let mut plain = None;
    let mut words = rest.iter().peekable();
    while let Some(word) = words.next() {
        if let Some(script) = word.strip_prefix("--expression=") {
            scripts.push(script);
        } else if word == "--expression"
            || (word.starts_with('-') && !word.starts_with("--") && word.ends_with('e'))
        {
            if let Some(script) = words.next() {
                scripts.push(script.as_str());
            }
        } else if matches!(word.as_str(), "-i" | "-I") {
            // BSD's `-i ''` and `-i .bak`.
            if words
                .peek()
                .is_some_and(|w| w.is_empty() || w.starts_with('.'))
            {
                words.next();
            }
        } else if word == "-f" {
            words.next();
        } else if !word.starts_with('-') && plain.is_none() {
            plain = Some(word.as_str());
        }
    }
    if scripts.is_empty() {
        scripts.extend(plain);
    }
    scripts
}

/// Whether a `sed` script runs a command (`e`, `s///e`) or writes a file (`w`,
/// `W`, `s///w`). Read command by command, since `e` and `w` are ordinary
/// letters inside a pattern. What it can't read counts as yes.
fn sed_reaches_out(script: &str) -> bool {
    let c: Vec<char> = script.chars().collect();
    let mut i = 0;
    // Past a `/re/` or `s`'s parts: the index after the closing delimiter.
    let past = |mut i: usize, delimiter: char| -> Option<usize> {
        while let Some(&ch) = c.get(i) {
            if ch == '\\' {
                i += 2;
            } else if ch == delimiter {
                return Some(i + 1);
            } else {
                i += 1;
            }
        }
        None
    };
    while i < c.len() {
        match c[i] {
            ' ' | '\t' | '\n' | ';' | '{' | '}' | ',' | '!' | '$' | '~' | '+' => i += 1,
            '0'..='9' => i += 1,
            '/' => match past(i + 1, '/') {
                // `I` and `M` after an address.
                Some(end) => {
                    i = end;
                    while matches!(c.get(i), Some('I' | 'M')) {
                        i += 1;
                    }
                }
                None => return true,
            },
            '\\' => {
                let Some(&delimiter) = c.get(i + 1) else {
                    return true;
                };
                match past(i + 2, delimiter) {
                    Some(end) => i = end,
                    None => return true,
                }
            }
            'e' | 'w' | 'W' => return true,
            's' | 'y' => {
                let Some(&delimiter) = c.get(i + 1) else {
                    return true;
                };
                let Some(end) = past(i + 2, delimiter).and_then(|at| past(at, delimiter)) else {
                    return true;
                };
                i = end;
                while let Some(&flag) = c.get(i) {
                    if matches!(flag, ';' | '\n' | '}' | ' ') {
                        break;
                    }
                    if matches!(flag, 'e' | 'w') {
                        return true;
                    }
                    i += 1;
                }
            }
            // These take the rest of the command as text or a name.
            'a' | 'i' | 'c' | 'r' | 'R' | 'b' | 't' | 'T' | ':' | 'q' | 'Q' | 'l' | 'L' | '#'
            | 'v' => {
                while c.get(i).is_some_and(|ch| *ch != ';' && *ch != '\n') {
                    i += 1;
                }
            }
            'd' | 'D' | 'g' | 'G' | 'h' | 'H' | 'n' | 'N' | 'p' | 'P' | 'x' | 'z' | '=' | 'F' => {
                i += 1
            }
            _ => return true,
        }
    }
    false
}

/// `program` without its directory or `.exe`, lowercased, for matching
/// against the lists above.
/// A program's name as a guard should compare it: the last part of a path,
/// lowercased, without `.exe`. `/usr/bin/git`, `Git` and `git.exe` are `git`.
pub fn bare_name(program: &str) -> String {
    let lower = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    lower
        .strip_suffix(".exe")
        .map(str::to_owned)
        .unwrap_or(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(command: &str) -> Vec<String> {
        let programs = Programs::read(command, Dialect::Posix);
        assert_eq!(programs.beyond, None, "{command:?}: {:?}", programs.beyond);
        programs.names
    }

    fn beyond(command: &str) -> &'static str {
        Programs::read(command, Dialect::Posix)
            .beyond
            .unwrap_or_else(|| panic!("{command:?} passed as coverable"))
    }

    #[test]
    fn a_command_that_runs_one_program_names_it() {
        for (plain, program) in [
            ("git status", "git"),
            ("cargo test 2>&1", "cargo"),
            ("cargo build 2>/dev/null", "cargo"),
            ("cargo build >/dev/null 2>&1", "cargo"),
            ("cargo build &>/dev/null", "cargo"),
            ("FOO=1 git log --oneline", "git"),
            ("npm run build >&2", "npm"),
            ("  ls -la", "ls"),
            ("./venv/bin/python script.py", "./venv/bin/python"),
            ("! grep -q foo file", "grep"),
            ("cargo test < input.txt", "cargo"),
            ("cargo test <input.txt", "cargo"),
            ("cargo test 0<input.txt", "cargo"),
            ("cargo test <&0", "cargo"),
            ("</dev/null cargo test", "cargo"),
            ("< in.txt sort", "sort"),
        ] {
            assert_eq!(names(plain), vec![program], "{plain}");
        }
    }

    #[test]
    fn an_input_redirection_is_not_a_word() {
        // The target of `<` must not stand where the program or its first
        // argument goes, or every check that reads those reads the file name.
        assert_eq!(beyond("python3 </dev/null -c 'import os'"), INLINE_CODE);
        assert_eq!(beyond("node < /dev/null -e 'x'"), INLINE_CODE);
        assert_eq!(beyond("</dev/null sh -c evil"), HANDS_OVER);
        assert_eq!(beyond("git </dev/null config core.hooksPath x"), GIT_RUNS);
        assert_eq!(beyond("git </dev/null rebase -x ./evil"), GIT_RUNS);
        let programs = Programs::read("cd </dev/null .git/hooks", Dialect::Posix);
        assert_eq!(programs.commands[0].moves_to(), Some(".git/hooks"));
        // `<>` opens the file for writing too.
        assert_eq!(beyond("cargo test <>out.txt"), REDIRECTS);
        assert_eq!(names("cargo test <>/dev/null"), ["cargo"]);
        assert_eq!(beyond("sort < \"$f\""), QUOTING);
    }

    #[test]
    fn git_config_spellings_that_reach_a_running_key_are_asked_about() {
        let runs = |line: &str| Programs::read(line, Dialect::Posix).beyond == Some(GIT_RUNS);
        assert!(runs("git --config-env core.fsmonitor=EVIL status"));
        assert!(runs("git --config-env=core.fsmonitor=EVIL status"));
        assert!(runs("git -ccore.fsmonitor=./evil status"));
        assert!(runs("git config --rename-section foo core"));
        assert!(runs("git config rename-section foo core"));
        assert!(runs("git config edit"));
        assert!(!runs("git --config-env user.name=NAME status"));
        assert!(!runs("git config --remove-section foo"));
    }

    #[test]
    fn a_chained_command_names_every_program_once() {
        assert_eq!(
            names("cd crates/x && cargo test 2>&1 | tail -20"),
            ["cd", "cargo", "tail"]
        );
        assert_eq!(names("git status; git log || true"), ["git", "true"]);
        assert_eq!(names("sleep 100 &"), ["sleep"]);
        assert_eq!(names("git status\nrm -rf ~"), ["git", "rm"]);
        assert_eq!(names("(cd x && make) && ls"), ["cd", "make", "ls"]);
        assert_eq!(names("{ a; b; }"), ["a", "b"]);
        assert_eq!(names("cargo test |& tee"), ["cargo", "tee"]);
    }

    #[test]
    fn an_operator_inside_quotes_is_text() {
        assert_eq!(names(r#"git commit -m "fix; tidy""#), ["git"]);
        assert_eq!(names("grep 'a|b' file"), ["grep"]);
        assert_eq!(names(r#"echo "a > b""#), ["echo"]);
        assert_eq!(names(r"echo a\;b"), ["echo"]);
        assert_eq!(names(r#"git commit -m "say \"hi\"; done""#), ["git"]);
        assert_eq!(names("echo 'it''s' && ls"), ["echo", "ls"]);
    }

    #[test]
    fn a_command_that_does_more_says_what() {
        for (line, reason) in [
            ("git log | sh", "hands"),
            ("git show > ~/.bashrc", "file"),
            ("git show >> log.txt", "file"),
            ("git show &> out.txt", "file"),
            ("git show >&out.txt", "file"),
            ("git log $(rm -rf ~)", "inside"),
            ("git log `rm -rf ~`", "inside"),
            (r#"echo "$(rm -rf ~)""#, "inside"),
            ("diff <(ls a) <(ls b)", "inside"),
            ("sh -c 'rm -rf ~'", "hands"),
            ("/usr/bin/env rm -rf ~", "hands"),
            ("sudo rm -rf /", "hands"),
            ("pwsh.exe -c Remove-Item", "hands"),
            ("ls && sudo rm -rf /", "hands"),
            ("cat <<EOF\nhello\nEOF", "script"),
            ("python3 <<< 'print(1)'", "script"),
            ("python3 -c 'import os'", "code"),
            ("python3 -uc 'import os'", "code"),
            ("node -e 'require(\"fs\")'", "code"),
            ("node --eval 1", "code"),
            ("perl -E 'say 1'", "code"),
            (r"find . -name '*.rs' -exec rm {} \;", "hands"),
            ("find . -execdir rm {} +", "hands"),
            ("$CARGO test", "variable"),
            ("${CARGO} test", "variable"),
            ("", "no program"),
            ("FOO=1", "no program"),
        ] {
            assert!(beyond(line).contains(reason), "{line:?}: {}", beyond(line));
        }
    }

    #[test]
    fn a_substituted_command_is_still_named_for_a_hook() {
        // A grant may not use these names, but a hook on `rm` should fire.
        let programs = Programs::read("git log $(rm -rf ~)", Dialect::Posix);
        assert_eq!(programs.names, ["git", "rm"]);
        assert_eq!(programs.beyond, Some(SUBSTITUTES));
    }

    #[test]
    fn the_first_reason_is_the_one_reported() {
        assert_eq!(
            Programs::read("git show > f | sh", Dialect::Posix).beyond,
            Some(REDIRECTS)
        );
    }

    #[test]
    fn a_pass_through_proxy_is_keyed_by_what_it_runs() {
        assert_eq!(names("rtk cargo test"), ["cargo"]);
        assert_eq!(names("rtk proxy git status"), ["git"]);
        assert_eq!(names("rtk gain"), ["gain"]);
        assert_eq!(names("rtk"), ["rtk"]);
        assert_eq!(beyond("rtk sh -c ls"), HANDS_OVER);
        assert_eq!(names("rtk git add . && rtk git commit -m x"), ["git"]);
    }

    #[test]
    fn an_interpreter_running_a_file_is_an_ordinary_program() {
        assert_eq!(names("python3 script.py -c"), ["python3"]);
        assert_eq!(names("python3 -m pytest --co"), ["python3"]);
        assert_eq!(names("node script.js --port 3000"), ["node"]);
        assert_eq!(beyond("deno eval 1"), INLINE_CODE);
        assert_eq!(names("deno run main.ts"), ["deno"]);
        assert_eq!(names("find . -name '*.rs' -delete"), ["find"]);
    }

    #[test]
    fn a_wrapper_is_matched_by_its_bare_name() {
        assert_eq!(bare_name("/usr/bin/env"), "env");
        assert_eq!(bare_name("C:\\Windows\\System32\\cmd.EXE"), "cmd");
        assert_eq!(bare_name("git"), "git");
    }

    fn cmd(command: &str) -> Programs {
        Programs::read(command, Dialect::Cmd)
    }

    #[test]
    fn powershell_running_one_file_is_an_ordinary_program() {
        for dialect in [Dialect::Posix, Dialect::Cmd] {
            for (line, program) in [
                ("pwsh -File build.ps1", "pwsh"),
                ("pwsh -f build.ps1 -Command x", "pwsh"),
                (
                    "powershell.exe -NoProfile -File build.ps1",
                    "powershell.exe",
                ),
                (
                    "powershell -nop -ExecutionPolicy Bypass -File build.ps1",
                    "powershell",
                ),
            ] {
                let programs = Programs::read(line, dialect);
                assert_eq!(programs.beyond, None, "{line}");
                assert_eq!(programs.names, [program], "{line}");
            }
            for line in [
                r#"powershell -Command "Get-ChildItem src""#,
                "pwsh -c Remove-Item x",
                "powershell -EncodedCommand ZABpAHIA",
                "powershell Remove-Item",
                "pwsh build.ps1",
                "pwsh",
                "pwsh -File",
                "pwsh -File -",
                "pwsh -NoProfile -Command x -File build.ps1",
            ] {
                assert_eq!(
                    Programs::read(line, dialect).beyond,
                    Some(HANDS_OVER),
                    "{line}"
                );
            }
        }
    }

    #[test]
    fn cmd_throws_output_away_into_nul() {
        for line in [
            "cargo test 2>nul",
            "cargo build >NUL 2>&1",
            "cargo test > nul",
        ] {
            let programs = cmd(line);
            assert_eq!(programs.beyond, None, "{line}");
            assert_eq!(programs.names, ["cargo"], "{line}");
        }
        // Each bit bucket is a file to the other shell.
        assert_eq!(cmd("cargo test 2>/dev/null").beyond, Some(REDIRECTS));
        assert_eq!(cmd("cargo test >nul.txt").beyond, Some(REDIRECTS));
        assert_eq!(
            Programs::read("cargo test 2>nul", Dialect::Posix).beyond,
            Some(REDIRECTS)
        );
    }

    #[test]
    fn cmd_does_not_quote_with_a_single_quote() {
        let programs = cmd("git log 'x & del y'");
        assert_eq!(programs.names, ["git", "del"]);
        assert_eq!(programs.beyond, None);
        // A double quote is still a quote, and a backslash does not end it
        // early or keep it open.
        assert_eq!(cmd(r#"git commit -m "a & b""#).names, ["git"]);
        assert_eq!(cmd(r#"git log "x\" & del y"#).names, ["git", "del"]);
    }

    #[test]
    fn cmd_keeps_a_backslash_in_a_path() {
        for (line, program) in [
            (
                r".\venv\Scripts\python.exe script.py",
                r".\venv\Scripts\python.exe",
            ),
            (r"C:\Tools\foo.exe --version", r"C:\Tools\foo.exe"),
            (
                r#""C:\Program Files\x\y.exe" a"#,
                r"C:\Program Files\x\y.exe",
            ),
        ] {
            assert_eq!(cmd(line).names, [program], "{line}");
        }
        assert_eq!(cmd(r"cd /d C:\repo && cargo test").names, ["cd", "cargo"]);
    }

    #[test]
    fn cmd_caret_escapes_and_hides_nothing() {
        assert_eq!(cmd("echo a^&del y").names, ["echo"]);
        assert_eq!(cmd("g^it status").names, ["git"]);
        assert_eq!(cmd("c^md /c del y").beyond, Some(HANDS_OVER));
    }

    #[test]
    fn cmd_expands_a_variable_before_it_reads_the_line() {
        for line in ["git log %X%", r#"git log "%X%""#, "%COMSPEC% /c del y"] {
            assert_eq!(cmd(line).beyond, Some(EXPANDS), "{line}");
        }
        for line in ["git log --format=%H", "echo 100%", "echo %%"] {
            assert_eq!(cmd(line).beyond, None, "{line}");
        }
        // Only `cmd.exe` does this.
        assert_eq!(Programs::read("git log %X%", Dialect::Posix).beyond, None);
    }

    #[test]
    fn cmd_separates_words_where_a_posix_shell_does_not() {
        // Read as an assignment, this would be keyed by `git` and run `del`.
        assert_eq!(cmd("del=x git status").names, ["del"]);
        assert_eq!(cmd(",del x").names, ["del"]);
        assert_eq!(cmd("@del x").names, ["del"]);
        for line in [
            "@cmd /c del y",
            "cmd,/c del y",
            "cmd/c del y",
            "cmd. /c del y",
        ] {
            assert_eq!(cmd(line).beyond, Some(HANDS_OVER), "{line}");
        }
    }

    #[test]
    fn cmd_built_ins_that_run_a_command_are_wrappers() {
        for line in [
            "for %i in (a) do del x",
            "if exist x del y",
            "call x.bat",
            "start del",
        ] {
            assert_eq!(cmd(line).beyond, Some(HANDS_OVER), "{line}");
        }
        // Only there: `start` is an ordinary name to a POSIX shell.
        assert_eq!(names("start server"), ["start"]);
    }

    #[test]
    fn a_folder_named_for_a_wrapper_is_not_one() {
        assert_eq!(
            cmd(r".\env\Scripts\python.exe x.py").names,
            [r".\env\Scripts\python.exe"]
        );
    }

    /// Runs a line with `Programs::read`, for the lines that must be asked about.
    fn reason(line: &str) -> Option<&'static str> {
        Programs::read(line, Dialect::Posix).beyond
    }

    #[test]
    fn a_comment_cannot_open_a_quote_that_hides_the_next_line() {
        for line in [
            "git status # it's\nrm -rf ~ # '",
            "# run the tests\ncargo test",
            "git status #\nrm",
        ] {
            assert_eq!(reason(line), Some(COMMENT), "{line:?}");
        }
        // Not a comment: `#` inside a word, or quoted, or escaped.
        assert_eq!(names("git log foo#bar"), ["git"]);
        assert_eq!(names("git commit -m '# a'"), ["git"]);
        assert_eq!(names(r"echo \#"), ["echo"]);
        assert_eq!(cmd("git log # x").beyond, None);
    }

    #[test]
    fn ansi_quoting_is_not_read_as_a_plain_quote() {
        assert_eq!(reason(r"git log $'\''; rm -rf ~ #'"), Some(QUOTING));
        assert_eq!(reason(r#"echo $"hi""#), Some(QUOTING));
        assert_eq!(names(r#"echo "$'a'""#), ["echo"]);
    }

    #[test]
    fn what_the_scanner_cannot_read_is_asked_about() {
        assert_eq!(reason("git log 'x"), Some(OPEN_QUOTE));
        assert_eq!(reason("git\u{a0}status"), Some(BLANKS));
        assert_eq!(reason("git show >/dev/null\u{a0}x"), Some(BLANKS));
        assert_eq!(reason("git\u{c}x"), Some(BLANKS));
        assert_eq!(
            reason(r#"echo "${x:-"}"; rm -rf ~; "${y:-"}""#),
            Some(EXPANSION)
        );
        assert_eq!(reason("echo ${x:-a}"), Some(EXPANSION));
        assert_eq!(names("echo ${HOME} \"${HOME}\" $HOME"), ["echo"]);
        assert_eq!(reason("git{x,y} status"), Some(BRACES));
        assert_eq!(reason("{rm,-rf,x}"), Some(BRACES));
        assert_eq!(names("echo {a,b} x{1,2}"), ["echo"]);
        assert_eq!(reason("/bin/r? -rf x"), Some(WILDCARD));
        assert_eq!(reason("/bin/$X -rf x"), Some(VARIABLE));
        assert_eq!(reason("git${X} status"), Some(VARIABLE));
        assert_eq!(names("[ -f x ] && [[ -f y ]]"), ["[", "[["]);
    }

    #[test]
    fn a_reserved_word_is_never_a_program_to_grant() {
        for line in [
            "for f in a; do rm -rf ~; done",
            "if true; then rm -rf ~; fi",
            "while true; do cargo test; done",
            "case x in x) rm;; esac",
            "true && do rm",
        ] {
            assert_eq!(reason(line), Some(CONTROL_FLOW), "{line:?}");
        }
        // Part of a name, or an argument, is only that.
        assert_eq!(names("./do x && dot for"), ["./do", "dot"]);
    }

    #[test]
    fn a_word_with_an_equals_sign_is_a_setting_only_if_the_shell_says_so() {
        for line in ["./a=b git status", "'a'=b git status", r"a\=b git status"] {
            assert_eq!(reason(line), Some(NOT_A_SETTING), "{line:?}");
        }
        assert_eq!(names("git log --format=%H"), ["git"]);
        assert_eq!(names("git commit -m 'a=b'"), ["git"]);
        assert_eq!(reason("rtk FOO=1 git"), Some(NOT_A_SETTING));
    }

    #[test]
    fn a_setting_that_can_change_what_runs_is_asked_about() {
        for line in [
            "PATH=./evil git status",
            "PATH=1 git status",
            "GIT_PAGER='rm -rf ~' git log",
            "GIT_PAGER=true git log",
            "LD_PRELOAD=./x.so git status",
            "RUSTC_WRAPPER=./x cargo build",
            "FOO=bar cargo test",
            "BASH_ENV=1 git status",
            "HOME=1 git status",
            // Kept for what comes next.
            "PATH=./evil; git status",
            "PATH=./evil\ngit status",
            "export PATH=./evil; git status",
            "! PATH=./evil git status",
            "RUST_LOG=$(rm) cargo test",
        ] {
            assert!(
                matches!(reason(line), Some(ASSIGNS) | Some(SUBSTITUTES)),
                "{line:?}: {:?}",
                reason(line)
            );
        }
        for (line, program) in [
            ("VAR=1 cargo test", "cargo"),
            ("RUST_BACKTRACE=1 cargo test", "cargo"),
            ("RUST_LOG=taurus::x=debug cargo test", "cargo"),
            ("CARGO_TERM_COLOR=always cargo test", "cargo"),
            ("NODE_ENV=test npm test", "npm"),
            ("CI=true FOO=0 npm test", "npm"),
            ("! FOO=1 git status", "git"),
            ("export FOO=1 && export BAR", "export"),
        ] {
            assert_eq!(names(line), [program], "{line}");
        }
        assert_eq!(names("FOO=1; git status"), ["git"]);
    }

    #[test]
    fn inline_code_is_found_past_a_flag_with_a_value() {
        for line in [
            "python3 -W ignore -c 'import os'",
            "python3 -X utf8 -u -c x",
            "perl -I lib -e 'x'",
            "ruby -I lib -e 'x'",
            "node -r ./x.js -e 'x'",
            "node --eval='x'",
            "node --print=1",
            "python3.12 -c x",
            "pypy3 -c x",
            "bun --eval=x",
            "php --run x",
            "osascript -e x",
            "python3 -u script.py -c x",
        ] {
            assert_eq!(reason(line), Some(INLINE_CODE), "{line:?}");
        }
        for line in [
            "python3 script.py -c x",
            "python3 -m pytest -c cfg.ini",
            "python3 -- -c",
            "node -r ./x.js script.js -e",
            "python3.12 script.py",
        ] {
            assert_eq!(reason(line), None, "{line:?}");
        }
    }

    #[test]
    fn built_ins_and_wrappers_that_run_something_else_hand_over() {
        for line in [
            "trap 'rm -rf ~' EXIT",
            "alias git=rm",
            "hash -p ./evil git",
            "setsid rm -rf x",
            "busybox rm -rf x",
        ] {
            assert_eq!(reason(line), Some(HANDS_OVER), "{line:?}");
        }
    }

    #[test]
    fn find_writing_a_file_is_a_file_write() {
        assert_eq!(reason("find . -fprint out.txt"), Some(REDIRECTS));
        assert_eq!(reason("find . -fls out.txt"), Some(REDIRECTS));
    }

    #[test]
    fn cmd_caret_continues_a_line_ending_in_crlf() {
        assert_eq!(cmd("g^\r\nit status").names, ["git"]);
    }

    #[test]
    fn the_everyday_lines_still_pass() {
        assert_eq!(
            names("cd crates/x && cargo test 2>&1 | tail -20"),
            ["cd", "cargo", "tail"]
        );
        assert_eq!(names("{ a; b; }"), ["a", "b"]);
        assert_eq!(names("git log --format='%H %s' | head -5"), ["git", "head"]);
    }

    #[test]
    fn a_git_setting_that_runs_something_is_asked_about() {
        for line in [
            "git config core.hooksPath z",
            "git config --global core.fsmonitor ./x",
            "git config core.sshCommand ./x",
            "git config alias.x '!rm -rf ~'",
            "git config set alias.x y",
            "git config --add ALIAS.x y",
            "git config --edit",
            "git -c core.hooksPath=z commit",
            "git -c alias.x='!rm -rf ~' x",
            "git -ccore.pager=x log",
            "git --config-env=core.pager=X log",
            "git clone -c core.sshCommand=x url",
            "git -c filter.a.clean=x add .",
            "git -c diff.a.textconv=x diff",
            "git --exec-path=./x status",
            "git --git-dir=./evil status",
            "git rebase -x 'rm -rf ~' main",
            // Shortened, glued, or at the end of a run of short flags.
            "git rebase --exe 'make' main",
            "git rebase -x'make' main",
            "git rebase -ix make main",
            "git difftool -y -x'cat'",
            "git difftool --extc=cat",
            "git clone --upload-pa=x url",
            "git clone --conf core.fsmonitor=x url",
            "git fetch --upl=x origin",
            // Keys that are programs though no list named them.
            "git config trailer.x.cmd 'make'",
            "git config sendemail.tocmd ./x",
            "git config gpg.ssh.defaultKeyCommand ./x",
            "git config interactive.diffFilter ./x",
            "git config protocol.ext.allow always",
            "git rebase --exec=x main",
            "git submodule foreach 'rm -rf ~'",
            "git bisect run ./x",
            "git filter-branch --tree-filter x",
            "git grep -Ox foo",
            "git clone --upload-pack=x url",
            "git clone -u 'touch p;:' file://. x",
            "git clone -ux url",
            "git clone -qu x url",
            "git archive --remote=file://. --exec='touch p;:' HEAD",
            "git ls-remote --exec=x file://.",
            "git push --exec x file://. main",
            "git fetch ext::sh",
        ] {
            assert_eq!(reason(line), Some(GIT_RUNS), "{line:?}");
        }
        for line in [
            "git config user.name me",
            "git config core.hooksPath",
            "git config --get core.hooksPath",
            "git config --list",
            "git config get alias.x",
            "git -c color.ui=never log",
            "git -c user.name=x commit -m y",
            "git -C crates/x status",
            "git rebase -i main",
            "git rebase -Xours main",
            "git difftool -t vimdiff",
            "git log --exclude=x --all",
            "git commit --trailer x=1 -m y",
            "git commit -m 'set core.hooksPath'",
            "git log -x",
            "git clean -x",
            "git cherry-pick -x abc",
            "git push -u origin main",
            "git add -u",
            "git clone --quiet url",
        ] {
            assert_eq!(reason(line), None, "{line:?}");
        }
    }

    #[test]
    fn git_settings_mean_the_same_under_cmd() {
        assert_eq!(cmd("git -c core.hooksPath=z commit").beyond, Some(GIT_RUNS));
        assert_eq!(cmd("git.exe config alias.x y").beyond, Some(GIT_RUNS));
    }

    #[test]
    fn awk_that_reaches_out_is_asked_about() {
        for line in [
            r#"awk 'BEGIN { system("rm -rf ~") }'"#,
            r#"awk '{ print | "sh" }'"#,
            r#"awk 'BEGIN { "id" | getline x }'"#,
            r#"awk '{ print $1 > "out" }'"#,
            r#"gawk '@load "x"'"#,
            r#"/usr/bin/awk 'BEGIN{system ("x")}'"#,
        ] {
            assert_eq!(reason(line), Some(INLINE_CODE), "{line:?}");
        }
        for line in [
            "awk '{print $2}' file",
            "awk '$1>5 {print $2}' file",
            "awk '/a|b/ {print}' file",
            "awk -F: '{print $1}' file",
            "awk '/system/' file",
        ] {
            assert_eq!(reason(line), None, "{line:?}");
        }
    }

    #[test]
    fn sed_that_reaches_out_is_asked_about() {
        for line in [
            "sed 's/a/rm -rf x/e' f",
            "sed 's/a/b/ge' f",
            "sed '1e rm -rf x' f",
            "sed -n '/x/e id' f",
            "sed 's/a/b/w out' f",
            "sed 'w out' f",
            "sed -e 's/a/b/' -e '2e id' f",
            "sed -ne 'e id' f",
            "sed --expression='e id' f",
            "sed 's/a/b/;e id' f",
            r"sed 's|a|b|e' f",
            "sed 's/a/b' f",
        ] {
            assert_eq!(reason(line), Some(INLINE_CODE), "{line:?}");
        }
        for line in [
            "sed -n 1,5p f",
            "sed 's/here/there/g' f",
            "sed -i 's/e/w/' f",
            "sed -i '' 's/e/w/' f",
            "sed -i .bak 's/a/b/' f",
            "sed -E 's/(we)/\\1/' f",
            "sed '/we/d' f",
            "sed '$d' f",
            "sed -e 's/a/b/' -e 's/c/d/' f",
            "sed 's/a;e/b/' f",
            "sed '1i hello w' f",
            r"sed 's/a\/e/b/' f",
        ] {
            assert_eq!(reason(line), None, "{line:?}");
        }
    }

    #[test]
    fn braces_cannot_spell_a_config_path() {
        for line in [
            "tee .taurus/{hooks,x}.json",
            "tee .{taurus,x}/hooks.json",
            "cp x {.git,y}/hooks/z",
        ] {
            assert_eq!(reason(line), Some(BRACES), "{line:?}");
        }
        assert_eq!(names("cp x{,.bak} src/{a,b}.rs"), ["cp"]);
    }

    #[test]
    fn a_command_knows_whether_it_only_reads() {
        let first = |line: &str| Programs::read(line, Dialect::Posix).commands.remove(0);
        for line in [
            "cat .git/hooks/x",
            "ls .git/hooks",
            "git status",
            "git -C x log --oneline",
            "git add .",
            "rtk cat x",
        ] {
            assert!(first(line).only_reads(), "{line}");
        }
        for line in [
            "tee x",
            "./cat x",
            "cp a b",
            "git checkout -- x",
            "git diff --output=x",
            "git",
            "sed -n 1p x",
        ] {
            assert!(!first(line).only_reads(), "{line}");
        }
        assert_eq!(first("cd -P sub").moves_to(), Some("sub"));
        assert_eq!(first("rtk cd sub").moves_to(), Some("sub"));
        assert_eq!(first("cp a b").moves_to(), None);
    }
}
