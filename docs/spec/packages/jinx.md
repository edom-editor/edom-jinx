# The jinx package

The package `jinx` (`packages/jinx`) checks spelling as Emacs's jinx does: it underlines the
misspelled words of what the windows show, offers corrections, and moves between
misspellings (decision 0030; EN-0013).

## 1. Scope

In scope: which buffers are checked, which words of them, when the checker is asked and on
which thread, the underlines, `jinx-correct`'s candidates and choices, `jinx-next` and
`jinx-previous`, the language, and the personal word list file.

Not in scope: the checker itself, a `SpellChecker` service the front end gives the core
(the app gives the system's NSSpellChecker, tests a fake); the face `jinx-misspelled`
(`SPELL_FACE`), which jinx defines: a wavy underline in the theme's `spell` colour; the leader key `SPC c t s`, the example
configuration's.

## 2. Terms

- **Checker**: the `SpellChecker` the core holds, with `misspelled(words, language)`
  (indices of the wrong ones), `suggestions(word, language)` and `languages()`; and its
  serial, which changes when another is given.
- **Language**: the first space-separated item of `jinx-languages`, else `en_US`;
  **languages**: every item of it, in order (R27).
- **Kind** of a buffer, by its language: **plain** (none), **prose** (Markdown, Typst,
  LaTeX), **code** (any other).
- **Word**: a run of characters that are alphanumeric, `'` or `’`, with leading and trailing
  apostrophes removed; positions in characters of the buffer.
- **Visible lines** of a buffer: for each window of it, lines `top .. end + 1`, `end` the
  line after the last the window shows with its wrapped rows counted as rows
  (`window_end_line`; `top + 50` if unknown), merged over its windows.
- **Lists**: the personal words (kept in the words file) and the session words.
- **Verdict** of a word: right if a list has it, or it is capitalised (one upper-case
  letter then lower case, at least two letters) and a list has its lower case; else what the
  checker said, if asked; else unknown.

## 3. Interface

Manifest: `jinx`, on by default; paths: "the personal word list (words-file)"; no programs
or dependencies.

| Command | Effect | Keys |
|---|---|---|
| `jinx-mode` | buffer minor mode (`local`), lighter ` Jinx` | none (owner: `SPC c t s`) |
| `global-jinx-mode` | globalized mode, on | none |
| `jinx-correct` | `reversible` | `M-$` in `global`; `z =` in evil normal |
| `jinx-next` | `local` | `] s` in evil normal and visual |
| `jinx-previous` | `local` | `[ s` in evil normal and visual |
| `jinx-languages` | `local` | none |

| Setting | Kind | Default | Set by |
|---|---|---|---|
| `jinx-languages` | string | `"en_US"` | anyone allowed to set settings |
| `jinx-words-file` | path | nil | anyone allowed to set settings |

Events used: `BackgroundPoll`, `KillBuffer`. Ranges of owner `jinx` (`SPELL_OWNER`), face
`jinx-misspelled`.

Rust: trait `Jinx` on `Ed` (`spell_language`, `set_spell_language`,
`set_spell_words_file`, `spell_personal_words`, `spell_add_personal`, `spell_add_session`,
`jinx_mode`, `set_jinx_mode`, `spell_poll_idle`, `global_jinx_mode`,
`set_global_jinx_mode`, `spell_poll`, `jinx_correct`, `jinx_next`).

Functions of the registry (edom decision 0184): `edom-jinx-word-valid-p`,
`edom-jinx-personal-words` (R42, R43). jinx's own helper for a word's verdict
(`jinx--word-valid-p`) is internal, so these are edom's names.

### jinx's options and hooks

The audit of step 11 of edom's package model (2026-11-30): each user option and hook of
jinx, as its README and docstrings describe them, and what this package does about it.
**Provided** names edom's equivalent (an upstream option's name is an alias of it through
the manifest's feature, design §8.7); **hard-coded** says what the package does instead, on
purpose; **out** says why there is nothing.

| Option or hook | Status | What edom does, or why not |
|---|---|---|
| `jinx-languages` | provided | `edom-jinx-languages`, the alias `jinx-languages` (R27) |
| `jinx-mode-hook`, `global-jinx-mode-hook` | provided | the core runs a mode's `MODE-hook` when `jinx-mode` or `global-jinx-mode` is turned on or off |
| `jinx-delay` | hard-coded | words are judged on the background poll, on a thread of their own (R10, R11), so no idle delay is needed to keep typing smooth |
| `jinx-save-languages` | hard-coded | nil: `jinx-languages` (the command) sets the setting; it is never written into the file as a local variable |
| `jinx-include-faces`, `jinx-exclude-faces` | hard-coded | the faces checked are fixed per kind of text: comments, strings and docstrings in code, plain and emphasised text in prose (R6) |
| `jinx-include-modes` | hard-coded | `global-jinx-mode` turns the mode on in every writable file buffer and `*scratch*` (R1) |
| `jinx-exclude-regexps` | hard-coded | URLs, mail addresses, words with digits and all-capital words are left out (R4, R5) |
| `jinx-camel-modes` | hard-coded | words are split at case changes in all code (R6), never in prose |
| `jinx-suggestion-distance` | hard-coded | 3: list words within that edit distance are offered (R16) |
| `jinx-menu-suggestions` | out | no context menu; corrections are offered by `jinx-correct` |

Totals: 2 provided, 7 hard-coded, 1 out (rows; the functions of R42 and R43 besides).

## 4. Behaviour

### Which buffers

- **R1.** `jinx-mode` MUST be on in a buffer iff it was set there by hand, or else
  `global-jinx-mode` is on and the buffer is not read-only, not a terminal, not a web page,
  not rendered, and visits a file or is named `*scratch*`.
- **R2.** `global-jinx-mode` MUST be on when the package is enabled. Setting it MUST forget
  every by-hand setting and clear the underlines of buffers where the mode is now off.
- **R3.** Turning `jinx-mode` off in a buffer MUST clear its underlines. The mode's message
  is `Jinx mode enabled|disabled in current buffer`, with ` (no spell checker)` when turned
  on without a checker.

### Which words

- **R4.** In a line, a token is a run without white space; a token containing `://`, or of
  the form `USER@HOST` with USER non-empty and HOST containing `.`, MUST be skipped whole.
- **R5.** A word MUST be skipped if it has an ASCII digit, has no alphabetic character, or
  is all capitals (apostrophes aside, at least one capital).
- **R6.** In code, words MUST be split where the case changes (`camelCase` → `camel`,
  `Case`; `HTTPServer` → `HTTP`, `Server`), and only words in text highlighted as comment,
  string or docstring are checked. In prose, only text with no face or a heading, comment,
  emphasis or strong face; Markdown inline code (between pairs of backticks on a line)
  counts as a string. In plain text, everything.
- **R7.** In code or highlighted prose whose syntax tree is not parsed yet, no words MUST be
  found (nothing is drawn or asked).
- **R8.** In the current buffer, while typing (evil insert state, or evil off), the word
  whose span contains point or ends at point MUST be left out.
- **R9.** Words of a line MUST be found once per (kind, line text, highlight spans) and kept
  in a cache of at most 4096 lines (cleared when full); the cache MUST give the same words
  as finding them afresh.

### Checking

- **R10.** On each `BackgroundPoll`, if the checker's serial changed, every verdict MUST be
  forgotten. Then each answer received is taken (answers for another language than the
  current are dropped). Then, with a checker, for each buffer in `jinx-mode` shown in a
  window, the words of its visible lines are found; misspelled ones (verdict wrong) are
  underlined, replacing its previous underlines; words with unknown verdicts are sent to
  the checker unless a request is already out.
- **R11.** The checker MUST be asked from a thread of its own (`edom-spell`), one request at
  a time, never from `BackgroundPoll` on the editor's thread; the editor is woken when the
  answer arrives. A buffer whose (revision, visible lines, skipped position) are unchanged
  since it was last fully judged MUST NOT be checked again.
- **R12.** Verdicts MUST be kept for the session; scrolling back costs no call.
- **R13.** Without a checker nothing MUST be checked or underlined.
- **R14.** Changing the language MUST forget every verdict.

### Commands

- **R15.** `jinx-correct` and `jinx-next`/`jinx-previous` without a checker MUST fail with
  `bad-input` `No spell checker (jinx)`. They judge the words they need at once, on the
  editor's thread.
- **R16.** `jinx-correct` MUST take, among the misspelled words of the visible lines of
  the first window showing the buffer (the whole buffer if none), the one containing point,
  else the nearest to point; with none, say `No misspelled word in visible text`. It
  prompts `Correct ‘WORD’: ` with, in this order: the checker's suggestions (duplicates
  removed); list words within edit distance 3 (Levenshtein, characters), nearest first,
  annotated `session`; `@WORD` and `@word` (lower case, if different), annotated
  `accept and save: personal`; `+WORD` and `+word`, annotated `accept: session`; and
  `WORD`, annotated `skip`. The order is kept.
