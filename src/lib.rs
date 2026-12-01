//! Spell checking as jinx does it: `jinx-mode` underlines the misspelled words of the part
//! of a buffer that windows show, `jinx-correct` (`z =`) offers corrections for the nearest
//! one, `]s` and `[s` go to the next and previous. Decision 0030. A package over the
//! package API (decision 0039, the package `jinx`); it was `core/src/spell.rs`.
//!
//! - **The checker** is behind [`SpellChecker`], a service of the core
//!   ([`Ed::set_spell_checker`]): the app gives the system's (NSSpellChecker, through
//!   `edom_webview::spell`), tests a fake. Without one nothing is checked. Words are
//!   found here, the checker only judges them, a batch at a time.
//! - **Off the editor's thread.** [`Ed::poll_background`] finds the words of what the
//!   windows show; the words it has not judged before go to a thread of their own, and the
//!   underlines are drawn when the answer arrives. Judged words are remembered for the
//!   session, so scrolling back and typing cost no call. The commands that need an answer
//!   at once (`z =`, `]s`, `[s`) judge on the editor's thread, but at most
//!   [`JUDGE_NOW_MAX`] words a call, nearest first; the rest go to the thread and the
//!   command says to try again.
//! - **Which words**, as jinx's defaults: in code (`prog-mode`), only comments and strings;
//!   in Markdown, Typst and LaTeX, not code, links, math or commands; nowhere words with
//!   digits, words in capitals, URLs, e-mail addresses, or the word being typed. In code,
//!   camelCase words are checked part by part. The tree-sitter highlighting says what is a
//!   comment or a string.
//! - **Which buffers:** `global-jinx-mode` is on (the owner's `emacs-startup-hook`), and
//!   turns `jinx-mode` on in buffers of files that are not read-only and in `*scratch*`;
//!   `jinx-mode` (`SPC c t s`) toggles it in one buffer. The languages are `en_US`
//!   (the package's setting `jinx-languages`, a space apart; a word is right if any of them
//!   has it, as jinx has it).
//! - **Words accepted** for the session (`+word` at `jinx-correct`) or for good (`@word`):
//!   edom's own list, one word a line in a file with mode 0600
//!   (the package's setting `jinx-words-file`, [`Jinx::set_spell_words_file`]; the app's is
//!   in its Application Support directory). A word that would not read back (empty, with
//!   white space at its ends or a line break, or starting with `#`) is refused. The
//!   system's dictionary is never written.

mod functions;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_api::diagnostics::RangeSpec;
use edom_api::evil::{EvilState, EVIL_NORMAL_LAYER, EVIL_VISUAL_LAYER};
use edom_api::fs::FsErrorKind;
use edom_api::here;
use edom_api::job::Job;
use edom_api::package::{event, Manifest, NativePackage, SettingKind, SettingSpec};
use edom_api::syntax::{Face, Language, Span};
use edom_api::Command;
use edom_api::Mode;
use edom_api::{
    AfterPrompt, Buffer, BufferId, Candidate, Ed, Effect, Prompt, PromptAction, TxnSource, Value,
    WireError, BAD_INPUT, FILE_ERROR, GLOBAL_LAYER,
};

pub use edom_api::SpellChecker;

/// The owner of the underlines of misspelled words.
pub const SPELL_OWNER: &str = "jinx";
/// Their face (`jinx-misspelled`): a wavy underline in the theme's spell colour.
pub const SPELL_FACE: &str = "jinx-misspelled";
/// The owner's `jinx-languages`.
pub const DEFAULT_SPELL_LANGUAGE: &str = "en_US";
/// The largest word list read.
const MAX_WORDS_FILE: u64 = 4 << 20;
/// Session words this far (edits) from a misspelled word are offered as corrections
/// (`jinx-suggestion-distance`).
const SUGGESTION_DISTANCE: usize = 3;
/// The most words a command (`z =`, `]s`, `[s`) judges on the editor's thread in one call;
/// the rest are judged on the checker's thread, as the poll's are.
pub const JUDGE_NOW_MAX: usize = 2000;
/// Words judged in one call of the checker by a command.
const JUDGE_NOW_BATCH: usize = 250;
/// What a command says when its words are not all judged yet.
pub const STILL_CHECKING: &str = "Still checking spelling; try again";
/// The header of the words file.
const WORDS_HEADER: &str = "# edom: words the spell checker accepts (jinx-correct's @).\n";

/// Which of `words` every one of `languages` calls misspelled: a word is right if any
/// language has it (jinx's `jinx-languages`). Each language after the first is asked only
/// about the words still wrong.
fn misspelled_in(checker: &dyn SpellChecker, words: &[String], languages: &[String]) -> Vec<usize> {
    let mut wrong: Vec<usize> = (0..words.len()).collect();
    for language in languages {
        if wrong.is_empty() {
            break;
        }
        let asked: Vec<String> = wrong.iter().map(|&i| words[i].clone()).collect();
        wrong = checker
            .misspelled(&asked, language)
            .into_iter()
            .filter_map(|k| wrong.get(k).copied())
            .collect();
    }
    wrong
}

/// The words of the words file `path`: a missing file has none (spec/packages/jinx.md#R21).
fn read_words(ed: &Ed<'_>, path: &Path) -> Result<BTreeSet<String>, WireError> {
    match ed.files().read(path, MAX_WORDS_FILE) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::trim)
            .filter(|w| !w.is_empty() && !w.starts_with('#'))
            .map(str::to_owned)
            .collect()),
        Err(e) if e.kind == FsErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(WireError::new(
            FILE_ERROR,
            format!("Cannot read {}: {}", path.display(), e.message),
        )),
    }
}

/// Whether `word` can be a personal word: the words file gives it back as it was written.
fn writable_word(word: &str) -> bool {
    !word.is_empty()
        && word.trim() == word
        && !word.starts_with('#')
        && !word.contains(['\n', '\r'])
}

/// How far a command's judging got ([`JinxInternal::spell_first_misspelled`]).
pub(crate) enum Judged {
    /// The first `n` misspelled words in order, or all of them when there are fewer (then
    /// every word was judged).
    Found(Vec<Word>),
    /// The budget ran out first; the rest are being judged on the checker's thread.
    Pending,
}

/// A word of a buffer: characters `start..end`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
}

/// What the checker's job said of `answer.words`, on the editor's thread.
fn spell_answered(ed: &mut Ed, answer: Answer) {
    spell_mut(ed).asking = false;
    if answer.language != spell_languages(ed).join(" ") {
        return;
    }
    // The checker panicked: nothing judged, asked again at a later poll (R35).
    let Some(bad) = answer.bad else {
        return;
    };
    let bad: HashSet<usize> = bad.into_iter().collect();
    for (i, word) in answer.words.into_iter().enumerate() {
        spell_mut(ed).known.insert(word, !bad.contains(&i));
    }
    let state = spell_mut(ed);
    state.shown.clear();
    state.answered = true;
}

