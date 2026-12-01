//! An exported search edited and written back (PICK-0014): edits in two files, a line
//! changed on disk since the export, throwing edits away, deleting a file line, and the
//! guards on the `file:line:` prefixes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{BufferId, Editor, FakeRun, KeyOutcome, MemFs, MemProcesses, TxnSource};
use edom_test_support::{keys, type_str};

const MAIN_RS: &str = "fn main() {\n    helper();\n}\n";
const LIB_RS: &str = "pub fn helper() {}\n// helper again\n";

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

fn editor() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/src/main.rs", MAIN_RS);
    fs.add_file("/home/me/proj/src/lib.rs", LIB_RS);
    let processes = Arc::new(MemProcesses::new());
    processes.program("rg", |_| {
        FakeRun::prints(
            "./src/main.rs\x002:5:    helper();\n\
             ./src/lib.rs\x001:8:pub fn helper() {}\n\
             ./src/lib.rs\x002:4:// helper again\n",
        )
    });
    let mut ed = edom_dist::editor_with(crate::packages());
    ed.set_file_system(fs.clone());
    ed.set_process_runner(processes);
    ed.set_evil(true);
    ed.set_search_debounce(Duration::ZERO);
    (ed, fs)
}

/// Search for `helper` and export the matches; the export is current, in normal state.
fn export(ed: &mut Editor) -> BufferId {
    ed.search_directory("/home/me/proj").unwrap();
    type_str(ed, "helper");
    let started = Instant::now();
    while !ed.picker_settled() {
        assert!(started.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(1));
        ed.poll_background();
    }
    assert_eq!(keys(ed, "C-c C-e"), ran("embark-export"));
    let buffer = ed.current_buffer();
    assert_eq!(
        ed.text(),
        "Search proj helper\n\
         src/main.rs:2:    helper();\n\
         src/lib.rs:1:pub fn helper() {}\n\
         src/lib.rs:2:// helper again\n"
    );
    keys(ed, "ESC");
    buffer
}

/// Put point on line `line` of the export (0 is the header), at its start.
fn to_line(ed: &mut Editor, buffer: BufferId, line: usize) {
    let at = ed.buffer(buffer).unwrap().line_start(line);
    ed.set_point(buffer, at).unwrap();
}

fn file(fs: &MemFs, path: &str) -> String {
    String::from_utf8(fs.file(path).expect("the file")).unwrap()
}

fn job(ed: &Editor, buffer: BufferId) -> Option<String> {
    ed.buffer_job(buffer).map(|job| job.text)
}

// spec: input/minibuffer#R63, input/minibuffer#R64, input/minibuffer#R65, packages/wgrep#R1
// spec: packages/wgrep#R4, packages/wgrep#R5, packages/wgrep#R7, packages/wgrep#R8
// spec: packages/wgrep#R11
#[test]
fn edits_in_two_files_are_written_back_one_undo_step_per_file() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    assert!(!ed.buffer(buffer).unwrap().is_read_only(), "editable");
    // With evil: change a word on the first match, append to the third.
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "f h c w");
    type_str(&mut ed, "assist");
    keys(&mut ed, "ESC");
    to_line(&mut ed, buffer, 3);
    keys(&mut ed, "A");
    type_str(&mut ed, " (twice)");
    keys(&mut ed, "ESC");
    assert_eq!(
        ed.text(),
        "Search proj helper\n\
         src/main.rs:2:    assist();\n\
         src/lib.rs:1:pub fn helper() {}\n\
         src/lib.rs:2:// helper again (twice)\n"
    );
    assert_eq!(job(&ed, buffer).as_deref(), Some("wgrep: 2 edited"));
    // The search is not run again over the edits.
    assert!(matches!(keys(&mut ed, "g r"), KeyOutcome::Failed { .. }));

    assert_eq!(keys(&mut ed, "Z Z"), ran("wgrep-finish-edit"));
    assert_eq!(ed.message(), Some("wgrep: applied 2 lines in 2 files"));
    assert_eq!(
        file(&fs, "/home/me/proj/src/main.rs"),
        "fn main() {\n    assist();\n}\n"
    );
    assert_eq!(
        file(&fs, "/home/me/proj/src/lib.rs"),
        "pub fn helper() {}\n// helper again (twice)\n"
    );
    assert_eq!(job(&ed, buffer), None, "nothing is pending");
    // One undo step in each file's buffer.
    let main = ed.find_file_buffer("/home/me/proj/src/main.rs").unwrap();
    ed.switch_to_buffer(main).unwrap();
    keys(&mut ed, "u");
    assert_eq!(ed.text(), MAIN_RS);
    let lib = ed.find_file_buffer("/home/me/proj/src/lib.rs").unwrap();
    ed.switch_to_buffer(lib).unwrap();
    keys(&mut ed, "u");
    assert_eq!(ed.text(), LIB_RS);
}

