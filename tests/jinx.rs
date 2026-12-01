//! Spell checking as jinx does it (decision 0030), with a fake checker behind
//! `SpellChecker`: the words of what windows show are judged on a thread of their own and
//! underlined; code is checked in comments and strings only; `z =` corrects, or accepts a
//! word for the session or into the word list (a file of mode 0600); `]s` and `[s` move.
//! The system's checker is tested in `webview/src/mac.rs` (ignored: it needs the Mac's
//! dictionaries).

use edom_example_config as example_config;

use edom_api::host::Host;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_core::{BufferId, Editor, KeyChord, MemFs, SpellChecker, Value};
use edom_jinx::Jinx;
use edom_jinx::{SPELL_FACE, SPELL_OWNER};
use edom_test_support::{keys, type_str};

/// Knows the words it is given; suggests those within two letters of a word.
struct Fake {
    words: HashSet<String>,
    calls: AtomicUsize,
    asked: Mutex<Vec<String>>,
    threads: Mutex<Vec<Option<String>>>,
}

impl Fake {
    fn new(words: &str) -> Arc<Fake> {
        Arc::new(Fake {
            words: words.split_whitespace().map(str::to_owned).collect(),
            calls: AtomicUsize::new(0),
            asked: Mutex::default(),
            threads: Mutex::default(),
        })
    }
}

impl SpellChecker for Fake {
    fn misspelled(&self, words: &[String], language: &str) -> Vec<usize> {
        assert_eq!(language, "en_US");
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.asked.lock().unwrap().extend(words.iter().cloned());
        self.threads
            .lock()
            .unwrap()
            .push(std::thread::current().name().map(str::to_owned));
        words
            .iter()
            .enumerate()
            .filter(|(_, w)| !self.words.contains(&w.to_lowercase()))
            .map(|(i, _)| i)
            .collect()
    }

    fn suggestions(&self, word: &str, _language: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .words
            .iter()
            .filter(|w| {
                w.len() == word.len()
                    && w.chars()
                        .zip(word.to_lowercase().chars())
                        .filter(|(a, b)| a != b)
                        .count()
                        <= 2
            })
            .cloned()
            .collect();
        out.sort();
        out
    }
}

const DICTIONARY: &str = "the cat sat on a mat comment camel and fn let in an x is here";

struct Setup {
    ed: Editor,
    woken: Receiver<()>,
    fake: Arc<Fake>,
    fs: Arc<MemFs>,
}

fn setup(files: &[(&str, &str)]) -> Setup {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/o");
    for (path, text) in files {
        fs.add_file(path, text);
    }
    let mut ed = example_config::editor_with(crate::packages());
    ed.set_file_system(fs.clone());
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    let fake = Fake::new(DICTIONARY);
    ed.set_spell_checker(Some(fake.clone()));
    Setup {
        ed,
        woken,
        fake,
        fs,
    }
}

fn open(s: &mut Setup, path: &str) -> BufferId {
    let buffer = s.ed.visit_file(path).unwrap();
    s.ed.switch_to_buffer(buffer).unwrap();
    buffer
}

/// The underlined words of `buffer`.
fn underlined(ed: &Editor, buffer: BufferId) -> Vec<String> {
    let text: Vec<char> = ed.buffer(buffer).unwrap().text().chars().collect();
    let mut out: Vec<(usize, String)> = ed
        .ranges(buffer)
        .iter()
        .filter(|r| &*r.owner == SPELL_OWNER)
        .map(|r| {
            assert_eq!(r.face.as_deref(), Some(SPELL_FACE));
            (r.start, text[r.start..r.end].iter().collect())
        })
        .collect();
    out.sort();
    out.into_iter().map(|(_, w)| w).collect()
}

/// Poll until `done`, at most two seconds.
fn until(s: &mut Setup, done: impl Fn(&Editor) -> bool) -> bool {
    let started = Instant::now();
    loop {
        s.ed.update_syntax(Duration::from_secs(1));
        s.ed.poll_background();
        if done(&s.ed) {
            return true;
        }
        if started.elapsed() > Duration::from_secs(2) {
            return false;
        }
        let _ = s.woken.recv_timeout(Duration::from_millis(20));
    }
}