/// What a job of the checker answered.
struct Answer {
    /// The languages asked, a space apart.
    language: String,
    words: Vec<String>,
    /// Which of `words` are misspelled; `None` when the checker panicked, so nothing was
    /// judged (spec/packages/jinx.md#R35).
    bad: Option<Vec<usize>>,
}

/// What was last underlined in a buffer: its revision, the lines, the word left alone.
type Shown = (u64, usize, usize, Option<usize>);

pub(crate) struct SpellState {
    /// The checker's serial ([`Ed::spell_checker_serial`]) what is known came from.
    serial: u64,
    /// `global-jinx-mode`.
    global: bool,
    /// `jinx-mode` turned on or off in a buffer by hand.
    explicit: HashMap<BufferId, bool>,
    /// The words accepted for good, read from the file the setting `words-file` names.
    personal: BTreeSet<String>,
    /// The words file last read whole (or found missing): the only one `@` may write over
    /// without reading it first (spec/packages/jinx.md#R31).
    read_from: Option<PathBuf>,
    /// The words accepted for the session.
    session: BTreeSet<String>,
    /// What the checker said of each word it was asked about: whether it is right.
    known: HashMap<String, bool>,
    shown: HashMap<BufferId, Shown>,
    /// The words of the lines last shown.
    lines: LineWords,
    /// A thread is judging words.
    asking: bool,
    /// An answer was taken since the last poll: the lines are drawn again.
    answered: bool,
}

impl Default for SpellState {
    fn default() -> SpellState {
        SpellState {
            serial: 0,
            global: true,
            explicit: HashMap::new(),
            personal: BTreeSet::new(),
            read_from: None,
            session: BTreeSet::new(),
            known: HashMap::new(),
            shown: HashMap::new(),
            lines: LineWords::default(),
            asking: false,
            answered: false,
        }
    }
}

// ----- finding words ----------------------------------------------------------------------------

/// How a language's text is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    /// No highlighting: all of it.
    Plain,
    /// Markup (Markdown, Typst, LaTeX): all but code, links, math and commands.
    Prose,
    /// Code: only comments and strings, camelCase words part by part.
    Code,
}

fn kind(language: Option<Language>) -> Kind {
    match language {
        None => Kind::Plain,
        Some(Language::Markdown | Language::Typst | Language::Latex) => Kind::Prose,
        Some(_) => Kind::Code,
    }
}

/// Whether text of `face` (`None`: plain) is checked in text of `kind`.
fn checked_face(kind: Kind, face: Option<Face>) -> bool {
    match kind {
        Kind::Plain => true,
        Kind::Prose => matches!(
            face,
            None | Some(Face::Heading | Face::Comment | Face::Emphasis | Face::Strong)
        ),
        Kind::Code => matches!(face, Some(Face::Comment | Face::String | Face::Docstring)),
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '\'' || c == '’'
}

/// `word` in parts where its case changes (`camelCase`: `camel`, `Case`; `HTTPServer`:
/// `HTTP`, `Server`), as character offsets into it.
fn camel_parts(word: &[char]) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..word.len() {
        let (a, b) = (word[i - 1], word[i]);
        let next_lower = word.get(i + 1).is_some_and(|c| c.is_lowercase());
        if (a.is_lowercase() && b.is_uppercase())
            || (a.is_uppercase() && b.is_uppercase() && next_lower)
        {
            parts.push((start, i));
            start = i;
        }
    }
    parts.push((start, word.len()));
    parts
}

/// Whether a word is left alone whatever it is: it has a digit, or is all capitals
/// (`jinx-exclude-regexps`).
fn excluded(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_digit())
        || (word
            .chars()
            .all(|c| c.is_uppercase() || c == '\'' || c == '’')
            && word.chars().any(char::is_uppercase))
}

/// A word of a line: characters `start..end` of the line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LineWord {
    start: usize,
    end: usize,
    text: String,
}

/// The words of lines, found once for each line text, kind and highlighting (EN-0013): a
/// key or a scroll changes a line or two of what the windows show, and the rest are
/// looked up. The key is the whole line and its spans, compared in full, so an entry is
/// right for any line equal to it. Cleared when it holds [`LineWords::CAP`] lines.
#[derive(Default)]
pub(crate) struct LineWords {
    lines: HashMap<(Kind, String, Vec<Span>), Vec<LineWord>>,
    /// Lines found, not looked up, since the cache was made (for tests).
    found: u64,
}

impl LineWords {
    const CAP: usize = 4096;

    fn words(&mut self, text: &str, kind: Kind, spans: &[Span]) -> &[LineWord] {
        let key = (kind, text.to_owned(), spans.to_vec());
        if !self.lines.contains_key(&key) {
            if self.lines.len() >= Self::CAP {
                self.lines.clear();
            }
            self.found += 1;
            let words = words_of_line(text, kind, spans);
            self.lines.insert(key.clone(), words);
        }
        &self.lines[&key]
    }
}

/// The words of line `line` of `buf` into `out`, in characters of the buffer, leaving out
/// the one `skip_at` is at the end of; from `cache` when it has the line.
#[allow(clippy::too_many_arguments)]
fn line_words(
    buf: &Buffer,
    line: usize,
    kind: Kind,
    spans: &[Span],
    skip_at: Option<usize>,
    cache: Option<&mut LineWords>,
    out: &mut Vec<Word>,
) {
    let start = buf.line_start(line);
    let end = buf.line_end(line);
    let Ok(text) = buf.substring(start, end) else {
        return;
    };
    let fresh;
    let words: &[LineWord] = match cache {
        Some(cache) => cache.words(&text, kind, spans),
        None => {
            fresh = words_of_line(&text, kind, spans);
            &fresh
        }
    };
    for word in words {
        let (from, to) = (start + word.start, start + word.end);
        if skip_at.is_some_and(|at| from < at && at <= to) {
            continue;
        }
        out.push(Word {
            start: from,
            end: to,
            text: word.text.clone(),
        });
    }
}