// spec: input/minibuffer#R63, input/minibuffer#R64, input/minibuffer#R65, packages/wgrep#R7
// spec: packages/wgrep#R10, packages/wgrep#R11
#[test]
fn a_line_changed_since_the_export_is_skipped_marked_and_reported() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "A");
    type_str(&mut ed, " // a");
    keys(&mut ed, "ESC");
    to_line(&mut ed, buffer, 2);
    keys(&mut ed, "A");
    type_str(&mut ed, " // b");
    keys(&mut ed, "ESC");
    // Someone changes lib.rs's first line meanwhile.
    fs.add_file(
        "/home/me/proj/src/lib.rs",
        "pub fn helper(x: u8) {}\n// helper again\n",
    );
    keys(&mut ed, "C-c C-c");
    assert_eq!(
        ed.message(),
        Some("wgrep: applied 1 line in 1 file; skipped 1 that changed since the export (marked)")
    );
    assert_eq!(
        file(&fs, "/home/me/proj/src/main.rs"),
        "fn main() {\n    helper(); // a\n}\n"
    );
    assert_eq!(
        file(&fs, "/home/me/proj/src/lib.rs"),
        "pub fn helper(x: u8) {}\n// helper again\n"
    );
    let conflict = ed
        .ranges(buffer)
        .iter()
        .find(|r| r.face.as_deref() == Some("wgrep-conflict"))
        .expect("the skipped line is marked")
        .clone();
    let line = ed.buffer(buffer).unwrap().line_of(conflict.start);
    assert_eq!(line, 2);
}

// spec: input/minibuffer#R63, input/minibuffer#R64, input/minibuffer#R65, packages/wgrep#R4
// spec: packages/wgrep#R6, packages/wgrep#R14, packages/wgrep#R15
#[test]
fn abort_restores_the_exported_text() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    let before = ed.text();
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "f h c w");
    type_str(&mut ed, "zzz");
    keys(&mut ed, "ESC");
    to_line(&mut ed, buffer, 3);
    keys(&mut ed, "C-c C-d");
    assert_eq!(job(&ed, buffer).as_deref(), Some("wgrep: 2 edited"));
    assert_eq!(keys(&mut ed, "Z Q"), ran("wgrep-abort-changes"));
    assert_eq!(ed.text(), before);
    assert_eq!(job(&ed, buffer), None);
    assert!(ed.ranges(buffer).is_empty(), "no line is to be deleted");
    keys(&mut ed, "Z Z");
    assert_eq!(ed.message(), Some("wgrep: no changes"));
    assert_eq!(file(&fs, "/home/me/proj/src/main.rs"), MAIN_RS);
}