// spec: packages/jinx#R10, packages/jinx#R11, packages/jinx#R12, packages/jinx#R28
#[test]
fn misspelled_words_of_what_the_window_shows_are_underlined_off_the_editors_thread() {
    let mut far = String::from("the cat sat\n");
    for _ in 0..300 {
        far.push_str("on a mat\n");
    }
    far.push_str("farr awaay\n");
    let mut s = setup(&[
        ("/p/notes.txt", "Teh cat sat on a mta\n"),
        ("/p/long.txt", &far),
    ]);
    let notes = open(&mut s, "/p/notes.txt");
    assert!(s.ed.api().jinx_mode(notes));
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["Teh", "mta"]));
    // Asked on a thread of its own, once; the answers are remembered.
    assert!(s
        .fake
        .threads
        .lock()
        .unwrap()
        .iter()
        .all(|name| name.as_deref() == Some("edom-spell")));
    let calls = s.fake.calls.load(Ordering::SeqCst);
    // Only what the window shows is checked.
    let long = open(&mut s, "/p/long.txt");
    let window = s.ed.selected_window();
    s.ed.set_window_size(window, 20, 80).unwrap();
    assert!(until(&mut s, |ed| ed.view().spell_poll_idle()));
    assert!(underlined(&s.ed, long).is_empty());
    assert!(!s.fake.asked.lock().unwrap().iter().any(|w| w == "farr"));
    // Back to the first: nothing new to ask.
    s.ed.switch_to_buffer(notes).unwrap();
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["Teh", "mta"]));
    assert!(s.fake.calls.load(Ordering::SeqCst) <= calls + 1);
}

// spec: packages/jinx#R6
#[test]
fn code_is_checked_in_comments_and_strings_only() {
    let mut s = setup(&[(
        "/p/main.rs",
        "fn wrnog() { let x = \"the catt\"; } // a commnet on camelCse\n",
    )]);
    let main = open(&mut s, "/p/main.rs");
    s.ed.finish_syntax();
    assert!(until(&mut s, |ed| !underlined(ed, main).is_empty()));
    assert_eq!(underlined(&s.ed, main), ["catt", "commnet", "Cse"]);
}

// spec: packages/jinx#R1, packages/jinx#R2, packages/jinx#R3
#[test]
fn the_toggle_and_the_modes_where_it_is_on() {
    let mut s = setup(&[("/p/notes.txt", "Teh cat\n")]);
    let notes = open(&mut s, "/p/notes.txt");
    assert_eq!(
        s.ed.describe_key(&"SPC c t s".parse().unwrap())
            .unwrap()
            .command,
        "jinx-mode"
    );
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["Teh"]));
    keys(&mut s.ed, "SPC c t s");
    assert!(!s.ed.api().jinx_mode(notes));
    assert!(underlined(&s.ed, notes).is_empty());
    keys(&mut s.ed, "SPC c t s");
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["Teh"]));
    // Not in read-only buffers or buffers of no file; global-jinx-mode turns it off.
    let other = s.ed.create_buffer("*other*");
    assert!(!s.ed.api().jinx_mode(other));
    s.ed.run_command("global-jinx-mode", None);
    assert!(!s.ed.api().jinx_mode(notes));
    assert!(underlined(&s.ed, notes).is_empty());
}

// spec: packages/jinx#R16, packages/jinx#R17
#[test]
fn z_equals_offers_corrections_and_replaces_the_word() {
    let mut s = setup(&[("/p/notes.txt", "the cat sta on a mat\n")]);
    let notes = open(&mut s, "/p/notes.txt");
    assert_eq!(
        s.ed.describe_key(&"z =".parse().unwrap()).unwrap().command,
        "jinx-correct"
    );
    keys(&mut s.ed, "z =");
    let mini = s.ed.minibuffer().expect("the corrections");
    assert_eq!(mini.prompt(), "Correct ‘sta’: ");
    let offered: Vec<&str> = mini.candidates().iter().map(|c| c.text.as_str()).collect();
    assert_eq!(offered, ["sat", "@sta", "+sta", "sta"]);
    keys(&mut s.ed, "RET");
    assert_eq!(s.ed.buffer(notes).unwrap().text(), "the cat sat on a mat\n");
    // One undo step.
    keys(&mut s.ed, "u");
    assert_eq!(s.ed.buffer(notes).unwrap().text(), "the cat sta on a mat\n");
    // The word itself leaves it.
    keys(&mut s.ed, "z = <down> <down> <down> RET");
    assert_eq!(s.ed.buffer(notes).unwrap().text(), "the cat sta on a mat\n");
}