/// The words of one line's `text` to check, in characters of the line.
fn words_of_line(text: &str, kind: Kind, spans: &[Span]) -> Vec<LineWord> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let face_at = |byte: usize| {
        spans
            .iter()
            .rev()
            .find(|s| s.start <= byte && byte < s.end)
            .map(|s| s.face)
    };
    let mut i = 0;
    while i < chars.len() {
        // A token is a run without blanks: a URL or an address is left out whole.
        if chars[i].1.is_whitespace() {
            i += 1;
            continue;
        }
        let token_start = i;
        while i < chars.len() && !chars[i].1.is_whitespace() {
            i += 1;
        }
        let token: String = chars[token_start..i].iter().map(|(_, c)| c).collect();
        let address = token
            .split_once('@')
            .is_some_and(|(user, host)| !user.is_empty() && host.contains('.'));
        if token.contains("://") || address {
            continue;
        }
        let mut j = token_start;
        while j < i {
            if !is_word_char(chars[j].1) {
                j += 1;
                continue;
            }
            let mut k = j;
            while k < i && is_word_char(chars[k].1) {
                k += 1;
            }
            // Apostrophes around a word are quotes.
            let (mut a, mut b) = (j, k);
            while a < b && matches!(chars[a].1, '\'' | '’') {
                a += 1;
            }
            while b > a && matches!(chars[b - 1].1, '\'' | '’') {
                b -= 1;
            }
            j = k;
            if a == b {
                continue;
            }
            let word: Vec<char> = chars[a..b].iter().map(|(_, c)| *c).collect();
            let parts = match kind {
                Kind::Code => camel_parts(&word),
                _ => vec![(0, word.len())],
            };
            for (p, q) in parts {
                let text: String = word[p..q].iter().collect();
                if excluded(&text)
                    || !text.chars().any(char::is_alphabetic)
                    || !checked_face(kind, face_at(chars[a + p].0))
                {
                    continue;
                }
                out.push(LineWord {
                    start: a + p,
                    end: a + q,
                    text,
                });
            }
        }
    }
    out
}

/// The longest line whose words are checked, in characters: the long-line bound of
/// `spec/engine/rendering.md` R84 (`LONG_ROWS`), past which no part reads a line whole.
const LONG_LINE: usize = 4096;

/// The words of `lines` of `buf` to check; `None` while code has no highlighting yet.
pub(crate) fn words_in(
    buf: &Buffer,
    lines: std::ops::Range<usize>,
    skip_at: Option<usize>,
    mut cache: Option<&mut LineWords>,
) -> Option<Vec<Word>> {
    let kind = kind(buf.language());
    let lines = lines.start.min(buf.len_lines())..lines.end.min(buf.len_lines());
    let spans = match (kind, buf.syntax()) {
        (Kind::Plain, _) | (Kind::Prose, None) => vec![Vec::new(); lines.len()],
        (_, Some(syntax)) if syntax.tree().is_some() => {
            syntax.highlight_lines(buf.rope(), lines.clone())
        }
        // Not parsed yet: what is code is not known.
        (_, Some(_)) | (Kind::Code, None) => return None,
    };
    let markdown = buf.language() == Some(Language::Markdown);
    let mut out = Vec::new();
    for (line, mut spans) in lines.zip(spans) {
        // A long line's words are not looked for, and its text is neither copied nor
        // hashed: a 4 MB line shown would cost that much at every look
        // (spec/engine/rendering.md#R84).
        if buf.line_end(line).saturating_sub(buf.line_start(line)) > LONG_LINE {
            continue;
        }
        if markdown {
            // Inline code: the highlighting has no inline grammar (no injections).
            spans.extend(code_spans(buf, line));
        }
        line_words(
            buf,
            line,
            kind,
            &spans,
            skip_at,
            cache.as_deref_mut(),
            &mut out,
        );
    }
    Some(out)
}

/// Markdown's code spans on line `line` (`` `code` ``, bytes of the line), as spans of
/// strings.
fn code_spans(buf: &Buffer, line: usize) -> Vec<Span> {
    let Ok(text) = buf.substring(buf.line_start(line), buf.line_end(line)) else {
        return Vec::new();
    };
    let ticks: Vec<usize> = text.match_indices('`').map(|(i, _)| i).collect();
    ticks
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[open, close]| Span {
            start: open,
            end: close + 1,
            face: Face::String,
        })
        .collect()
}

/// Levenshtein's distance between two words, in characters.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut last = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (last + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            last = here;
        }
    }
    row[b.len()]
}

// ----- the editor's side -----------------------------------------------------------------------

impl SpellState {
    /// Whether `word` is accepted by the lists: as it is, or capitalised when its lower
    /// case is listed (`Hello` for `hello`).
    fn listed(&self, word: &str) -> bool {
        // The lists hold words in NFC: a word in the text decomposed (NFD) is the same
        // word (R41).
        let word = &*edom_api::nfc(word);
        let lists = |w: &str| self.personal.contains(w) || self.session.contains(w);
        if lists(word) {
            return true;
        }
        let mut chars = word.chars();
        let capitalised = chars.next().is_some_and(char::is_uppercase)
            && chars.clone().all(char::is_lowercase)
            && chars.next().is_some();
        capitalised && lists(&word.to_lowercase())
    }

    /// What is known of `word`: right, wrong, or not asked yet.
    fn verdict(&self, word: &str) -> Option<bool> {
        if self.listed(word) {
            return Some(true);
        }
        self.known.get(word).copied()
    }
}

/// What the package adds to the editor: jinx-mode, its words and corrections.
pub trait Jinx {
    /// The language words are checked in (`jinx-languages`).
    fn spell_language(&self) -> String;
    /// Check words in `language`: the package's setting `jinx-languages`.
    fn set_spell_language(&mut self, language: &str);
    /// Keep the words accepted for good in `file`, and read what it has: the package's
    /// setting `words-file`. Created (mode 0600) when a word is first added.
    fn set_spell_words_file(&mut self, file: Option<PathBuf>) -> Result<(), WireError>;
    /// The words accepted for good.
    fn spell_personal_words(&self) -> Vec<String>;
    /// Accept `word` for good: into the word list and its file.
    fn spell_add_personal(&mut self, word: &str) -> Result<(), WireError>;
    /// Accept `word` until edom quits.
    fn spell_add_session(&mut self, word: &str);
    /// Whether `jinx-mode` is on in `buffer`.
    fn jinx_mode(&self, buffer: BufferId) -> bool;
    /// Turn `jinx-mode` on or off in `buffer`.
    fn set_jinx_mode(&mut self, buffer: BufferId, on: bool);
    /// Whether no thread of the checker is judging words.
    fn spell_poll_idle(&self) -> bool;
    /// `global-jinx-mode`.
    fn global_jinx_mode(&self) -> bool;
    fn set_global_jinx_mode(&mut self, on: bool);
    /// Take what the checker's threads answered and underline what the windows show.
    /// Returns whether an underline may have changed.
    fn spell_poll(&mut self) -> bool;
    /// `jinx-correct`: the misspelled word at point, else the nearest one shown, and a
    /// prompt of corrections: the checker's, words of the session that are close, `@word`
    /// to accept it for good, `+word` for the session, and the word itself to leave it.
    fn jinx_correct(&mut self, buffer: BufferId) -> Result<(), WireError>;
    /// `jinx-next` (`]s`) and `jinx-previous` (`[s`): to the start of the `n`th misspelled
    /// word after or before point, in all of the buffer, coming round at its end.
    fn jinx_next(&mut self, buffer: BufferId, n: i64) -> Result<(), WireError>;
}