- **R17.** Choosing `@X` (X non-empty) MUST add X to the personal words, write the words
  file, and say `“X” added to the personal word list`; `+X` adds X to the session words and
  says `“X” accepted for this session`; the word itself (or an empty answer) changes
  nothing. Any other choice MUST replace the word in one transaction (source `user`),
  keeping point after the word if it was after it, else at most at the end of the new
  text; if the word's text changed meanwhile, fail with `bad-input` `“WORD” has changed`.
- **R18.** `jinx-next` (`jinx-previous`) with count N ≥ 1 MUST move point to the start of
  the Nth misspelled word, in the whole buffer, after (before) point, coming round at the
  end (start). With none: `No misspelled word in buffer ‘NAME’`.
- **R19.** `jinx-languages` with a string argument MUST set `jinx-languages` to it;
  without, prompt `Jinx languages (CURRENT): ` with the checker's languages, sorted by use
  (list `spell-languages`); an empty answer changes nothing.

### The word list

- **R20.** The words file MUST be `jinx-words-file` (`~/` expanded) when set and not
  blank, else `spell-words` in the session's user data directory, else none (personal
  words then last for the session).
- **R21.** Reading MUST take at most 4 MiB, decode UTF-8 lossily, and take each line,
  trimmed, that is not empty and does not start with `#`. A missing file is an empty list;
  any other read error fails with `file-error` `Cannot read PATH: MESSAGE` (shown in the
  echo area when it happens on enable).