// spec: core/text#R28, core/text#R29, core/text#R30, input/minibuffer#R63, input/minibuffer#R64
// spec: input/minibuffer#R65, packages/wgrep#R1, packages/wgrep#R2, packages/wgrep#R3
// spec: packages/wgrep#R7, packages/wgrep#R9, packages/wgrep#R10, packages/wgrep#R13
// spec: packages/wgrep#R15
#[test]
fn prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    // Undo does not take the guards away.
    keys(&mut ed, "u u");
    // `x` on the prefix and `dd` leave the prefix; `dd` empties the text.
    to_line(&mut ed, buffer, 2);
    keys(&mut ed, "x");
    keys(&mut ed, "d d");
    // `cc` on the third line types after its prefix.
    to_line(&mut ed, buffer, 3);
    keys(&mut ed, "c c");
    type_str(&mut ed, "// new");
    keys(&mut ed, "ESC");
    assert_eq!(
        ed.text(),
        "Search proj helper\n\
         src/main.rs:2:    helper();\n\
         src/lib.rs:1:\n\
         src/lib.rs:2:// new\n"
    );
    // The first line's file line is deleted instead of emptied.
    to_line(&mut ed, buffer, 1);
    assert_eq!(keys(&mut ed, "C-c C-d"), ran("wgrep-mark-deletion"));
    keys(&mut ed, "Z Z");
    assert_eq!(ed.message(), Some("wgrep: applied 3 lines in 2 files"));
    assert_eq!(file(&fs, "/home/me/proj/src/main.rs"), "fn main() {\n}\n");
    assert_eq!(file(&fs, "/home/me/proj/src/lib.rs"), "\n// new\n");
    // The deleted line has left the list.
    assert_eq!(
        ed.text(),
        "Search proj helper\nsrc/lib.rs:1:\nsrc/lib.rs:2:// new\n"
    );
    // RET still leads to the right lines.
    to_line(&mut ed, buffer, 2);
    keys(&mut ed, "RET");
    let lib = ed.find_file_buffer("/home/me/proj/src/lib.rs").unwrap();
    assert_eq!(ed.current_buffer(), lib);
    assert_eq!(ed.point(), 4, "the match's column on the second line");
}

// spec: input/minibuffer#R63, input/minibuffer#R64, input/minibuffer#R65, packages/wgrep#R17
#[test]
fn disabled_the_export_is_a_read_only_list() {
    let (mut ed, _) = editor();
    ed.package_disable("edom-wgrep").unwrap();
    ed.search_directory("/home/me/proj").unwrap();
    type_str(&mut ed, "helper");
    let started = Instant::now();
    while !ed.picker_settled() {
        assert!(started.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(1));
        ed.poll_background();
    }
    keys(&mut ed, "C-c C-e ESC");
    let buffer = ed.current_buffer();
    assert!(ed.buffer(buffer).unwrap().is_read_only());
    let before = ed.text();
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "x");
    assert_eq!(ed.text(), before);
}

/// Edit the first match (main.rs) and the third (lib.rs's second line).
fn edit_two_files(ed: &mut Editor, buffer: BufferId) {
    to_line(ed, buffer, 1);
    keys(ed, "A");
    type_str(ed, " // a");
    keys(ed, "ESC");
    to_line(ed, buffer, 3);
    keys(ed, "A");
    type_str(ed, " // b");
    keys(ed, "ESC");
    assert_eq!(job(ed, buffer).as_deref(), Some("wgrep: 2 edited"));
}

fn failed(outcome: KeyOutcome) -> String {
    match outcome {
        KeyOutcome::Failed { error, .. } => error.message,
        other => panic!("not a failure: {other:?}"),
    }
}

// spec: packages/wgrep#R18, packages/wgrep#R19
#[test]
fn an_edit_that_fails_applies_nothing_and_takes_back_what_was_made() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    edit_two_files(&mut ed, buffer);
    // main.rs comes after lib.rs, and its buffer refuses edits.
    let main = ed.visit_file("/home/me/proj/src/main.rs").unwrap();
    ed.set_buffer_read_only(main, true).unwrap();
    ed.switch_to_buffer(buffer).unwrap();
    let message = failed(keys(&mut ed, "Z Z"));
    assert!(message.starts_with("wgrep: nothing applied: "), "{message}");
    assert_eq!(file(&fs, "/home/me/proj/src/lib.rs"), LIB_RS);
    assert_eq!(file(&fs, "/home/me/proj/src/main.rs"), MAIN_RS);
    let lib = ed.find_file_buffer("/home/me/proj/src/lib.rs").unwrap();
    assert_eq!(ed.buffer(lib).unwrap().text(), LIB_RS, "taken back");
    assert!(!ed.buffer(lib).unwrap().is_modified());
    assert_eq!(job(&ed, buffer).as_deref(), Some("wgrep: 2 edited"));
    // Once main.rs takes edits, both are applied: nothing was seen as a conflict.
    ed.set_buffer_read_only(main, false).unwrap();
    keys(&mut ed, "Z Z");
    assert_eq!(ed.message(), Some("wgrep: applied 2 lines in 2 files"));
}