impl Jinx for Ed<'_> {
    fn spell_language(&self) -> String {
        // jinx's `jinx-languages` names languages a space apart; the system's checker
        // checks in one, the first (decision 0133).
        self.setting::<String>("edom-jinx-languages")
            .and_then(|l| l.split_whitespace().next().map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_SPELL_LANGUAGE.to_owned())
    }

    fn set_spell_language(&mut self, language: &str) {
        let _ = self.set_setting(
            &format!("{PACKAGE}-languages"),
            Value::Str(language.to_owned()),
        );
    }

    fn set_spell_words_file(&mut self, file: Option<PathBuf>) -> Result<(), WireError> {
        let value = match file {
            Some(path) => Value::Str(path.to_string_lossy().into_owned()),
            None => Value::nil(),
        };
        self.set_setting(&format!("{PACKAGE}-words-file"), value)
    }

    fn spell_personal_words(&self) -> Vec<String> {
        spell_ref(self).personal.iter().cloned().collect()
    }

    fn spell_add_personal(&mut self, word: &str) -> Result<(), WireError> {
        if !writable_word(word) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("“{word}” cannot be a personal word"),
            ));
        }
        // Right from now, for the session at least, whatever the write does (R34).
        // One spelling of it in NFC, whichever form was typed (R41).
        spell_mut(self)
            .personal
            .insert(edom_api::nfc(word).into_owned());
        spell_redraw(self);
        let Some(path) = spell_words_file(self) else {
            return Ok(());
        };
        // The file is read again now, every time, and its words kept: another writer (a
        // hand edit, another tool, another edom) may have added some since it was last
        // read (R38). One that cannot be read is left as it is (R31): its words would be
        // lost.
        match read_words(self, &path) {
            Ok(words) => {
                let state = spell_mut(self);
                state
                    .personal
                    .extend(words.into_iter().map(|w| edom_api::nfc(&w).into_owned()));
                state.read_from = Some(path.clone());
            }
            Err(_) => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!(
                        "Cannot write {}: it could not be read, so it is left as it is",
                        path.display()
                    ),
                ))
            }
        }
        let mut text = String::from(WORDS_HEADER);
        for w in &spell_ref(self).personal {
            text.push_str(w);
            text.push('\n');
        }
        // What could not be read back is not written (R33).
        if text.len() as u64 > MAX_WORDS_FILE {
            return Err(WireError::new(
                FILE_ERROR,
                format!(
                    "Cannot write {}: the word list would be over 4 MiB",
                    path.display()
                ),
            ));
        }
        if let Some(dir) = path.parent() {
            let _ = self.files().create_dir_all(dir);
        }
        // Atomic: a new file renamed over the old (through a link, to its target).
        self.files()
            .write_private(&path, text.as_bytes())
            .map_err(|e| {
                WireError::new(
                    FILE_ERROR,
                    format!("Cannot write {}: {}", path.display(), e.message),
                )
            })
    }

    fn spell_add_session(&mut self, word: &str) {
        spell_mut(self)
            .session
            .insert(edom_api::nfc(word).into_owned());
        spell_redraw(self);
    }

    fn jinx_mode(&self, buffer: BufferId) -> bool {
        if let Some(on) = spell_ref(self).explicit.get(&buffer) {
            return *on;
        }
        spell_ref(self).global && jinx_by_default(self, buffer)
    }

    fn set_jinx_mode(&mut self, buffer: BufferId, on: bool) {
        spell_mut(self).explicit.insert(buffer, on);
        if !on {
            self.clear_ranges(buffer, SPELL_OWNER);
        }
        spell_mut(self).shown.remove(&buffer);
    }

    fn spell_poll_idle(&self) -> bool {
        !spell_ref(self).asking
    }

    fn global_jinx_mode(&self) -> bool {
        spell_ref(self).global
    }

    fn set_global_jinx_mode(&mut self, on: bool) {
        spell_mut(self).global = on;
        spell_mut(self).explicit.clear();
        for buffer in self.buffers() {
            if !self.jinx_mode(buffer) {
                self.clear_ranges(buffer, SPELL_OWNER);
            }
        }
        spell_mut(self).shown.clear();
    }

    fn spell_poll(&mut self) -> bool {
        spell_sync_checker(self);
        let mut changed = std::mem::take(&mut spell_mut(self).answered);
        if self.spell_checker().is_none() {
            return changed;
        }
        let mut visible: Vec<(BufferId, (usize, usize))> =
            spell_visible(self).into_iter().collect();
        visible.sort_unstable();
        // Taken while the buffers are borrowed, and put back after.
        let mut lines = std::mem::take(&mut spell_mut(self).lines);
        for (buffer, (first, last)) in visible {
            let skip_at = spell_skip_at(self, buffer);
            let Some(buf) = self.buffer(buffer) else {
                continue;
            };
            // A secret being typed is nobody's to read, the checker's neither (R40).
            if buf.is_concealed() {
                continue;
            }
            let key = (buf.rev(), first, last, skip_at);
            if spell_ref(self).shown.get(&buffer) == Some(&key) {
                continue;
            }
            let words = words_in(buf, first..last, skip_at, Some(&mut lines));
            let Some(words) = words else {
                continue;
            };
            let unknown: BTreeSet<String> = words
                .iter()
                .filter(|w| spell_ref(self).verdict(&w.text).is_none())
                .map(|w| w.text.clone())
                .collect();
            spell_draw(self, buffer, &words);
            changed = true;
            if unknown.is_empty() {
                spell_mut(self).shown.insert(buffer, key);
            } else {
                // Drawn again when the answer comes.
                spell_ask(self, unknown.into_iter().collect());
            }
        }
        spell_mut(self).lines = lines;
        changed
    }

    fn jinx_correct(&mut self, buffer: BufferId) -> Result<(), WireError> {
        spell_require_checker(self)?;
        let lines = self
            .windows()
            .into_iter()
            .find(|w| self.window_buffer(*w) == Some(buffer))
            .and_then(|w| {
                let top = self.window_top_line(w)?;
                let rows = self.window_size(w).map_or(50, |(rows, _)| rows);
                Some(top..top + rows + 1)
            })
            .unwrap_or(0..usize::MAX);
        let buf = self.buf(buffer)?;
        // Not a secret being typed: its words would go to the checker (R40).
        if buf.is_concealed() {
            return Err(WireError::new(
                BAD_INPUT,
                "Spelling is not checked in a secret",
            ));
        }
        let point = buf.point();
        let mut words = words_in(buf, lines, None, None).unwrap_or_default();
        // Nearest first: the word point is in, then by distance, then by position.
        words.sort_by_key(|w| {
            if w.start <= point && point <= w.end {
                0
            } else {
                point.abs_diff(w.start).min(point.abs_diff(w.end)) + 1
            }
        });
        let bad = match spell_first_misspelled(self, &words, 1) {
            Judged::Found(bad) => bad,
            Judged::Pending => {
                self.set_message(STILL_CHECKING);
                return Ok(());
            }
        };
        let Some(word) = bad.into_iter().next() else {
            self.set_message("No misspelled word in visible text");
            return Ok(());
        };
        let checker = self.spell_checker().expect("checked above");
        let mut seen: HashSet<String> = HashSet::new();
        let mut candidates = Vec::new();
        for language in spell_languages(self) {
            for s in checker.suggestions(&word.text, &language) {
                if seen.insert(s.clone()) {
                    candidates.push(Candidate::new(s));
                }
            }
        }
        let mut close: Vec<(usize, &String)> = spell_ref(self)
            .session
            .iter()
            .chain(spell_ref(self).personal.iter())
            .map(|w| (distance(&word.text, w), w))
            .filter(|(d, _)| *d <= SUGGESTION_DISTANCE)
            .collect();
        close.sort();
        for (_, w) in close {
            if seen.insert(w.clone()) {
                candidates.push(Candidate::annotated(w.clone(), "session"));
            }
        }
        let lower = word.text.to_lowercase();
        let mut forms = vec![word.text.clone()];
        if lower != word.text {
            forms.push(lower);
        }
        for form in &forms {
            candidates.push(Candidate::annotated(
                format!("@{form}"),
                "accept and save: personal",
            ));
        }
        for form in &forms {
            candidates.push(Candidate::annotated(format!("+{form}"), "accept: session"));
        }
        candidates.push(Candidate::annotated(word.text.clone(), "skip"));
        let prompt = format!("Correct ‘{}’: ", word.text);
        let action = PromptAction::Call(Arc::new(move |ed: &mut Ed, choice: &str| {
            jinx_correct_with(ed, buffer, &word, choice)?;
            Ok(AfterPrompt::Done)
        }));
        // The checker's suggestions, likeliest first.
        self.prompt(
            Prompt::new(prompt, action)
                .candidates(candidates)
                .keep_order(),
        )
    }

    fn jinx_next(&mut self, buffer: BufferId, n: i64) -> Result<(), WireError> {
        spell_require_checker(self)?;
        let buf = self.buf(buffer)?;
        // Not a secret being typed: its words would go to the checker (R40).
        if buf.is_concealed() {
            return Err(WireError::new(
                BAD_INPUT,
                "Spelling is not checked in a secret",
            ));
        }
        let point = buf.point();
        let words = words_in(buf, 0..usize::MAX, None, None).unwrap_or_default();
        // The words in the order they are come to: after point (before it, going back),
        // then round from the other end.
        let ordered: Vec<Word> = if n > 0 {
            let (before, after): (Vec<Word>, Vec<Word>) =
                words.into_iter().partition(|w| w.start <= point);
            after.into_iter().chain(before).collect()
        } else {
            let (before, after): (Vec<Word>, Vec<Word>) =
                words.into_iter().partition(|w| w.start < point);
            before
                .into_iter()
                .rev()
                .chain(after.into_iter().rev())
                .collect()
        };
        let count = usize::try_from(n.unsigned_abs())
            .unwrap_or(usize::MAX)
            .max(1);
        let bad = match spell_first_misspelled(self, &ordered, count) {
            Judged::Found(bad) => bad,
            Judged::Pending => {
                self.set_message(STILL_CHECKING);
                return Ok(());
            }
        };
        if bad.is_empty() {
            self.set_message(format!(
                "No misspelled word in buffer ‘{}’",
                self.buffer_name(buffer).unwrap_or("")
            ));
            return Ok(());
        }
        // Fewer than `count`: these are all of them, so it comes round again.
        let start = bad[(count - 1) % bad.len()].start;
        self.set_point(buffer, start)
    }
}