- **R22.** Writing MUST create the parent directories and write, privately (mode 0600),
  `# edom: words the spell checker accepts (jinx-correct's @).\n` and then every personal
  word, sorted, one per line. A failure: `file-error` `Cannot write PATH: MESSAGE`.
- **R23.** The file MUST be read on enable (when the setting is unset) and when
  `jinx-words-file` changes. The system's dictionary MUST never be written.

- **R25.** A personal word MUST read back as it was written: `spell_add_personal` (and
  `@X` at `jinx-correct`) MUST refuse, with `bad-input` `“X” cannot be a personal word`
  and nothing changed, a word that is empty, has white space at either end, contains a line
  break, or starts with `#`.
- **R26.** `jinx-correct` and `jinx-next`/`jinx-previous` MUST judge their words in the
  order they need them (`jinx-correct`: nearest to point first, as R16 chooses;
  `jinx-next`: after point, then round from the start; `jinx-previous` the reverse) and
  stop once the answer is known. They MUST ask the checker on the editor's thread about at
  most `JUDGE_NOW_MAX` (2000) words a call, in calls of at most 250; when the answer needs
  more, the words still unknown go to the checker's thread as R11's do, nothing moves or
  opens, and the command says `Still checking spelling; try again`.
- **R27.** Every language of `jinx-languages` MUST be used, as jinx uses them: a word is
  right if any language's checker has it (each language after the first is asked only about
  the words still wrong), and `jinx-correct`'s suggestions are each language's in turn,
  duplicates removed. An answer is for the languages it was asked in, and dropped if they
  have changed (R10).
- **R28.** Underlines MUST be kept only on the visible lines (R10): when a buffer's
  underlines are redrawn, those of lines no longer shown are dropped, and drawn again from
  the remembered verdicts (R12), with no call of the checker, when the lines are shown
  again.

### Settled cases

- **R29.** The word left out while typing (R8) MUST be exactly the one whose span
  `start..end` (characters) has `start < point <= end`: a word starting at point is
  checked.
- **R30.** `jinx-next` and `jinx-previous` MUST take a count below 1 (or none) as 1; with
  fewer than N misspelled words in the buffer (all of them judged), they go to the
  ((N − 1) mod count)th of them, in the order R26 gives.