// spec: packages/wgrep#R18, packages/wgrep#R20, packages/wgrep#R24
#[test]
fn a_save_that_fails_keeps_what_was_saved_and_takes_back_the_rest() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    edit_two_files(&mut ed, buffer);
    // lib.rs is saved first; main.rs is write-protected once its buffer is open.
    let main = ed.visit_file("/home/me/proj/src/main.rs").unwrap();
    fs.set_mode("/home/me/proj/src/main.rs", 0o444);
    ed.switch_to_buffer(buffer).unwrap();
    let message = failed(keys(&mut ed, "Z Z"));
    assert!(
        message.starts_with("wgrep: applied 1 line in 1 file; could not save "),
        "{message}"
    );
    assert!(
        message.ends_with("; its edits were not applied"),
        "{message}"
    );
    assert_eq!(
        file(&fs, "/home/me/proj/src/lib.rs"),
        "pub fn helper() {}\n// helper again // b\n"
    );
    assert_eq!(file(&fs, "/home/me/proj/src/main.rs"), MAIN_RS);
    assert_eq!(ed.buffer(main).unwrap().text(), MAIN_RS, "taken back");
    assert!(!ed.buffer(main).unwrap().is_modified());
    // What was saved counts as applied: only main.rs's line is pending.
    assert_eq!(job(&ed, buffer).as_deref(), Some("wgrep: 1 edited"));
    fs.set_mode("/home/me/proj/src/main.rs", 0o644);
    keys(&mut ed, "Z Z");
    assert_eq!(ed.message(), Some("wgrep: applied 1 line in 1 file"));
    assert_eq!(
        file(&fs, "/home/me/proj/src/main.rs"),
        "fn main() {\n    helper(); // a\n}\n"
    );
}

// spec: packages/wgrep#R6, packages/wgrep#R12, packages/wgrep#R15
#[test]
fn finishing_in_insert_state_goes_to_normal_and_the_commands_say_what_they_did() {
    let (mut ed, _) = editor();
    let scratch = ed.current_buffer();
    let buffer = export(&mut ed);
    to_line(&mut ed, buffer, 1);
    assert_eq!(keys(&mut ed, "C-c C-d"), ran("wgrep-mark-deletion"));
    assert_eq!(
        ed.message(),
        Some("wgrep: the file line is deleted when the edits are applied")
    );
    keys(&mut ed, "C-c C-d");
    assert_eq!(ed.message(), Some("wgrep: not deleted"));
    to_line(&mut ed, buffer, 0);
    assert_eq!(failed(keys(&mut ed, "C-c C-d")), "No line here");
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "A");
    type_str(&mut ed, " // c");
    keys(&mut ed, "C-c C-c");
    assert_eq!(ed.message(), Some("wgrep: applied 1 line in 1 file"));
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
    // Not an export: the error.
    ed.switch_to_buffer(scratch).unwrap();
    let error = ed.run_command("wgrep-finish-edit", None);
    assert_eq!(failed(error), "This buffer is not an editable export");
}

// spec: packages/wgrep#R5
#[test]
fn edits_pending_refuse_g_r_with_a_reason() {
    let (mut ed, _) = editor();
    let buffer = export(&mut ed);
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "A");
    type_str(&mut ed, "!");
    keys(&mut ed, "ESC");
    let message = failed(keys(&mut ed, "g r"));
    assert!(
        message.contains("1 edited line not applied: C-c C-c applies, C-c C-k throws them away"),
        "{message}"
    );
}

/// An editor with `files` and an `rg` that prints `found` whatever it is asked.
fn editor_with(files: &[(&str, &str)], found: &str) -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    for (path, text) in files {
        fs.add_file(format!("/home/me/proj/{path}"), text);
    }
    let processes = Arc::new(MemProcesses::new());
    let found = found.to_owned();
    processes.program("rg", move |_| FakeRun::prints(found.clone()));
    let mut ed = edom_dist::editor_with(crate::packages());
    ed.set_file_system(fs.clone());
    ed.set_process_runner(processes);
    ed.set_evil(true);
    ed.set_search_debounce(Duration::ZERO);
    (ed, fs)
}

/// Search for `input` and export what `rg` found; the export is current, in normal state.
fn export_found(ed: &mut Editor, input: &str) -> BufferId {
    ed.search_directory("/home/me/proj").unwrap();
    type_str(ed, input);
    let started = Instant::now();
    while !ed.picker_settled() {
        assert!(started.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(1));
        ed.poll_background();
    }
    assert_eq!(keys(ed, "C-c C-e"), ran("embark-export"));
    keys(ed, "ESC");
    ed.current_buffer()
}