// spec: packages/jinx#R16, packages/jinx#R17, packages/jinx#R20, packages/jinx#R21
// spec: packages/jinx#R22, packages/jinx#R26
#[test]
fn words_are_accepted_for_the_session_or_into_the_word_list() {
    let mut s = setup(&[("/p/notes.txt", "edom is here\nzork too\n")]);
    s.ed.api()
        .set_spell_words_file(Some("/home/o/spell-words".into()))
        .unwrap();
    let notes = open(&mut s, "/p/notes.txt");
    assert!(until(&mut s, |ed| underlined(ed, notes)
        == ["edom", "zork", "too"]));
    // Point is on the first line: edom is the nearest.
    keys(&mut s.ed, "z =");
    type_str(&mut s.ed, "@edom");
    keys(&mut s.ed, "RET");
    assert_eq!(s.ed.api().spell_personal_words(), ["edom"]);
    let path = Path::new("/home/o/spell-words");
    assert_eq!(s.fs.mode(path), Some(0o600));
    let written = String::from_utf8(s.fs.file(path).unwrap()).unwrap();
    assert!(written.lines().any(|l| l == "edom"), "{written}");
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["zork", "too"]));
    // For the session: and its capitalised form too.
    keys(&mut s.ed, "j z =");
    type_str(&mut s.ed, "+zork");
    keys(&mut s.ed, "RET");
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["too"]));
    assert_eq!(s.ed.api().spell_personal_words(), ["edom"]);
    // A new editor reads the list back.
    let mut again = example_config::editor_with(crate::packages());
    again.set_file_system(s.fs.clone());
    again.api().set_spell_words_file(Some(path.into())).unwrap();
    assert_eq!(again.api().spell_personal_words(), ["edom"]);
}

// spec: packages/jinx#R18
#[test]
fn bracket_s_goes_to_the_next_and_previous_misspelling() {
    let mut s = setup(&[("/p/notes.txt", "the kat sat\non a mta\nthe ctt\n")]);
    let notes = open(&mut s, "/p/notes.txt");
    let point = |ed: &Editor| ed.buffer(notes).unwrap().point();
    keys(&mut s.ed, "] s");
    assert_eq!(point(&s.ed), 4);
    keys(&mut s.ed, "] s");
    assert_eq!(point(&s.ed), 17);
    keys(&mut s.ed, "2 ] s");
    assert_eq!(point(&s.ed), 4, "round past the end");
    keys(&mut s.ed, "[ s");
    assert_eq!(point(&s.ed), 25, "round past the start");
    keys(&mut s.ed, "[ s");
    assert_eq!(point(&s.ed), 17);
}

// spec: packages/jinx#R13, packages/jinx#R15
#[test]
fn without_a_checker_nothing_is_checked() {
    let mut s = setup(&[("/p/notes.txt", "Teh cat\n")]);
    s.ed.set_spell_checker(None);
    let notes = open(&mut s, "/p/notes.txt");
    s.ed.poll_background();
    assert!(underlined(&s.ed, notes).is_empty());
    keys(&mut s.ed, "z =");
    assert!(s.ed.minibuffer().is_none());
}