- **R31.** A words file that could not be read (any error but missing, R21) MUST NOT be
  written over: `@X` writes only a file last read whole (or found missing); any other is
  read first, its words joined to the personal words, and if it still cannot be read
  `@X` adds X to the personal words for the session only and fails with `file-error`
  `Cannot write PATH: it could not be read, so it is left as it is`.
- **R32.** When `jinx-words-file` changes to a file that cannot be read, the setting is
  refused (`spec/packages/api.md#R24`) and the personal words MUST stay those of the old
  file.
- **R33.** The words file MUST be written atomically: a new file beside it, renamed over it
  (through a symbolic link, to the link's target), so a crash leaves the old file or the new
  one. A file that would be over 4 MiB MUST NOT be written (`file-error` `Cannot write
  PATH: the word list would be over 4 MiB`), since R21 could not read it back; the word
  stays for the session.
- **R34.** When `spell_add_personal`'s write fails, the word MUST stay a personal word in
  memory (right for the session, and written with the next write that succeeds), and the
  error is returned; `jinx-correct` then says the error, not R17's message.
- **R35.** A checker's thread that ends without an answer (it panicked) MUST NOT stop later
  requests: the request is taken as answered with no verdicts, and the next poll may ask
  again.
- **R36.** A request (R11) MUST carry each word once: from a poll, the unknown words of one
  buffer's visible lines (other buffers' wait for a later poll); from a command (R26), the
  words it still needs. While one is out, no other is made.

### Found in the third pass

- **R37.** An answer (R11) MUST be taken only if the checker that gave it is still the
  checker (its serial when the request was made is the current serial) and its languages
  are still the languages; any other answer is dropped, though it still ends the request
  (R36), so a verdict of a replaced checker never outlives R10's forgetting.
- **R38.** `@X` MUST NOT lose what another writer put in the words file after it was last
  read: before writing, a file whose modification time or length differs from those of the
  last read (or one found missing then and present now) is read again, and what is written
  is its words now, plus the words `@` added since the last read, plus X. A word removed
  from the file by hand since then stays removed. If the file cannot be read then, R31
  holds.
- **R39.** Only the first `LONG_LINE` (4,096, `spec/engine/rendering.md#R82`) characters
  of a line MUST be read, cached or checked, by a poll or a command; a word that crosses the
  cut is left out. So a poll costs the editor's thread at most rows × 4,096 characters a
  buffer, the cache (R9) holds at most 4,096 × 4,096 characters, and a request (R36)
  carries at most what those lines hold.
- **R40.** A concealed buffer (the minibuffer of a secret prompt,
  `spec/input/minibuffer.md#R43`, `#R86`) MUST NOT be read by the package: it is never in
  `jinx-mode`, no poll finds its words, and `jinx-correct`, `jinx-next` and
  `jinx-previous` run in it fail with `bad-input` `Spelling is not checked in a secret`
  before any word is found or any checker asked.

### Lifecycle

- **R24.** Disabling MUST clear every underline and take its commands; settings are kept
  and apply again when it is enabled.

### Hardening, third pass (2026-11-22)

- **R41.** Words MUST be compared in one Unicode normalization form: a word in the buffer,
  a personal word and a session word are each taken in NFC before they are looked up or
  written (R25), so that `café` written NFD (as macOS file names and text pasted from
  them often are) and the NFC `café` added with `@` are one word, and the words file holds
  each word once.

### Functions (audit, 2026-11-30)

- **R42.** `edom-jinx-word-valid-p` MUST take one string and give `t` when the word is
  right as R27 and the lists judge it (a listed word, or its capitalised form, R41's
  normalization), `nil` (false) when wrong; a verdict already known is given without asking
  the checker, and one asked is kept as a poll's would be (R12). Without a checker it MUST
  fail with R15's error; another shape of arguments with `bad-input`. It changes nothing in
  the buffer (`pure`).
- **R43.** `edom-jinx-personal-words` MUST give the personal words, sorted, as a list of
  strings (nil when there are none), and take no arguments.

## 5. State and persistence

In memory: the checker serial, `global-jinx-mode`, by-hand modes per buffer, personal and
session words, verdicts, per-buffer last-judged keys, the line cache, the answer inbox,
whether a request is out (and for which checker serial and languages, R37), which words
file was last read whole (R31) with its modification time and length then, and the words
`@` added since (R38).