/// Replace the text of line `line` of the export (0 is the header) after its prefix.
fn retype(ed: &mut Editor, buffer: BufferId, line: usize, prefix: usize, text: &str) {
    let leaf = ed.buffer(buffer).unwrap();
    let start = leaf.line_start(line) + prefix;
    let end = leaf.line_end(line);
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(start, end)?;
        rec.insert(start, text)
    })
    .unwrap();
}

fn insert_at(ed: &mut Editor, buffer: BufferId, pos: usize, text: &str) {
    ed.edit(buffer, TxnSource::User, None, |rec| rec.insert(pos, text))
        .unwrap();
}

// spec: packages/wgrep#R22
#[test]
fn two_changes_of_one_target_line_are_both_skipped_unless_they_are_the_same() {
    // Two references on one line give two lines of the export for it.
    let found = "./a.txt\x001:1:foo foo\n./a.txt\x001:5:foo foo\n";
    let (mut ed, fs) = editor_with(&[("a.txt", "foo foo\nbelow\n")], found);
    let buffer = export_found(&mut ed, "foo");
    assert_eq!(
        ed.text(),
        "Search proj foo\na.txt:1:foo foo\na.txt:1:foo foo\n"
    );
    let prefix = "a.txt:1:".chars().count();
    retype(&mut ed, buffer, 1, prefix, "bar foo");
    retype(&mut ed, buffer, 2, prefix, "foo bar");
    keys(&mut ed, "Z Z");
    assert_eq!(
        ed.message(),
        Some("wgrep: applied 0 lines in 0 files; skipped 2 that changed since the export (marked)")
    );
    assert_eq!(file(&fs, "/home/me/proj/a.txt"), "foo foo\nbelow\n");
    // A deletion and an edit of the line: neither, and the line below is not touched.
    retype(&mut ed, buffer, 2, prefix, "foo foo");
    to_line(&mut ed, buffer, 2);
    keys(&mut ed, "C-c C-d");
    keys(&mut ed, "Z Z");
    assert_eq!(file(&fs, "/home/me/proj/a.txt"), "foo foo\nbelow\n");
    // The same edit twice: applied once, counted once.
    to_line(&mut ed, buffer, 2);
    keys(&mut ed, "C-c C-d");
    retype(&mut ed, buffer, 2, prefix, "bar foo");
    keys(&mut ed, "Z Z");
    assert_eq!(ed.message(), Some("wgrep: applied 1 line in 1 file"));
    assert_eq!(file(&fs, "/home/me/proj/a.txt"), "bar foo\nbelow\n");
}

// spec: packages/wgrep#R7
#[test]
fn deleting_the_first_line_of_a_file_takes_its_line_end() {
    let found = "./a.txt\x001:1:one\n";
    let (mut ed, fs) = editor_with(&[("a.txt", "one\ntwo\n")], found);
    let buffer = export_found(&mut ed, "one");
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "C-c C-d");
    keys(&mut ed, "Z Z");
    assert_eq!(ed.message(), Some("wgrep: applied 1 line in 1 file"));
    assert_eq!(file(&fs, "/home/me/proj/a.txt"), "two\n");
}

/// A file of three like lines, the second found: its text is also the line above's and
/// below's.
const LIKE: &str = "xxx\nxxx\nxxx\n";

// spec: packages/wgrep#R23, packages/wgrep#R13
#[test]
fn a_place_moves_with_the_edits_made_to_its_target_since_the_export() {
    let found = "./a.txt\x002:1:xxx\n";
    let prefix = "a.txt:2:".chars().count();
    // Open before the export.
    let (mut ed, fs) = editor_with(&[("a.txt", LIKE)], found);
    let a = ed.visit_file("/home/me/proj/a.txt").unwrap();
    let buffer = export_found(&mut ed, "xxx");
    insert_at(&mut ed, a, 0, "y\n");
    ed.switch_to_buffer(buffer).unwrap();
    retype(&mut ed, buffer, 1, prefix, "z");
    keys(&mut ed, "Z Z");
    assert_eq!(ed.message(), Some("wgrep: applied 1 line in 1 file"));
    assert_eq!(file(&fs, "/home/me/proj/a.txt"), "y\nxxx\nz\nxxx\n");
    // RET leads to where the line is now.
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.buffer(a).unwrap().line_of(ed.point()), 2);

    // Opened after the export: followed from then on.
    let (mut ed, fs) = editor_with(&[("a.txt", LIKE)], found);
    let buffer = export_found(&mut ed, "xxx");
    let a = ed.visit_file("/home/me/proj/a.txt").unwrap();
    insert_at(&mut ed, a, 0, "y\n");
    ed.switch_to_buffer(buffer).unwrap();
    retype(&mut ed, buffer, 1, prefix, "z");
    keys(&mut ed, "Z Z");
    assert_eq!(file(&fs, "/home/me/proj/a.txt"), "y\nxxx\nz\nxxx\n");
}