/// jinx is a package (decision 0042): its language is a setting kept across disable and
/// enable, disabling it takes its commands and underlines, and a checker given while it is
/// disabled is the one asked when it comes back.
// spec: packages/jinx#R14, packages/jinx#R24
#[test]
fn the_package_disables_and_comes_back_with_its_settings() {
    let mut s = setup(&[("/p/notes.txt", "Teh cat sat on a mta\n")]);
    let notes = open(&mut s, "/p/notes.txt");
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["Teh", "mta"]));
    s.ed.package_set("edom-jinx", "languages", Value::Str("de_DE".into()))
        .unwrap();
    assert_eq!(s.ed.api().spell_language(), "de_DE");

    s.ed.package_disable("edom-jinx").unwrap();
    assert!(underlined(&s.ed, notes).is_empty());
    assert!(s.ed.command("jinx-correct").is_none());
    let fresh = Fake::new(DICTIONARY);
    s.ed.set_spell_checker(Some(fresh.clone()));

    s.ed.package_enable("edom-jinx").unwrap();
    assert_eq!(s.ed.api().spell_language(), "de_DE");
    assert!(s.ed.command("jinx-correct").is_some());
    // The fake knows English only; nil puts the default back.
    s.ed.package_set("edom-jinx", "languages", Value::nil())
        .unwrap();
    assert_eq!(s.ed.api().spell_language(), "en_US");
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["Teh", "mta"]));
    assert!(
        fresh.calls.load(Ordering::SeqCst) > 0,
        "the new checker is asked"
    );
}

// spec: packages/jinx#R21, packages/jinx#R22, packages/jinx#R25
#[test]
fn a_personal_word_that_would_not_read_back_is_refused() {
    let mut s = setup(&[("/p/notes.txt", "the cat\n")]);
    let path = Path::new("/home/o/spell-words");
    s.ed.api().set_spell_words_file(Some(path.into())).unwrap();
    s.ed.api().spell_add_personal("don’t").unwrap();
    for bad in ["#hash", "", " padded", "two\nlines"] {
        let error = s.ed.api().spell_add_personal(bad).unwrap_err();
        assert_eq!(error.kind, "bad-input", "{bad:?}");
        assert!(
            error.message.contains("cannot be a personal word"),
            "{error:?}"
        );
    }
    assert_eq!(s.ed.api().spell_personal_words(), ["don’t"]);
    // What was written reads back as it was.
    let mut again = example_config::editor_with(crate::packages());
    again.set_file_system(s.fs.clone());
    again.api().set_spell_words_file(Some(path.into())).unwrap();
    assert_eq!(again.api().spell_personal_words(), ["don’t"]);
}

/// A word made of letters only, different for each `i`.
fn letters(i: usize) -> String {
    let mut out = String::from("w");
    let mut n = i;
    for _ in 0..4 {
        out.push(char::from(b'a' + (n % 26) as u8));
        n /= 26;
    }
    out
}

// spec: packages/jinx#R15, packages/jinx#R26, packages/jinx#P2
#[test]
fn bracket_s_judges_a_bounded_number_of_words_on_the_editors_thread() {
    let words: Vec<String> = (0..4000).map(letters).collect();
    let mut text = String::new();
    for line in words.chunks(10) {
        text.push_str(&line.join(" "));
        text.push('\n');
    }
    text.push_str("farr\n");
    let mut s = setup(&[("/p/long.txt", &text)]);
    let big = Fake::new(&words.join(" "));
    s.ed.set_spell_checker(Some(big.clone()));
    let long = open(&mut s, "/p/long.txt");
    let point = |ed: &Editor| ed.buffer(long).unwrap().point();
    keys(&mut s.ed, "] s");
    assert_eq!(s.ed.message(), Some(edom_jinx::STILL_CHECKING));
    assert_eq!(point(&s.ed), 0);
    let here = big
        .threads
        .lock()
        .unwrap()
        .iter()
        .filter(|name| name.as_deref() != Some("edom-spell"))
        .count();
    assert!(here > 0 && here <= edom_jinx::JUDGE_NOW_MAX / 250, "{here}");
    // The rest are judged on the checker's thread; then `]s` gets there.
    assert!(until(&mut s, |ed| ed.view().spell_poll_idle()));
    keys(&mut s.ed, "] s");
    assert_eq!(
        point(&s.ed),
        text.chars().count() - "farr\n".chars().count()
    );
}