Verdicts and personal and session words are not bounded in number (one entry per distinct
word judged or accepted, for the session).

On disk: the words file (R20 to R22). Grammar:

```
file   = { line "\n" }
line   = comment | word | blank
comment = "#" { any }
word   = any non-blank text, trimmed
```

The first line written is the header `# edom: words the spell checker accepts
(jinx-correct's @).`; it is a comment when read. An unreadable file (other than missing)
leaves the personal words as they were (empty on a first read), reports R21's error, and
is not written over (R31). A
hand-edited word with white space inside it is read as one word; a line starting `#` is a
comment, so no personal word may start with `#` (R25).

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `bad-input` | `No spell checker (jinx)` | R15, R42 |
| `bad-input` | `edom-jinx-word-valid-p takes one string, the word`, `edom-jinx-personal-words takes no arguments` | R42, R43 |
| `bad-input` | `“WORD” has changed` | R17 |
| `bad-input` | `“X” cannot be a personal word` | R25 |
| `bad-input` | `Spelling is not checked in a secret` | R40 |
| (echo area) | `Still checking spelling; try again` | R26 |
| `file-error` | `Cannot read PATH: MESSAGE` | R21 |
| `file-error` | `Cannot write PATH: MESSAGE` | R22 |
| `file-error` | `Cannot write PATH: it could not be read, so it is left as it is` | R31 |
| `file-error` | `Cannot write PATH: the word list would be over 4 MiB` | R33 |
| (echo area) | `No misspelled word in visible text`, `No misspelled word in buffer ‘NAME’` | R16, R18 |

## 7. Security

Runs as `jinx`. It reads and writes only the words file, through the broker, the file
written private (0600) and atomically (R33). Buffer text goes only to the checker the front
end gave (the system's, in process). It runs no programs and reaches no network.

- **The words file's path** is a setting only the owner sets: a guarded package cannot set
  another package's settings (`spec/security/principals.md#R17`), so no package can point
  the writer at another file. The owner's path is followed through symbolic links (R33).
- **The words file's content** (hand-edited, or another tool's) is data only: at most
  4 MiB read (R21), lossy UTF-8, one word a line; nothing in it is evaluated, and a file
  that fails to read is never written over (R31).
- **Buffer text** of a file opened from a malicious repository reaches only the checker,
  in at most one request at a time (R11, R36); the editor's thread judges at most 2000 words
  a command (R26), and reads at most `LONG_LINE` characters of a line (R39), so a
  minified file's one long line costs no more than a short one.
- **A secret being typed** is never read, checked or shown in a prompt (R40): `M-$` is in
  `global`, so it is reachable from a secret prompt's minibuffer.
- **Another writer of the words file** (the owner editing it in a buffer, a dotfiles sync)
  never loses its words to `@X` (R38).

## 8. Performance

- **P1.** `BackgroundPoll` MUST NOT call the checker (R11); finding words of unchanged lines
  is a cache lookup (R9). The cache test checks that after an edit that moves every line
  and changes one, only the new and the changed line are scanned.
- **P2.** `jinx-correct`, `]s` and `[s` call the checker on the editor's thread about at
  most 2000 words a call (R26), which bounds the call by the checker's time for 2000 words;
  that time is not measured yet (`bracket_s_judges_a_bounded_number_of_words_on_the_editors_thread`
  checks the count).
- **P3.** `jinx-next`, `jinx-previous`, and `jinx-correct` in a buffer no window shows, find
  the words of the whole buffer on the editor's thread (`words_in` over every line, with its
  syntax highlighting), which is not bounded by R26; not measured (D2).

## 9. Conformance

Tests in `tests/jinx.rs` (T) and unit tests in `src/lib.rs` (U).