// spec: packages/wgrep#R23
#[test]
fn a_place_whose_line_was_deleted_since_the_export_is_a_conflict() {
    let found = "./a.txt\x002:1:xxx\n";
    let (mut ed, fs) = editor_with(&[("a.txt", LIKE)], found);
    let a = ed.visit_file("/home/me/proj/a.txt").unwrap();
    let buffer = export_found(&mut ed, "xxx");
    // The found line goes; the line now at its number has its text.
    ed.edit(a, TxnSource::User, None, |rec| rec.delete(4, 8))
        .unwrap();
    assert_eq!(ed.buffer(a).unwrap().text(), "xxx\nxxx\n");
    ed.switch_to_buffer(buffer).unwrap();
    retype(&mut ed, buffer, 1, "a.txt:2:".chars().count(), "z");
    keys(&mut ed, "Z Z");
    assert_eq!(
        ed.message(),
        Some("wgrep: applied 0 lines in 0 files; skipped 1 that changed since the export (marked)")
    );
    assert_eq!(ed.buffer(a).unwrap().text(), "xxx\nxxx\n");
    assert_eq!(file(&fs, "/home/me/proj/a.txt"), LIKE);
}

// spec: packages/wgrep#R16, packages/wgrep#R29
#[test]
fn killing_an_export_with_edits_writes_nothing_and_forgets_it() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    // As taken, it holds nothing to lose.
    assert!(!ed.holds_unsaved_work(buffer));
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "A");
    type_str(&mut ed, " // a");
    keys(&mut ed, "ESC");
    // Edits not applied are unsaved work: killing it asks (the owner's call, R29).
    assert!(ed.holds_unsaved_work(buffer));
    ed.run_command("kill-current-buffer", None);
    let asked = ed.minibuffer().expect("a question").prompt().to_owned();
    assert!(asked.contains("kill anyway?"), "{asked}");
    keys(&mut ed, "C-g");
    assert!(ed.buffer(buffer).is_some());
    // A yes forgets them and writes nothing.
    ed.remove_buffer(buffer).unwrap();
    assert_eq!(file(&fs, "/home/me/proj/src/main.rs"), MAIN_RS);
    assert_eq!(job(&ed, buffer), None);
}

// spec: packages/wgrep#R29
#[test]
fn applied_or_thrown_away_edits_leave_nothing_to_ask_about() {
    let (mut ed, _fs) = editor();
    let buffer = export(&mut ed);
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "A");
    type_str(&mut ed, " // a");
    keys(&mut ed, "ESC");
    assert!(ed.holds_unsaved_work(buffer));
    keys(&mut ed, "Z Z");
    assert!(!ed.holds_unsaved_work(buffer), "{:?}", ed.message());
}