// spec: packages/jinx#R3
#[test]
fn the_toggle_says_what_it_did() {
    let mut s = setup(&[("/p/notes.txt", "Teh cat\n")]);
    open(&mut s, "/p/notes.txt");
    keys(&mut s.ed, "SPC c t s");
    assert_eq!(s.ed.message(), Some("Jinx mode disabled in current buffer"));
    s.ed.set_spell_checker(None);
    keys(&mut s.ed, "SPC c t s");
    assert_eq!(
        s.ed.message(),
        Some("Jinx mode enabled in current buffer (no spell checker)")
    );
}

// spec: packages/jinx#R15
#[test]
fn the_commands_without_a_checker_fail_with_bad_input() {
    let mut s = setup(&[("/p/notes.txt", "Teh cat\n")]);
    s.ed.set_spell_checker(None);
    let notes = open(&mut s, "/p/notes.txt");
    let error = s.ed.api().jinx_next(notes, 1).unwrap_err();
    assert_eq!(
        (error.kind.as_str(), error.message.as_str()),
        ("bad-input", "No spell checker (jinx)")
    );
    let error = s.ed.api().jinx_correct(notes).unwrap_err();
    assert_eq!(error.message, "No spell checker (jinx)");
}

/// Knows `the` in English and `der` in German.
struct Bilingual;

impl SpellChecker for Bilingual {
    fn misspelled(&self, words: &[String], language: &str) -> Vec<usize> {
        let known = match language {
            "en_US" => "the",
            "de_DE" => "der",
            _ => "",
        };
        (0..words.len()).filter(|&i| words[i] != known).collect()
    }

    fn suggestions(&self, _word: &str, language: &str) -> Vec<String> {
        vec![format!("from-{language}")]
    }
}

// spec: packages/jinx#R19, packages/jinx#R27
#[test]
fn a_word_any_language_has_is_right() {
    let mut s = setup(&[("/p/notes.txt", "the der xyz\n")]);
    s.ed.set_spell_checker(Some(Arc::new(Bilingual)));
    s.ed.run_command_with_args(
        "jinx-languages",
        None,
        vec![Value::Str("en_US de_DE".into())],
    );
    assert_eq!(s.ed.api().spell_language(), "en_US");
    let notes = open(&mut s, "/p/notes.txt");
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["xyz"]));
    keys(&mut s.ed, "z =");
    let mini = s.ed.minibuffer().expect("the corrections");
    let offered: Vec<&str> = mini.candidates().iter().map(|c| c.text.as_str()).collect();
    assert_eq!(offered[..2], ["from-en_US", "from-de_DE"]);
}

/// A checker that panics the first time it is asked, and is `Fake` after.
struct PanicsOnce {
    panicked: std::sync::atomic::AtomicBool,
    inner: Arc<Fake>,
}

impl SpellChecker for PanicsOnce {
    fn misspelled(&self, words: &[String], language: &str) -> Vec<usize> {
        if !self.panicked.swap(true, Ordering::SeqCst) {
            panic!("the checker fails");
        }
        self.inner.misspelled(words, language)
    }

    fn suggestions(&self, word: &str, language: &str) -> Vec<String> {
        self.inner.suggestions(word, language)
    }
}

// spec: packages/jinx#R35
#[test]
fn a_checker_that_panics_does_not_stop_checking() {
    let mut s = setup(&[("/p/notes.txt", "Teh cat sat\n")]);
    s.ed.set_spell_checker(Some(Arc::new(PanicsOnce {
        panicked: std::sync::atomic::AtomicBool::new(false),
        inner: Fake::new(DICTIONARY),
    })));
    let notes = open(&mut s, "/p/notes.txt");
    assert!(until(&mut s, |ed| underlined(ed, notes) == ["Teh"]));
}

// spec: packages/jinx#R31, packages/jinx#R34
#[test]
fn an_unreadable_words_file_is_never_written_over() {
    // Over the 4 MiB that is read.
    let big = "zork\n".repeat(1_000_000);
    let mut s = setup(&[("/home/o/data/spell-words", &big)]);
    s.ed.set_user_data_dir(Some("/home/o/data".into()));
    s.ed.package_disable("edom-jinx").unwrap();
    s.ed.package_enable("edom-jinx").unwrap();
    let error = s.ed.api().spell_add_personal("edom").unwrap_err();
    assert_eq!(error.kind, "file-error");
    assert!(
        error
            .message
            .contains("it could not be read, so it is left as it is"),
        "{error:?}"
    );
    assert_eq!(
        s.fs.file("/home/o/data/spell-words").unwrap(),
        big.as_bytes()
    );
    // Right for the session all the same.
    assert_eq!(s.ed.api().spell_personal_words(), ["edom"]);
}