| Rule | Test |
|---|---|
| R1 | T `the_toggle_and_the_modes_where_it_is_on` |
| R2 | T `the_toggle_and_the_modes_where_it_is_on` |
| R3 | T `the_toggle_and_the_modes_where_it_is_on`, `the_toggle_says_what_it_did` |
| R4 | U `words_leave_out_what_jinx_leaves_out` |
| R5 | U `words_leave_out_what_jinx_leaves_out` |
| R6 | U `code_is_checked_in_comments_and_strings_only_and_camel_case_by_parts`, `markup_leaves_out_code_and_commands`; T `code_is_checked_in_comments_and_strings_only` |
| R7 | unchecked |
| R8 | U `the_word_being_typed_is_left_alone` |
| R9 | U `line_words_from_the_cache_are_the_words_found_afresh` |
| R10 | T `misspelled_words_of_what_the_window_shows_are_underlined_off_the_editors_thread`, `only_the_lines_a_wrapping_window_shows_are_checked` |
| R11 | T `misspelled_words_of_what_the_window_shows_are_underlined_off_the_editors_thread` |
| R12 | T `misspelled_words_of_what_the_window_shows_are_underlined_off_the_editors_thread` |
| R13 | T `without_a_checker_nothing_is_checked` |
| R14 | T `the_package_disables_and_comes_back_with_its_settings` |
| R15 | T `without_a_checker_nothing_is_checked` (no prompt opens), `the_commands_without_a_checker_fail_with_bad_input`, `bracket_s_judges_a_bounded_number_of_words_on_the_editors_thread` |
| R16 | T `z_equals_offers_corrections_and_replaces_the_word`, `words_are_accepted_for_the_session_or_into_the_word_list`; U `distances` (the distance) |
| R17 | T `z_equals_offers_corrections_and_replaces_the_word`, `words_are_accepted_for_the_session_or_into_the_word_list`; `has changed` unchecked |
| R18 | T `bracket_s_goes_to_the_next_and_previous_misspelling`; U `distances` (R16's distance) |
| R19 | T `a_word_any_language_has_is_right` (with an argument); the prompt unchecked |
| R20 | T `words_are_accepted_for_the_session_or_into_the_word_list` (setting); the user-data default unchecked |
| R21 | T `words_are_accepted_for_the_session_or_into_the_word_list`, `a_personal_word_that_would_not_read_back_is_refused` (read back); limits and errors unchecked |
| R22 | T `words_are_accepted_for_the_session_or_into_the_word_list` (mode 0600, the word), `a_personal_word_that_would_not_read_back_is_refused` |
| R23 | unchecked |
| R24 | T `the_package_disables_and_comes_back_with_its_settings` |
| R25 | T `a_personal_word_that_would_not_read_back_is_refused` |
| R26 | T `bracket_s_judges_a_bounded_number_of_words_on_the_editors_thread`; `jinx-correct`'s order checked by `words_are_accepted_for_the_session_or_into_the_word_list` (nearest) |
| R27 | T `a_word_any_language_has_is_right` |
| R28 | T `misspelled_words_of_what_the_window_shows_are_underlined_off_the_editors_thread` (shown again without a new call) |
| P1 | U `line_words_from_the_cache_are_the_words_found_afresh` |
| P2 | T `bracket_s_judges_a_bounded_number_of_words_on_the_editors_thread` (the count; the time unmeasured) |

| R29 | U `the_word_being_typed_is_left_alone` (a word ending at point; a word starting at point unchecked) |
| R30 | unchecked |
| R31 | T `an_unreadable_words_file_is_never_written_over` |
| R32 | T `a_words_file_that_cannot_be_read_keeps_the_old_words` |
| R33 | T `a_words_file_over_4_mib_is_not_written_and_a_failed_write_keeps_the_word` (atomicity is `core/src/fs.rs`'s `write_private`) |
| R34 | T `an_unreadable_words_file_is_never_written_over`, `a_words_file_over_4_mib_is_not_written_and_a_failed_write_keeps_the_word` |
| R35 | T `a_checker_that_panics_does_not_stop_checking` |
| R36 | unchecked |
| R37 | unchecked |
| R38 | `a_word_added_keeps_words_written_to_the_list_since` |
| R39 | unchecked |
| R40 | `tests/jinx.rs::a_secret_being_typed_goes_to_no_checker` |
| R41 | `src/lib.rs::tests::a_personal_word_is_one_word_in_either_unicode_form` |
| R42, R43 | `tests/jinx.rs::a_word_and_the_personal_words_are_asked_by_name` |
| P3 | unchecked |

Unchecked: R7, R17's `has changed`, R19's prompt, R20's default, R21's
limits and errors, R23, R30, R36, R37 to R40, P2's time, P3; in part: R29.

Third pass (2026-11-22): R41 checked in the fourth round.

### Tests to tag

None: every test cited above carries its `// spec:` comment.

## 10. Divergences

Past bugs and the rules that now hold them (decision 0156): a personal word starting with
`#`, or with white space at an end, was written and read back as a comment or another word
(R25); only the first language of `jinx-languages` was used (R27); `z =` and `]s` judged a
whole buffer on the editor's thread (R26).

- **D1** (resolved). R31, R32: the personal words were emptied before the file was read,
  so after a read error the next `@X` wrote over the unreadable file. The file is now read
  whole before anything is replaced, and `@X` writes only a file last read whole
  (`an_unreadable_words_file_is_never_written_over`,
  `a_words_file_that_cannot_be_read_keeps_the_old_words`).
- **D2.** P3 (unsure whether to bound): `jinx-next`/`jinx-previous` find the words of every
  line on the editor's thread, and `jinx-correct` too in a buffer no window shows. Left: a
  bound would make `]s` miss misspellings far away, which is a choice for the owner.
- **D3** (resolved). R33: a write over 4 MiB was not refused; it is now, the word kept for
  the session, and a failed write keeps the word too (R34;
  `a_words_file_over_4_mib_is_not_written_and_a_failed_write_keeps_the_word`).
- **D4** (resolved). R35: a checker that panicked on its thread left `asking` true for the
  session. The thread now catches the panic and answers with no verdicts
  (`a_checker_that_panics_does_not_stop_checking`).

Found in the third pass (2026-11-21); the rules stand, the code is to follow.

- **D5.** R37: `Answer` (`lib.rs:127` to `:135`) carries the languages but not the
  checker's serial; `spell_poll` (`lib.rs:692` to `:715`) forgets the verdicts when the
  serial changed and then takes an answer the old checker gave to a request made before the
  change, keeping its verdicts for the session.
- **D6: resolved on 2026-11-22 (branch `data-and-packages`).** `spell_add_personal` reads
  the file again before every write and keeps its words (a read of at most 4 MiB, at the
  owner's `@`). The text as found:
- **D6.** R38: `spell_add_personal` reads the file again only when the path differs from the
  last read (`lib.rs:603` to `:617`); a file changed since (words added by hand in a buffer,
  or by another tool, or a file created where none was) is written over with the words in
  memory, losing the others. The file's modification time and length are not kept.
- **D7.** R39: `line_words` copies the whole line (`lib.rs:298` to `:302`,
  `buf.substring(start, end)`), the cache keys on the whole line (`lib.rs:273` to `:285`),
  and `words_of_line` scans all of it, on the editor's thread at each poll whose key
  changed (each keystroke in the buffer); a line of megabytes costs that every key, and the
  cache may hold 4,096 such lines.
- **D8 (security).** Resolved (security round 3, SEC-0137): the poll skips a concealed buffer, and `jinx_correct` and `jinx_next` refuse one with `Spelling is not checked in a secret`. Tested: `tests/jinx.rs::a_secret_being_typed_goes_to_no_checker`. As first found: R40: neither `jinx_correct` (`lib.rs:756` to `:790`) nor `jinx_next`
  (`lib.rs:842` to `:846`) checks `Buffer::is_concealed`. `M-$` typed in a secret prompt's
  minibuffer (the current buffer then, `core/src/minibuffer.rs:895`) finds the secret's
  words and asks the system's checker about them on the editor's thread
  (`spell_first_misspelled`, `lib.rs:1069`), or hands them to the `edom-spell` thread;
  the prompt it would open then fails (a prompt is open), but the checker has had them.
  `jinx-next` from evil's normal state there does the same.

Found in the third pass of 2026-11-22, by reading the code; the rule stands, the code is
to follow:

- **D9 (R41).** Resolved (fourth round): the personal and session lists hold words in NFC (`edom_api::nfc`), a word of the text is looked up in NFC, and `@` stores the NFC form, so an NFD word is the personal word it spells and no second spelling is written. As found: `listed` looks words up as they are (`src/lib.rs:491`,
  `personal.contains(w)`), and `spell_add_personal` stores the word as typed: an NFD word
  is flagged though its NFC form is a personal word, and `@` on it adds a second spelling
  to the file. Not serious.