/// evil's spelling keys: `z =` (evil's `ispell-word`, here jinx-correct), and `]s` and `[s`.
/// Called when evil defines its layers.
fn bind_evil(ed: &mut Ed) {
    for (layer, key, command) in [
        (EVIL_NORMAL_LAYER, "z =", "jinx-correct"),
        (EVIL_NORMAL_LAYER, "] s", "jinx-next"),
        (EVIL_VISUAL_LAYER, "] s", "jinx-next"),
        (EVIL_NORMAL_LAYER, "[ s", "jinx-previous"),
        (EVIL_VISUAL_LAYER, "[ s", "jinx-previous"),
    ] {
        let _ = ed.keys(layer, &[(key, command)]);
    }
}

/// The package's name: its settings are kept under it.
pub const PACKAGE: &str = "edom-jinx";

/// The package (decision 0039): registered by every session through `edom-packages`.
pub fn package() -> NativePackage {
    NativePackage {
        manifest: || {
            let mut m = Manifest::new(
                PACKAGE,
                env!("CARGO_PKG_VERSION"),
                "Spell checking as jinx does it, with the system's checker",
            );
            // The personal word list: the one the owner names, else edom's own directory's.
            m = m.power(edom_api::package::Power::file_setting(
                "edom-jinx-words-file",
                edom_api::package::Access::Write,
            ));
            m = m.power(edom_api::package::Power::data_dir(
                edom_api::package::Access::Write,
            ));
            // Named edom-jinx since decision 0182; the old name works for one version.
            m.formerly = Some("jinx");
            m.provides = vec![edom_api::package::Feature::new("jinx")
                .settings(&[("jinx-languages", "edom-jinx-languages")])];
            m.settings = vec![
                SettingSpec::new(
                    "languages",
                    SettingKind::Str,
                    Value::Str(DEFAULT_SPELL_LANGUAGE.to_owned()),
                    "The languages words are checked in, a space apart, as jinx's \
                     jinx-languages: en_US, de_DE, ... A word is right if any of them has \
                     it; corrections come from each, in order.",
                ),
                SettingSpec::new(
                    "words-file",
                    SettingKind::Path,
                    Value::nil(),
                    "The file of words accepted for good (jinx-correct's @word), one a line. \
                     Unset, `spell-words` in the session's directory (the app's \
                     ~/Library/Application Support/edom), or, in a session that keeps \
                     nothing, for the session only.",
                ),
            ];
            m
        },
        enable,
        // The underlines go with the package.
        disable: Some(|ed| {
            for buffer in ed.buffers() {
                ed.clear_ranges(buffer, SPELL_OWNER);
            }
        }),
        on_set: Some(|ed, key| match key {
            "languages" => {
                spell_language_changed(ed);
                Ok(())
            }
            "words-file" => spell_read_words(ed),
            _ => Ok(()),
        }),
    }
}