// spec: packages/jinx#R32
#[test]
fn a_words_file_that_cannot_be_read_keeps_the_old_words() {
    let mut s = setup(&[("/home/o/good", "edom\n"), ("/home/o/other", "zork\n")]);
    s.ed.api()
        .set_spell_words_file(Some("/home/o/good".into()))
        .unwrap();
    assert_eq!(s.ed.api().spell_personal_words(), ["edom"]);
    s.fs.fail(
        edom_core::fs::MemOp::Read,
        edom_core::FsErrorKind::PermissionDenied,
    );
    assert!(s
        .ed
        .api()
        .set_spell_words_file(Some("/home/o/other".into()))
        .is_err());
    s.fs.clear_failures();
    assert_eq!(s.ed.api().spell_personal_words(), ["edom"]);
}

// spec: packages/jinx#R33, packages/jinx#R34
#[test]
fn a_words_file_over_4_mib_is_not_written_and_a_failed_write_keeps_the_word() {
    let path = Path::new("/home/o/spell-words");
    // Readable (under 4 MiB), but not with the header and one more word.
    let long = format!("{}\n", "w".repeat((4 << 20) - 30));
    let mut s = setup(&[("/home/o/spell-words", &long)]);
    s.ed.api().set_spell_words_file(Some(path.into())).unwrap();
    let error = s.ed.api().spell_add_personal("edom").unwrap_err();
    assert_eq!(error.kind, "file-error");
    assert!(error.message.contains("would be over 4 MiB"), "{error:?}");
    assert_eq!(s.fs.file(path).unwrap(), long.as_bytes());
    assert!(s
        .ed
        .api()
        .spell_personal_words()
        .contains(&"edom".to_owned()));

    // A write that fails keeps the word, and the next write has it.
    s.fs.add_file(path, "");
    s.ed.api().set_spell_words_file(None).unwrap();
    s.ed.api().set_spell_words_file(Some(path.into())).unwrap();
    s.fs.fail(
        edom_core::fs::MemOp::Rename,
        edom_core::FsErrorKind::PermissionDenied,
    );
    let error = s.ed.api().spell_add_personal("zork").unwrap_err();
    assert!(error.message.starts_with("Cannot write"), "{error:?}");
    assert_eq!(s.ed.api().spell_personal_words(), ["zork"]);
    s.fs.clear_failures();
    s.ed.api().spell_add_personal("edom").unwrap();
    let written = String::from_utf8(s.fs.file(path).unwrap()).unwrap();
    assert!(written.lines().any(|l| l == "zork"), "{written}");
    assert!(written.lines().any(|l| l == "edom"), "{written}");
}

/// Words another writer added to the word list since it was read are kept when a word is
/// added here.
// spec: packages/jinx#R38
#[test]
fn a_word_added_keeps_words_written_to_the_list_since() {
    let mut s = setup(&[("/p/notes.txt", "the cat\n")]);
    let path = Path::new("/home/o/spell-words");
    s.ed.api().set_spell_words_file(Some(path.into())).unwrap();
    s.ed.api().spell_add_personal("first").unwrap();
    // Another tool, or a hand edit, adds a word.
    let mut text = String::from_utf8(s.fs.file(path).unwrap()).unwrap();
    text.push_str("byhand\n");
    s.fs.add_file(path, &text);
    s.ed.api().spell_add_personal("second").unwrap();
    let written = String::from_utf8(s.fs.file(path).unwrap()).unwrap();
    for word in ["first", "byhand", "second"] {
        assert!(written.lines().any(|l| l == word), "{word}: {written}");
    }
}