// spec: packages/wgrep#P1, packages/wgrep#R9, packages/wgrep#R28
#[test]
fn many_edits_that_add_lines_finish_in_time_and_move_every_place() {
    let n = 1000;
    let text: String = (0..n).map(|i| format!("line {i}\n")).collect();
    let found: String = (0..n)
        .map(|i| format!("./big.txt\x00{}:1:line {i}\n", i + 1))
        .collect();
    let (mut ed, fs) = editor_with(&[("big.txt", text.as_str())], &found);
    let buffer = export_found(&mut ed, "line");
    assert_eq!(ed.buffer(buffer).unwrap().len_lines(), n + 2);
    // Each line gets a line added after it, typed in the export (bottom up, so the
    // positions above stay).
    let ends: Vec<usize> = {
        let leaf = ed.buffer(buffer).unwrap();
        (1..=n).map(|line| leaf.line_end(line)).collect()
    };
    ed.edit(buffer, TxnSource::User, None, |rec| {
        for end in ends.iter().rev() {
            rec.insert(*end, "\nadded")?;
        }
        Ok(())
    })
    .unwrap();
    let started = Instant::now();
    keys(&mut ed, "Z Z");
    let took = started.elapsed();
    edom_test_support::timing_assert!(
        took < Duration::from_secs(1),
        "finishing {n} edits took {took:?}"
    );
    assert_eq!(ed.message(), Some("wgrep: applied 1000 lines in 1 file"));
    let want: String = (0..n).map(|i| format!("line {i}\nadded\n")).collect();
    assert_eq!(file(&fs, "/home/me/proj/big.txt"), want);
    // The last place is now line 2n - 2 (0-based) of the file: RET leads there.
    let last = ed.buffer(buffer).unwrap().len_lines() - 3;
    to_line(&mut ed, buffer, last);
    keys(&mut ed, "RET");
    let big = ed.find_file_buffer("/home/me/proj/big.txt").unwrap();
    assert_eq!(ed.buffer(big).unwrap().line_of(ed.point()), 2 * n - 2);
}

/// [`editor`], with its program runner to change `rg` with.
fn editor_and_processes() -> (Editor, Arc<MemFs>, Arc<MemProcesses>) {
    let (mut ed, fs) = editor();
    let processes = Arc::new(MemProcesses::new());
    processes.program("rg", |_| {
        FakeRun::prints(
            "./src/main.rs\x002:5:    helper();\n\
             ./src/lib.rs\x001:8:pub fn helper() {}\n\
             ./src/lib.rs\x002:4:// helper again\n",
        )
    });
    ed.set_process_runner(processes.clone());
    (ed, fs, processes)
}

/// Edits made while `g r`'s search runs are not thrown away when it ends: the list stays
/// and the reason is said.
// spec: packages/wgrep#R31
#[test]
fn edits_made_while_the_search_runs_again_are_kept() {
    let (mut ed, _fs, processes) = editor_and_processes();
    let buffer = export(&mut ed);
    processes.program("rg", |_| {
        FakeRun::prints("./src/main.rs\x002:5:    helper();\n").slowly(Duration::from_millis(200))
    });
    keys(&mut ed, "g r");
    to_line(&mut ed, buffer, 1);
    keys(&mut ed, "A");
    type_str(&mut ed, " // kept");
    keys(&mut ed, "ESC");
    let started = Instant::now();
    while !ed.message_log().contains("edited line not applied") {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{}",
            ed.message_log()
        );
        std::thread::sleep(Duration::from_millis(5));
        ed.poll_background();
    }
    assert_eq!(
        ed.buffer(buffer).unwrap().text(),
        "Search proj helper\n\
         src/main.rs:2:    helper(); // kept\n\
         src/lib.rs:1:pub fn helper() {}\n\
         src/lib.rs:2:// helper again\n"
    );
    assert_eq!(job(&ed, buffer).as_deref(), Some("wgrep: 1 edited"));
}

/// A file changed on disk since its buffer read it is not written over: its lines are
/// skipped as conflicts and no question opens.
// spec: packages/wgrep#R32
#[test]
fn a_file_changed_on_disk_is_skipped_and_nothing_asks() {
    let (mut ed, fs) = editor();
    let buffer = export(&mut ed);
    ed.visit_file("/home/me/proj/src/lib.rs").unwrap();
    ed.switch_to_buffer(buffer).unwrap();
    to_line(&mut ed, buffer, 3);
    keys(&mut ed, "A");
    type_str(&mut ed, " // b");
    keys(&mut ed, "ESC");
    let changed = "pub fn helper() {}\n// helper again\n// more\n";
    fs.advance(Duration::from_secs(2));
    fs.add_file("/home/me/proj/src/lib.rs", changed);
    keys(&mut ed, "C-c C-c");
    assert!(ed.minibuffer().is_none(), "no question opens");
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(
        said.contains("skipped 1 that changed since the export"),
        "{said}"
    );
    assert_eq!(file(&fs, "/home/me/proj/src/lib.rs"), changed);
}