/// The commands, the poll that underlines what the windows show, and evil's keys.
fn enable(ed: &mut Ed) -> Result<(), WireError> {
    use Effect::{Local, Reversible};
    ed.define_face(
        edom_api::FaceSpec::new(SPELL_FACE, "A misspelled word, as jinx-mode underlines it.")
            .underline(
                edom_api::Underline::Wave,
                edom_api::FaceColor::theme("spell"),
            ),
    )?;
    ed.define_mode(
        Mode::new(
            "jinx-mode",
            "Toggle jinx-mode in the current buffer: underline the misspelled words of what the \
             windows show (in code, of comments and strings). With a positive prefix argument \
             turn it on, with zero or a negative one off.",
            here!(),
        )
        .buffer_state(
            |ed, buffer| ed.jinx_mode(buffer),
            |ed, buffer, on| {
                ed.set_jinx_mode(buffer, on);
                Ok(())
            },
        )
        .globalized(
            "Toggle global-jinx-mode: jinx-mode in every buffer of a file that is not \
             read-only, and in *scratch*. On by default, as the owner's init has it.",
            |ed| ed.global_jinx_mode(),
            |ed, on| {
                ed.set_global_jinx_mode(on);
                Ok(())
            },
        )
        .lighter(" Jinx")
        .message(|ed, _, on| {
            let mut message = format!(
                "Jinx mode {} in current buffer",
                if on { "enabled" } else { "disabled" }
            );
            if on && ed.spell_checker().is_none() {
                message.push_str(" (no spell checker)");
            }
            message
        }),
    )?;
    ed.define_command(
        Command::new(
            "jinx-correct",
            Reversible,
            "Correct the misspelled word at point, or else the nearest one in the window: pick \
             a correction, type one, or accept the word with @word (for good: edom's word list) \
             or +word (for this session). The word itself leaves it as it is.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-$")])
        .run(|ed, inv| ed.jinx_correct(inv.buffer)),
    );
    for (name, sign, doc) in [
        (
            "jinx-next",
            1,
            "Go to the start of the next misspelled word (with a count, the count'th), round \
             to the first at the end of the buffer.",
        ),
        (
            "jinx-previous",
            -1,
            "Go to the start of the previous misspelled word (with a count, the count'th), \
             round to the last at the start of the buffer.",
        ),
    ] {
        ed.define_command(Command::new(name, Local, doc, here!()).run(move |ed, inv| {
            ed.jinx_next(inv.buffer, sign * inv.prefix_arg.unwrap_or(1).max(1))
        }));
    }
    ed.define_command(
        Command::new(
            "jinx-languages",
            Local,
            "Read the language words are checked in (en_US, de_DE, ...), with the spell \
             checker's languages as candidates. With an argument (from Lisp), that language.",
            here!(),
        )
        .run(|ed, inv| {
            if let Some(Value::Str(language)) = inv.args.first() {
                ed.set_spell_language(language);
                return Ok(());
            }
            let languages = ed
                .spell_checker()
                .map(|c| c.languages())
                .unwrap_or_default();
            let action = PromptAction::Call(Arc::new(|ed: &mut Ed, language: &str| {
                if !language.trim().is_empty() {
                    ed.set_spell_language(language.trim());
                }
                Ok(AfterPrompt::Done)
            }));
            let prompt = format!("Jinx languages ({}): ", ed.spell_language());
            ed.prompt(
                Prompt::new(prompt, action)
                    .candidates(languages.into_iter().map(Candidate::new).collect())
                    .sorted_by_use("spell-languages"),
            )
        }),
    );

    // What the checker said, and the underlines of what the windows show.
    ed.add_hook::<event::BackgroundPoll>(|ed| ed.spell_poll())?;
    bind_evil(ed);
    ed.add_hook::<event::KillBuffer>(spell_forget)?;
    // The session's word list, read now; a file the setting names is read when it is
    // handed over (on_set), after this.
    if ed
        .setting::<String>("edom-jinx-words-file")
        .is_none_or(|f| f.trim().is_empty())
    {
        if let Err(error) = spell_read_words(ed) {
            ed.set_message(error.message);
        }
    }
    functions::define(ed)
}

pub(crate) fn spell_forget(ed: &mut Ed, buffer: BufferId) {
    spell_mut(ed).explicit.remove(&buffer);
    spell_mut(ed).shown.remove(&buffer);
}

/// Forget what an earlier checker said when another was given.
pub(crate) fn spell_sync_checker(ed: &mut Ed) {
    let serial = ed.spell_checker_serial();
    if spell_ref(ed).serial != serial {
        let state = spell_mut(ed);
        state.serial = serial;
        state.known.clear();
        state.shown.clear();
    }
}

/// What the checker said is for the old language: ask again.
pub(crate) fn spell_language_changed(ed: &mut Ed) {
    spell_mut(ed).known.clear();
    spell_redraw(ed);
}

/// The file the setting `words-file` names, `~/` expanded; unset, `spell-words` in the
/// session's directory (decision 0151).
pub(crate) fn spell_words_file(ed: &Ed) -> Option<PathBuf> {
    match ed
        .setting::<String>("edom-jinx-words-file")
        .filter(|f| !f.trim().is_empty())
    {
        Some(file) => Some(ed.expand_path(&file, Path::new("/"))),
        None => ed.user_data_dir().map(|dir| dir.join("spell-words")),
    }
}

pub(crate) fn spell_read_words(ed: &mut Ed) -> Result<(), WireError> {
    let file = spell_words_file(ed);
    // Read whole before anything is replaced: a file that cannot be read leaves the
    // words as they were (R31, R32).
    // Whatever was read before is read again before the next `@` writes.
    let words = match &file {
        Some(path) => match read_words(ed, path) {
            Ok(words) => words,
            Err(error) => {
                spell_mut(ed).read_from = None;
                return Err(error);
            }
        },
        None => BTreeSet::new(),
    };
    let state = spell_mut(ed);
    state.personal = words
        .into_iter()
        .map(|w| edom_api::nfc(&w).into_owned())
        .collect();
    state.read_from = file;
    spell_redraw(ed);
    Ok(())
}

/// Where `global-jinx-mode` turns it on: buffers of files that are not read-only, and
/// `*scratch*` (the text, programming and configuration modes).
pub(crate) fn jinx_by_default(ed: &Ed, buffer: BufferId) -> bool {
    let Some(buf) = ed.buffer(buffer) else {
        return false;
    };
    !buf.is_read_only()
        && !ed.is_terminal(buffer)
        && !ed.is_web_page(buffer)
        && !ed.is_rendered(buffer)
        && (ed.buffer_file(buffer).is_some() || ed.buffer_name(buffer) == Some("*scratch*"))
}