// spec: packages/jinx#R40
#[test]
fn a_secret_being_typed_goes_to_no_checker() {
    let mut s = setup(&[("/p/notes.txt", "the cat\n")]);
    open(&mut s, "/p/notes.txt");
    s.ed.prompt(
        edom_core::Prompt::call("Password: ", |_, _| Ok(edom_core::AfterPrompt::Done)).secret(),
    )
    .unwrap();
    for c in "hunterz".chars() {
        s.ed.handle_key(KeyChord::char(c));
    }
    s.ed.run_command("jinx-correct", None);
    s.ed.run_command("jinx-next", None);
    assert!(
        !s.fake
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|w| w.contains("hunter")),
        "the checker was asked about the secret"
    );
}

// spec: packages/jinx#R10
#[test]
fn only_the_lines_a_wrapping_window_shows_are_checked() {
    // Long lines wrapped at 40 columns: the first two lines fill the window's 10 rows, and
    // the third, which a count of rows as lines would take as shown, is not.
    let long = "the cat sat on a mat ".repeat(10);
    let text = format!("{long}\n{long}\n{long}\nfarr awaay\n");
    let mut s = setup(&[("/p/wrapped.txt", &text)]);
    let buffer = open(&mut s, "/p/wrapped.txt");
    let window = s.ed.selected_window();
    s.ed.set_window_size(window, 10, 40).unwrap();
    s.ed.set_visual_line_mode(buffer, true).unwrap();
    assert!(s.ed.window_wrap(window).is_some(), "the window wraps");
    assert!(until(&mut s, |ed| ed.view().spell_poll_idle()));
    assert!(underlined(&s.ed, buffer).is_empty());
    assert!(!s.fake.asked.lock().unwrap().iter().any(|w| w == "farr"));
}

/// Call the registry's function `name` with `args` through `Ed::call`, as another package
/// would, and return what it answered.
fn call(ed: &mut Editor, name: &str, args: Vec<Value>) -> Result<Value, String> {
    let answer = Arc::new(Mutex::new(None));
    let keep = answer.clone();
    ed.api().call(name, args, move |_, value| {
        *keep.lock().unwrap() = Some(value.map_err(|e| e.message));
    });
    let value = answer.lock().unwrap().take();
    value.expect("a native function answers at once")
}

// spec: packages/jinx#R42, packages/jinx#R43
#[test]
fn a_word_and_the_personal_words_are_asked_by_name() {
    let mut s = setup(&[]);
    let valid = |ed: &mut Editor, word: &str| {
        call(ed, "edom-jinx-word-valid-p", vec![Value::Str(word.into())])
    };
    assert_eq!(valid(&mut s.ed, "cat"), Ok(Value::Bool(true)));
    assert_eq!(valid(&mut s.ed, "kat"), Ok(Value::Bool(false)));
    // The lists win over the checker, capitalised too; asked once, a word is kept.
    s.ed.api().spell_add_session("zork");
    assert_eq!(valid(&mut s.ed, "Zork"), Ok(Value::Bool(true)));
    let calls = s.fake.calls.load(Ordering::SeqCst);
    assert_eq!(valid(&mut s.ed, "kat"), Ok(Value::Bool(false)));
    assert_eq!(s.fake.calls.load(Ordering::SeqCst), calls);
    assert!(valid(&mut s.ed, "").is_ok());
    assert!(call(&mut s.ed, "edom-jinx-word-valid-p", vec![]).is_err());

    s.ed.api()
        .set_spell_words_file(Some("/home/o/spell-words".into()))
        .unwrap();
    assert_eq!(
        call(&mut s.ed, "edom-jinx-personal-words", vec![]),
        Ok(Value::nil())
    );
    s.ed.api().spell_add_personal("edom").unwrap();
    s.ed.api().spell_add_personal("anfang").unwrap();
    assert_eq!(
        call(&mut s.ed, "edom-jinx-personal-words", vec![]),
        Ok(Value::List(vec![
            Value::Str("anfang".into()),
            Value::Str("edom".into())
        ]))
    );
    // No checker: a word cannot be judged.
    s.ed.set_spell_checker(None);
    assert_eq!(
        valid(&mut s.ed, "cat"),
        Err("No spell checker (jinx)".to_owned())
    );
}