/// Check everything shown again at the next poll.
pub(crate) fn spell_redraw(ed: &mut Ed) {
    spell_mut(ed).shown.clear();
}

/// The lines each buffer in jinx-mode shows in a window of the current workspace: from
/// the top line to the window's end line (wrapped rows counted), and one more.
pub(crate) fn spell_visible(ed: &Ed) -> HashMap<BufferId, (usize, usize)> {
    let mut out: HashMap<BufferId, (usize, usize)> = HashMap::new();
    for window in ed.windows() {
        let Some(buffer) = ed.window_buffer(window) else {
            continue;
        };
        if !ed.jinx_mode(buffer) {
            continue;
        }
        let top = ed.window_top_line(window).unwrap_or(0);
        let end = ed.window_end_line(window).unwrap_or(top + 50);
        let range = (top, end + 1);
        out.entry(buffer)
            .and_modify(|r| *r = (r.0.min(range.0), r.1.max(range.1)))
            .or_insert(range);
    }
    out
}

/// The word being typed in `buffer`, which is left alone: the one point is at the end
/// of, in insert state or with evil off.
pub(crate) fn spell_skip_at(ed: &Ed, buffer: BufferId) -> Option<usize> {
    if buffer != ed.current_buffer() {
        return None;
    }
    let typing = match ed.evil_state() {
        None => true,
        Some(state) => state == EvilState::Insert,
    };
    typing
        .then(|| ed.buffer(buffer).map(Buffer::point))
        .flatten()
}

/// Underline the misspelled words of `words` in `buffer`, as far as they are judged.
pub(crate) fn spell_draw(ed: &mut Ed, buffer: BufferId, words: &[Word]) {
    let bad = words
        .iter()
        .filter(|w| spell_ref(ed).verdict(&w.text) == Some(false))
        .map(|w| RangeSpec::face(w.start, w.end, SPELL_FACE))
        .collect();
    ed.replace_ranges_of(buffer, SPELL_OWNER, bad);
}

/// Ask a thread of the checker about `words`, unless one is asking already.
pub(crate) fn spell_ask(ed: &mut Ed, words: Vec<String>) {
    let Some(checker) = ed.spell_checker() else {
        return;
    };
    if spell_ref(ed).asking || words.is_empty() {
        return;
    }
    spell_mut(ed).asking = true;
    let languages = spell_languages(ed);
    let language = languages.join(" ");
    let spawned = ed.spawn_job(
        Job::new("spell"),
        move |_| {
            // A checker that panics answers nothing, and `asking` is cleared (R35).
            let bad = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                misspelled_in(&*checker, &words, &languages)
            }))
            .ok();
            Answer {
                language,
                words,
                bad,
            }
        },
        spell_answered,
    );
    if spawned.is_err() {
        spell_mut(ed).asking = false;
    }
}

/// The languages of `jinx-languages`, a space apart; `en_US` when it names none.
pub(crate) fn spell_languages(ed: &Ed) -> Vec<String> {
    let languages: Vec<String> = ed
        .setting::<String>("edom-jinx-languages")
        .map(|l| l.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    match languages.is_empty() {
        true => vec![DEFAULT_SPELL_LANGUAGE.to_owned()],
        false => languages,
    }
}

/// The first `n` misspelled words of `ordered`, judging on this thread the words not
/// judged yet, in order, for commands that need the answer (`z =`, `]s`): at most
/// [`JUDGE_NOW_MAX`] of them. When that is not enough, the rest go to the checker's
/// thread and the answer is [`Judged::Pending`].
pub(crate) fn spell_first_misspelled(ed: &mut Ed, ordered: &[Word], n: usize) -> Judged {
    spell_sync_checker(ed);
    let Some(checker) = ed.spell_checker() else {
        return Judged::Found(Vec::new());
    };
    let languages = spell_languages(ed);
    let mut budget = JUDGE_NOW_MAX;
    let mut bad = Vec::new();
    for (i, word) in ordered.iter().enumerate() {
        if spell_ref(ed).verdict(&word.text).is_none() {
            if budget == 0 {
                let rest: BTreeSet<String> = ordered[i..]
                    .iter()
                    .filter(|w| spell_ref(ed).verdict(&w.text).is_none())
                    .map(|w| w.text.clone())
                    .collect();
                spell_ask(ed, rest.into_iter().collect());
                return Judged::Pending;
            }
            // The next words not judged yet, from this one on.
            let mut batch: Vec<String> = Vec::new();
            let mut seen: HashSet<&str> = HashSet::new();
            for w in &ordered[i..] {
                if batch.len() >= JUDGE_NOW_BATCH.min(budget) {
                    break;
                }
                if spell_ref(ed).verdict(&w.text).is_none() && seen.insert(&w.text) {
                    batch.push(w.text.clone());
                }
            }
            budget -= batch.len();
            let wrong: HashSet<usize> = misspelled_in(&*checker, &batch, &languages)
                .into_iter()
                .collect();
            for (k, w) in batch.into_iter().enumerate() {
                spell_mut(ed).known.insert(w, !wrong.contains(&k));
            }
        }
        if spell_ref(ed).verdict(&word.text) == Some(false) {
            bad.push(word.clone());
            if bad.len() >= n {
                break;
            }
        }
    }
    Judged::Found(bad)
}

pub(crate) fn spell_require_checker(ed: &Ed) -> Result<(), WireError> {
    match ed.spell_checker() {
        Some(_) => Ok(()),
        None => Err(WireError::new(BAD_INPUT, "No spell checker (jinx)")),
    }
}

/// What was chosen at `jinx-correct` for `word` of `buffer`.
pub(crate) fn jinx_correct_with(
    ed: &mut Ed,
    buffer: BufferId,
    word: &Word,
    choice: &str,
) -> Result<(), WireError> {
    let choice = if choice.is_empty() {
        word.text.as_str()
    } else {
        choice
    };
    if let Some(rest) = choice.strip_prefix('@').filter(|r| !r.is_empty()) {
        ed.spell_add_personal(rest)?;
        ed.set_message(format!("“{rest}” added to the personal word list"));
        return Ok(());
    }
    if let Some(rest) = choice.strip_prefix('+').filter(|r| !r.is_empty()) {
        ed.spell_add_session(rest);
        ed.set_message(format!("“{rest}” accepted for this session"));
        return Ok(());
    }
    if choice == word.text {
        return Ok(());
    }
    let buf = ed.buf(buffer)?;
    if buf.substring(word.start, word.end).ok().as_deref() != Some(word.text.as_str()) {
        return Err(WireError::new(
            BAD_INPUT,
            format!("“{}” has changed", word.text),
        ));
    }
    let point = buf.point();
    let len = choice.chars().count();
    let point = if point >= word.end {
        point - (word.end - word.start) + len
    } else {
        point.min(word.start + len)
    };
    let choice = choice.to_owned();
    let (start, end) = (word.start, word.end);
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(start, end)?;
        rec.insert(start, &choice)?;
        rec.set_point(point)
    })?;
    Ok(())
}

fn spell_mut<'e>(ed: &'e mut Ed<'_>) -> &'e mut SpellState {
    ed.package_state_or_default::<SpellState>()
}

fn spell_ref<'e>(ed: &'e Ed<'_>) -> &'e SpellState {
    static NONE: std::sync::OnceLock<SpellState> = std::sync::OnceLock::new();
    ed.package_state::<SpellState>()
        .unwrap_or_else(|| NONE.get_or_init(SpellState::default))
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: packages/jinx#R41
    #[test]
    fn a_personal_word_is_one_word_in_either_unicode_form() {
        let mut state = SpellState::default();
        state
            .personal
            .insert(edom_api::nfc("caf\u{e9}").into_owned());
        // Typed decomposed in the text: the same word.
        assert!(state.listed("cafe\u{301}"));
        assert!(state.listed("Cafe\u{301}"));
        assert!(!state.listed("cafes"));
    }

    fn words(text: &str, language: Option<Language>) -> Vec<String> {
        let buf = Buffer::parsed(text, language);
        words_in(&buf, 0..usize::MAX, None, None)
            .unwrap()
            .into_iter()
            .map(|w| w.text)
            .collect()
    }

    // spec: packages/jinx#R4, packages/jinx#R5
    #[test]
    fn words_leave_out_what_jinx_leaves_out() {
        assert_eq!(
            words(
                "Teh qick NASA cafe2 don't 'quoted' see https://exmple.com/x or a@b.org naïve",
                None
            ),
            ["Teh", "qick", "don't", "quoted", "see", "or", "naïve"]
        );
    }

    // spec: packages/jinx#R6
    #[test]
    fn code_is_checked_in_comments_and_strings_only_and_camel_case_by_parts() {
        let text = "fn wrnog() { let s = \"helo wrld\"; } // a commnet on camelCse\n";
        assert_eq!(
            words(text, Some(Language::Rust)),
            ["helo", "wrld", "a", "commnet", "on", "camel", "Cse"]
        );
        assert_eq!(
            camel_parts(&"HTTPServer".chars().collect::<Vec<_>>()),
            [(0, 4), (4, 10)]
        );
    }

    // spec: packages/jinx#R6
    #[test]
    fn markup_leaves_out_code_and_commands() {
        let text = "# A Titel\n\nSome txet with `inlne` code.\n";
        let found = words(text, Some(Language::Markdown));
        assert!(found.contains(&"Titel".to_owned()), "{found:?}");
        assert!(found.contains(&"txet".to_owned()), "{found:?}");
        assert!(!found.contains(&"inlne".to_owned()), "{found:?}");
        let tex = "\\textbf{Bold} wrod $x + yy$\n";
        let found = words(tex, Some(Language::Latex));
        assert!(found.contains(&"wrod".to_owned()), "{found:?}");
        assert!(!found.contains(&"textbf".to_owned()), "{found:?}");
        assert!(!found.contains(&"yy".to_owned()), "{found:?}");
    }

    fn parsed(text: &str, language: Option<Language>) -> Buffer {
        Buffer::parsed(text, language)
    }

    /// A line longer than the long-line bound is left out: its words are not looked for,
    /// and nothing of it goes into the cache; the lines around it are checked.
    // spec: engine/rendering#R84
    #[test]
    fn a_long_lines_words_are_not_looked_for() {
        let long = "wrods ".repeat(1_000);
        let text = format!("a frist line\n{long}\nthe lsat line");
        let buf = parsed(&text, None);
        let mut cache = LineWords::default();
        let words = words_in(&buf, 0..3, None, Some(&mut cache)).unwrap();
        let found: Vec<String> = words.iter().map(|w| w.text.clone()).collect();
        assert!(found.contains(&"frist".to_owned()), "{found:?}");
        assert!(found.contains(&"lsat".to_owned()), "{found:?}");
        assert!(!found.contains(&"wrods".to_owned()), "{found:?}");
        assert_eq!(cache.found, 2, "the long line was not scanned");
    }

    /// EN-0013: the words found through the cache of line words are the words found
    /// without it, after an edit that moves every line and changes one, and with the word
    /// being typed left out; only lines not seen before are scanned again.
    // spec: packages/jinx#P1, packages/jinx#R9
    #[test]
    fn line_words_from_the_cache_are_the_words_found_afresh() {
        let mut lines = Vec::new();
        for i in 0..60 {
            lines.push(format!(
                "// line {i}: a commnet with camelCse wrods and a URL https://x.org/y"
            ));
            lines.push(format!("let s{i} = \"helo wrld {i}\"; let notChecked = 1;"));
        }
        let before = lines.join("\n");
        let mut after_lines = lines.clone();
        after_lines.insert(0, "// a new frist line".to_owned());
        after_lines[11] = "// line 5: a comment chaneged".to_owned();
        let after = after_lines.join("\n");
        let mut cache = LineWords::default();
        for (round, text) in [&before, &after, &before].into_iter().enumerate() {
            let buf = parsed(text, Some(Language::Rust));
            let found_before = cache.found;
            for range in [0..50, 30..80, 0..usize::MAX] {
                let fresh = words_in(&buf, range.clone(), None, None).unwrap();
                let cached = words_in(&buf, range.clone(), None, Some(&mut cache)).unwrap();
                assert_eq!(cached, fresh, "round {round}, lines {range:?}");
            }
            let at = buf.line_start(20) + 10;
            assert_eq!(
                words_in(&buf, 0..40, Some(at), Some(&mut cache)).unwrap(),
                words_in(&buf, 0..40, Some(at), None).unwrap(),
                "round {round}, typing at {at}"
            );
            let scanned = cache.found - found_before;
            match round {
                0 => assert!(scanned <= 120, "{scanned}"),
                // The new first line and the changed one.
                1 => assert_eq!(scanned, 2),
                // All seen before.
                _ => assert_eq!(scanned, 0),
            }
        }
    }

    // spec: packages/jinx#R8, packages/jinx#R29
    #[test]
    fn the_word_being_typed_is_left_alone() {
        let buf = Buffer::parsed("one tw", None);
        let found: Vec<String> = words_in(&buf, 0..1, Some(6), None)
            .unwrap()
            .into_iter()
            .map(|w| w.text)
            .collect();
        assert_eq!(found, ["one"]);
    }

    #[test]
    fn distances() {
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("same", "same"), 0);
    }
}
